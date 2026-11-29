//! Fetch pause ownership and authentication/header policy.

use super::{CommandDispatch, Transport};
use crate::util::LockExt;
use crate::Result;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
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

pub(super) struct FetchInterceptor {
    pub responses: ResponseRoutes,
    pub requests: RequestRoutes,
    pub proxy_auth: Option<(String, String)>,
}

impl FetchInterceptor {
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
            "Fetch.authRequired" => self.auth_challenge(params),
            "Fetch.requestPaused" => self.paused_request(session, params),
            _ => EventAction::Forward,
        }
    }

    fn auth_challenge(&self, params: &Value) -> EventAction {
        let Some((username, password)) = &self.proxy_auth else {
            return EventAction::Forward;
        };
        let Some(request_id) = params["requestId"].as_str() else {
            return EventAction::Forward;
        };
        let response = if params
            .pointer("/authChallenge/source")
            .and_then(Value::as_str)
            == Some("Proxy")
        {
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
        if route_response_pause(&self.responses, session, params)
            || route_request_pause(&self.requests, session, params)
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

pub(super) struct ResponseRoute {
    pub(super) events: mpsc::Sender<Value>,
    pub(super) dropped: Arc<AtomicU64>,
}

pub(super) type ResponseRoutes = Arc<std::sync::Mutex<HashMap<String, ResponseRoute>>>;
pub(super) type RequestRoutes = Arc<std::sync::Mutex<HashMap<String, RequestRoute>>>;

pub(super) struct RequestRoute {
    pub(super) events: mpsc::Sender<RequestPause>,
    pub(super) dropped: Arc<AtomicU64>,
}

/// Drop route senders without discarding pauses already queued for consumers.
/// The transport marks itself closed before taking these installation locks.
pub(super) fn close_routes(requests: &RequestRoutes, responses: &ResponseRoutes) {
    requests.lock_unpoisoned().clear();
    responses.lock_unpoisoned().clear();
}

/// An owned request-stage pause. The consumer must continue or fulfill it once.
pub struct RequestPause {
    /// Exact session that owns this pause.
    pub session_id: String,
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
            .send_to_session::<_, Value>(
                &self.session_id,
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

fn route_request_pause(routes: &RequestRoutes, session: Option<&str>, params: &mut Value) -> bool {
    if params.get("responseStatusCode").is_some() || params.get("responseErrorReason").is_some() {
        return false;
    }
    let Some(session) = session else {
        return false;
    };
    let routes = routes.lock_unpoisoned();
    let Some(route) = routes.get(session) else {
        return false;
    };
    if params["requestId"].as_str().is_none() {
        return false;
    }
    let Ok(permit) = route.events.try_reserve() else {
        route.dropped.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let Some(continue_params) = continuation_params(params) else {
        return false;
    };
    permit.send(RequestPause {
        session_id: session.into(),
        params: params.take(),
        continue_params,
    });
    true
}

fn route_response_pause(
    routes: &ResponseRoutes,
    session: Option<&str>,
    params: &mut Value,
) -> bool {
    if params.get("responseStatusCode").is_none() && params.get("responseErrorReason").is_none() {
        return false;
    }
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
    permit.send(params.take());
    true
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

    #[test]
    fn request_routes_are_scoped_and_bounded() {
        let routes: RequestRoutes = Default::default();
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
