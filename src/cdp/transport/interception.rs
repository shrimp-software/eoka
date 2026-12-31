//! Fetch pause ownership and authentication/header policy.

use super::{CommandDispatch, Transport};
use crate::util::LockExt;
use crate::Result;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tokio::sync::mpsc;

pub(super) enum EventAction {
    Forward,
    Consumed,
    Reply { method: &'static str, params: Value },
}

/// Proxy credentials per session, for sessions whose proxy is not the
/// browser's (a context's own proxy). `None` answers nothing: that session's
/// proxy needs no credentials, so the browser's must not leak to it.
pub(super) type SessionAuth = Arc<std::sync::Mutex<HashMap<String, Option<(String, String)>>>>;

/// How often one request's challenge gets the proxy's login. Some gateways
/// refuse a good login once; a wrong one Chrome would try 32 times.
const LOGIN_TRIES: u32 = 3;
/// Requests whose tries are remembered; Chrome does not say when one ends.
const REMEMBERED_LOGINS: usize = 1024;

/// The login tries of the latest challenged requests, oldest first.
type LoginTries = std::sync::Mutex<VecDeque<(String, u32)>>;

/// Counts a login for `request`; false once it has had its tries.
fn may_log_in(tries: &LoginTries, request: &str) -> bool {
    let mut tries = tries.lock_unpoisoned();
    if let Some((_, count)) = tries.iter_mut().rev().find(|(id, _)| id == request) {
        *count += 1;
        return *count <= LOGIN_TRIES;
    }
    if tries.len() == REMEMBERED_LOGINS {
        tries.pop_front();
    }
    tries.push_back((request.to_owned(), 1));
    true
}

/// Whether the proxy only passes the request's connection on. Such a request
/// fails without a login; any other shows the proxy's own page as the site's.
fn is_tunneled(params: &Value) -> bool {
    params
        .pointer("/request/url")
        .and_then(Value::as_str)
        .is_some_and(|url| url.starts_with("https:") || url.starts_with("wss:"))
}

#[derive(Default)]
pub(super) struct FetchInterceptor {
    pub responses: ResponseRoutes,
    pub requests: RequestRoutes,
    pub proxy_auth: Option<(String, String)>,
    pub session_auth: SessionAuth,
    pub login_tries: LoginTries,
    pub network_uses: crate::cdp::network_use::NetworkUses,
}

impl FetchInterceptor {
    /// Whether `frame`, from its first bytes, is a pause whose body nobody
    /// reads: one eoka answers by itself, as no route claims any session's
    /// pauses. The session comes last in a frame, too late to ask for its own.
    pub(super) fn ignores_body(&self, frame: &[u8]) -> bool {
        if frame.starts_with(br#"{"method":"Fetch.requestPaused","#) {
            self.requests.lock_unpoisoned().is_empty()
                && self.responses.lock_unpoisoned().is_empty()
        } else {
            // A challenge nobody has credentials for goes to subscribers, whole.
            let sessions = self.session_auth.lock_unpoisoned();
            frame.starts_with(br#"{"method":"Fetch.authRequired","#)
                && (self.proxy_auth.is_some() || !sessions.is_empty())
                && sessions.values().all(Option::is_some)
        }
    }

    pub(super) fn shutdown(&self) {
        close_routes(&self.requests, &self.responses);
    }

    pub(super) fn on_event(
        &self,
        method: &str,
        session: Option<&str>,
        params: &mut Value,
    ) -> EventAction {
        match method {
            "Fetch.authRequired" => self.auth_challenge(session, params),
            "Target.detachedFromTarget" => {
                if let Some(detached) = params["sessionId"].as_str() {
                    self.session_auth.lock_unpoisoned().remove(detached);
                    self.network_uses.lock_unpoisoned().remove(detached);
                }
                EventAction::Forward
            }
            "Fetch.requestPaused" => self.paused_request(session, params),
            _ => EventAction::Forward,
        }
    }

    fn auth_challenge(&self, session: Option<&str>, params: &Value) -> EventAction {
        let own =
            session.and_then(|session| self.session_auth.lock_unpoisoned().get(session).cloned());
        let Some((username, password)) = own.unwrap_or_else(|| self.proxy_auth.clone()) else {
            return EventAction::Forward;
        };
        let Some(request_id) = params["requestId"].as_str() else {
            return EventAction::Forward;
        };
        let response = if params
            .pointer("/authChallenge/source")
            .and_then(Value::as_str)
            == Some("Proxy")
            && (!is_tunneled(params)
                || may_log_in(
                    &self.login_tries,
                    &format!("{} {request_id}", session.unwrap_or_default()),
                )) {
            json!({"response":"ProvideCredentials", "username":username, "password":password})
        } else {
            json!({"response":"CancelAuth"})
        };
        EventAction::Reply {
            method: "Fetch.continueWithAuth",
            params: json!({"requestId":request_id, "authChallengeResponse":response}),
        }
    }

    fn paused_request(&self, session: Option<&str>, params: &mut Value) -> EventAction {
        // A pause that lost its body arrived before any route was installed.
        let whole = !super::pause_body::is_dropped(params);
        if whole
            && (route_response_pause(&self.responses, session, params)
                || route_request_pause(&self.requests, session, params))
        {
            return EventAction::Consumed;
        }
        match continuation_params(params) {
            Some(params) => EventAction::Reply {
                method: "Fetch.continueRequest",
                params,
            },
            None => EventAction::Consumed,
        }
    }
}

/// Both queued and automatically continued pauses continue unmodified.
fn continuation_params(params: &Value) -> Option<Value> {
    let request_id = params["requestId"].as_str()?;
    Some(json!({"requestId":request_id}))
}

/// A session's pause consumer; pauses that do not fit are counted in `dropped`.
pub(super) struct Route<T> {
    pub(super) events: mpsc::Sender<T>,
    pub(super) dropped: Arc<AtomicU64>,
}

pub(super) type RequestRoute = Route<RequestPause>;
pub(super) type ResponseRoute = Route<Value>;
type Routes<T> = Arc<std::sync::Mutex<HashMap<String, Route<T>>>>;
pub(super) type RequestRoutes = Routes<RequestPause>;
pub(super) type ResponseRoutes = Routes<Value>;

/// Drop route senders without discarding pauses already queued for consumers.
/// The transport marks itself closed before taking these installation locks.
pub(super) fn close_routes(requests: &RequestRoutes, responses: &ResponseRoutes) {
    requests.lock_unpoisoned().clear();
    responses.lock_unpoisoned().clear();
}

/// An owned request-stage pause. The consumer must continue or fulfill it once.
pub struct RequestPause {
    /// Exact session that owns this pause.
    pub session_id: crate::SessionId,
    /// Raw Fetch.requestPaused payload; may contain sensitive request metadata.
    pub params: Value,
    continue_params: Value,
}

impl RequestPause {
    /// Continue once with a one-shot dispatch token.
    ///
    /// A possibly dispatched command must not be retried on timeout, cancellation
    /// or error. False is safe for handoff only after this future is dropped or
    /// terminated. A retry of a never-dispatched attempt needs a fresh token.
    pub async fn continue_request_with_dispatch(
        &self,
        transport: &Transport,
        dispatch: &CommandDispatch,
    ) -> Result<()> {
        transport
            .send_to_session_with_dispatch::<_, Value>(
                &self.session_id,
                "Fetch.continueRequest",
                &self.continue_params,
                dispatch,
            )
            .await?;
        Ok(())
    }

    /// Continue on the originating transport.
    pub async fn continue_request(&self, transport: &Transport) -> Result<()> {
        transport
            .send_to_session_str::<_, Value>(
                self.session_id.as_str(),
                "Fetch.continueRequest",
                &self.continue_params,
            )
            .await?;
        Ok(())
    }
}

pub(super) fn request_interception_command(
    auth: bool,
    patterns: Option<Vec<Value>>,
) -> (&'static str, Value) {
    if patterns.is_none() && !auth {
        return ("Fetch.disable", json!({}));
    }
    let patterns = if auth {
        vec![json!({"urlPattern":"*","requestStage":"Request"})]
    } else {
        patterns.unwrap_or_default()
    };
    (
        "Fetch.enable",
        json!({"patterns": patterns, "handleAuthRequests":auth}),
    )
}

fn is_response_pause(params: &Value) -> bool {
    params.get("responseStatusCode").is_some() || params.get("responseErrorReason").is_some()
}

/// Queue a pause for the session's route, if it has one with room. A full
/// queue counts as dropped and leaves the pause to automatic continuation.
fn deliver<T>(routes: &Routes<T>, session: Option<&str>, pause: impl FnOnce(&str) -> T) -> bool {
    let Some(session) = session else {
        return false;
    };
    let routes = routes.lock_unpoisoned();
    let Some(route) = routes.get(session) else {
        return false;
    };
    let Ok(permit) = route.events.try_reserve() else {
        route.dropped.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    permit.send(pause(session));
    true
}

fn route_request_pause(routes: &RequestRoutes, session: Option<&str>, params: &mut Value) -> bool {
    if is_response_pause(params) || params["requestId"].as_str().is_none() {
        return false;
    }
    deliver(routes, session, |session| RequestPause {
        session_id: session.into(),
        continue_params: json!({"requestId": params["requestId"].clone()}),
        params: params.take(),
    })
}

fn route_response_pause(
    routes: &ResponseRoutes,
    session: Option<&str>,
    params: &mut Value,
) -> bool {
    is_response_pause(params) && deliver(routes, session, |_| params.take())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_interception_preserves_and_restores_base_auth() {
        let pattern = vec![json!({"urlPattern":"*/accepted","requestStage":"Request"})];
        for patterns in [Some(pattern.clone()), None] {
            let (method, params) = request_interception_command(true, patterns);
            assert_eq!(method, "Fetch.enable");
            assert_eq!(params["handleAuthRequests"], true);
            assert_eq!(params["patterns"][0]["urlPattern"], "*");
        }
        assert_eq!(request_interception_command(false, None).0, "Fetch.disable");
        let (_, params) = request_interception_command(false, Some(pattern.clone()));
        assert_eq!(params["patterns"], json!(pattern));
        assert_eq!(params["handleAuthRequests"], false);
    }

    /// The pause was on its way before the route existed.
    #[test]
    fn a_pause_without_its_body_is_continued_not_routed() {
        let interceptor = FetchInterceptor::default();
        let (events, mut pauses) = mpsc::channel(1);
        interceptor.requests.lock().unwrap().insert(
            "late".into(),
            Route {
                events,
                dropped: Arc::default(),
            },
        );
        let mut pause = json!({"requestId":"r", "request":{"postData":null, "hasPostData":true}});
        let action = interceptor.on_event("Fetch.requestPaused", Some("late"), &mut pause);
        assert!(matches!(
            action,
            EventAction::Reply { method: "Fetch.continueRequest", params } if params == json!({"requestId":"r"})
        ));
        assert!(pauses.try_recv().is_err());
    }

    #[test]
    fn request_routes_are_scoped_and_bounded() {
        let routes = RequestRoutes::default();
        let (sender, mut receiver) = mpsc::channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        routes.lock().unwrap().insert(
            "owned".into(),
            RequestRoute {
                events: sender,
                dropped: dropped.clone(),
            },
        );
        let request = json!({"requestId":"req", "request":{"headers":{"X-Client-Data":"strip", "Other":"keep"}}});
        assert!(!route_request_pause(
            &routes,
            Some("other"),
            &mut request.clone()
        ));
        assert!(!route_request_pause(&routes, None, &mut request.clone()));
        let mut response = request.clone();
        response["responseStatusCode"] = json!(200);
        assert!(!route_request_pause(&routes, Some("owned"), &mut response));
        assert!(route_request_pause(
            &routes,
            Some("owned"),
            &mut request.clone()
        ));
        assert!(!route_request_pause(
            &routes,
            Some("owned"),
            &mut request.clone()
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        let pause = receiver.try_recv().unwrap();
        assert_eq!(pause.session_id, "owned");
        assert_eq!(pause.continue_params, json!({"requestId":"req"}));
        drop(receiver);
        assert!(!route_request_pause(
            &routes,
            Some("owned"),
            &mut request.clone()
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
        routes.lock().unwrap().remove("owned");
        assert!(!route_request_pause(
            &routes,
            Some("owned"),
            &mut request.clone()
        ));
    }

    #[test]
    fn response_routes_leave_unowned_and_overflowed_pauses_to_auto_continue() {
        let (sender, mut receiver) = mpsc::channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let routes = Arc::new(std::sync::Mutex::new(HashMap::from([(
            "owned".into(),
            ResponseRoute {
                events: sender,
                dropped: dropped.clone(),
            },
        )])));
        let response = json!({"requestId":"1", "responseStatusCode":200});
        assert!(!route_response_pause(
            &routes,
            Some("owned"),
            &mut json!({"requestId":"1"})
        ));
        assert!(!route_response_pause(
            &routes,
            Some("other"),
            &mut response.clone()
        ));
        assert!(!route_response_pause(&routes, None, &mut response.clone()));
        assert!(route_response_pause(
            &routes,
            Some("owned"),
            &mut response.clone()
        ));
        assert!(!route_response_pause(
            &routes,
            Some("owned"),
            &mut response.clone()
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        assert_eq!(receiver.try_recv().unwrap(), response);
        drop(receiver);
        assert!(!route_response_pause(
            &routes,
            Some("owned"),
            &mut response.clone()
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
    }
}
