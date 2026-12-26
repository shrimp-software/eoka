//! Native, top-document fetch/XHR accounting on a private CDP session.

use super::Transport;
use crate::util::LockExt;
use crate::{Error, Result};
use futures_util::future::{join, try_join_all};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const MAX_ACTIVE: usize = 10_000;
pub(super) const NOT_IDLE: &str = "Network did not become idle before the deadline";
pub(super) type IdleRoutes = Arc<Mutex<HashMap<String, Weak<IdleState>>>>;

/// A request Chrome has not reported as finished.
struct Request {
    loader: String,
    body: Option<Body>,
}

/// A reply's body, when its size can be trusted.
struct Body {
    length: u64,
    received: u64,
    /// The `dataReceived` field that counts what `length` counts.
    counter: &'static str,
}

impl Body {
    /// `None` when nothing tells reliably that the whole body is in: the
    /// request then ends only when Chrome says so.
    fn from_response(response: &Value) -> Option<Self> {
        let headers = response["headers"].as_object()?;
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .and_then(|(_, value)| value.as_str())
        };
        // A service worker may declare any length, and chunked framing overrides it.
        if response["fromServiceWorker"] == true || header("transfer-encoding").is_some() {
            return None;
        }
        let length = header("content-length")?
            .parse()
            .ok()
            .filter(|length| *length > 0)?;
        let counter = if header("content-encoding").is_none() {
            "dataLength"
        } else if response["protocol"].as_str()?.starts_with("http/1.") {
            // Chrome never counts trailing bytes that decode to nothing, such
            // as a gzip checksum, if they come after the rest of an unread
            // body. That request ends only when Chrome says so.
            "encodedDataLength"
        } else {
            // HTTP/2 and later count their framing as encoded bytes too.
            return None;
        };
        Some(Self {
            length,
            received: 0,
            counter,
        })
    }
}

impl Request {
    fn new(loader: &str) -> Self {
        Self {
            loader: loader.into(),
            body: None,
        }
    }

    /// Count a `dataReceived` event; true if it changed `arrived`.
    fn receive(&mut self, params: &Value) -> bool {
        let before = self.arrived();
        if let Some(body) = &mut self.body {
            let bytes = params[body.counter].as_u64().unwrap_or(0);
            body.received = body.received.saturating_add(bytes);
        }
        self.arrived() != before
    }

    /// Whether the whole body is in. Chrome reports no end for a `no-store`
    /// reply while the page leaves its body unread. More bytes than declared
    /// disprove the length, so the request counts as running again.
    fn arrived(&self) -> bool {
        self.body
            .as_ref()
            .is_some_and(|body| body.received == body.length)
    }
}

struct State {
    frame: String,
    loader: String,
    armed: bool,
    trusted: bool,
    loaded: bool,
    active: HashMap<String, Request>,
    last_activity: Instant,
    failure: Option<Cow<'static, str>>,
}

impl State {
    fn is_idle(&self) -> bool {
        self.loaded && self.active.values().all(Request::arrived)
    }

    fn request(&mut self, params: &Value) -> Option<&mut Request> {
        self.active.get_mut(params["requestId"].as_str()?)
    }
}

pub(super) struct IdleState {
    state: Mutex<State>,
    changed: watch::Sender<u64>,
}

impl IdleState {
    fn new(frame: String, loader: String, trusted: bool) -> Self {
        Self {
            state: Mutex::new(State {
                frame,
                loader,
                armed: false,
                trusted,
                loaded: trusted,
                active: HashMap::new(),
                last_activity: Instant::now(),
                failure: None,
            }),
            changed: watch::channel(0).0,
        }
    }

    fn wake(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub(super) fn fail(&self, reason: &'static str) {
        self.fail_locked(self.state.lock_unpoisoned(), reason);
    }

    fn fail_locked(&self, mut state: MutexGuard<'_, State>, reason: &'static str) {
        state.failure = Some(reason.into());
        drop(state);
        self.wake();
    }

    fn event(&self, method: &str, params: &Value) {
        let mut state = self.state.lock_unpoisoned();
        if state.failure.is_some() {
            return;
        }
        match method {
            "Page.frameNavigated" => {
                let frame = &params["frame"];
                if frame["id"].as_str() != Some(&state.frame) {
                    return;
                }
                let Some(loader) = frame["loaderId"].as_str() else {
                    return self.fail_locked(
                        state,
                        "Network idle monitor received a frame without a loader",
                    );
                };
                if loader == state.loader {
                    return;
                }
                state.loader = loader.into();
                state.trusted = state.armed;
                state.loaded = false;
                state.active.retain(|_, request| request.loader == loader);
            }
            "Page.frameStartedLoading" | "Page.frameStoppedLoading" => {
                if params["frameId"].as_str() != Some(&state.frame) {
                    return;
                }
                state.loaded = method == "Page.frameStoppedLoading";
            }
            "Page.lifecycleEvent" => {
                if params["frameId"].as_str() != Some(&state.frame)
                    || params["loaderId"].as_str() != Some(&state.loader)
                    || params["name"] != "load"
                {
                    return;
                }
                state.loaded = true;
            }
            "Network.requestWillBeSent" => {
                if params["frameId"].as_str() != Some(&state.frame)
                    || !matches!(params["type"].as_str(), Some("Fetch" | "XHR"))
                {
                    return;
                }
                let (Some(id), Some(loader)) =
                    (params["requestId"].as_str(), params["loaderId"].as_str())
                else {
                    return self.fail_locked(
                        state,
                        "Network idle monitor received an incomplete request identity",
                    );
                };
                if state.active.len() >= MAX_ACTIVE && !state.active.contains_key(id) {
                    state.failure = Some(
                        format!("Network idle monitor exceeded {MAX_ACTIVE} active requests")
                            .into(),
                    );
                } else {
                    // Redirects reuse an ID; replacement does not increase the count.
                    state.active.insert(id.into(), Request::new(loader));
                }
            }
            "Network.responseReceived" => {
                if let Some(request) = state.request(params) {
                    request.body = Body::from_response(&params["response"]);
                }
                return;
            }
            "Network.dataReceived" => {
                if !state.request(params).is_some_and(|r| r.receive(params)) {
                    return;
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let Some(id) = params["requestId"].as_str() else {
                    return;
                };
                if state.active.remove(id).is_none() {
                    return;
                }
            }
            "Inspector.detached" => {
                state.failure = Some("Network idle monitoring target disconnected".into());
            }
            // The target and this session survive a renderer crash. The dead
            // document's requests never finish; the navigation that loads a
            // new renderer is tracked from its commit, as after attaching.
            "Inspector.targetCrashed" => {
                state.active.clear();
                state.trusted = false;
                state.loaded = false;
            }
            _ => return,
        }
        state.last_activity = Instant::now();
        drop(state);
        self.wake();
    }

    /// The state, unless tracking failed or cannot be trusted yet.
    fn usable(&self) -> Result<MutexGuard<'_, State>> {
        let state = self.state.lock_unpoisoned();
        if let Some(reason) = &state.failure {
            return Err(Error::transport(reason.clone()));
        }
        if !state.trusted {
            return Err(Error::coded(
                crate::ErrorCode::PreconditionFailed,
                "Network idle tracking requires a full navigation or reload after attachment",
            ));
        }
        Ok(state)
    }

    /// Whether the document has loaded and no request has been active since
    /// `since` for at least `idle`, right now.
    fn is_quiet(&self, idle: Duration, since: Instant) -> Result<bool> {
        let state = self.usable()?;
        Ok(state.is_idle() && state.last_activity.max(since).elapsed() >= idle)
    }

    async fn wait(&self, idle: Duration, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        let deadline = crate::util::deadline_after(start, timeout);
        let mut changes = self.changed.subscribe();
        loop {
            let wake_at = {
                let state = self.usable()?;
                // A busy executor may resume after both the quiet timer and deadline.
                // Do not turn that expired wait into a successful idle observation.
                if !timeout.is_zero() && Instant::now() > deadline {
                    return Err(Error::timeout(NOT_IDLE));
                }
                let quiet_since = state.last_activity.max(start);
                if state.is_idle() {
                    if quiet_since.elapsed() >= idle {
                        return Ok(());
                    }
                    quiet_since
                        .checked_add(idle)
                        .unwrap_or(deadline)
                        .min(deadline)
                } else {
                    deadline
                }
            };
            if Instant::now() >= deadline {
                return Err(Error::timeout(NOT_IDLE));
            }
            let timer = std::pin::pin!(tokio::time::sleep_until(wake_at));
            let changed = std::pin::pin!(changes.changed());
            if let futures_util::future::Either::Right((result, _)) =
                futures_util::future::select(timer, changed).await
            {
                result.map_err(|_| Error::transport("Network idle monitor stopped"))?;
            }
        }
    }
}

/// Routes are consumed before broadcasting, and do not retain a transport owner.
pub(super) fn route_event(
    routes: &IdleRoutes,
    session: Option<&str>,
    method: &str,
    params: &Value,
) -> bool {
    let routes = routes.lock_unpoisoned();
    if method == "Target.detachedFromTarget" {
        if let Some(id) = params["sessionId"].as_str() {
            if let Some(state) = routes.get(id) {
                if let Some(state) = state.upgrade() {
                    state.fail("Network idle monitoring session detached");
                }
                return true;
            }
        }
    }
    if let Some(state) = session.and_then(|id| routes.get(id)) {
        if let Some(state) = state.upgrade() {
            state.event(method, params);
        }
        return true;
    }
    false
}

pub(super) fn disconnect(routes: &IdleRoutes) {
    for state in routes.lock_unpoisoned().values().filter_map(Weak::upgrade) {
        state.fail("Network idle transport disconnected");
    }
}

pub(crate) struct NetworkMonitor {
    transport: Weak<Transport>,
    session: String,
    state: Arc<IdleState>,
}

impl NetworkMonitor {
    pub(crate) async fn start(
        transport: &Arc<Transport>,
        target: &str,
        fresh: bool,
    ) -> Result<Self> {
        // Initialization is owned until the session can be detached on every exit,
        // including cancellation while Chrome is returning the attachment ID.
        let transport = transport.clone();
        let target = target.to_owned();
        let (result, received) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let monitor = Self::start_owned(&transport, &target, fresh).await;
            let _ = result.send(monitor); // A dropped receiver drops/detaches the monitor.
        });
        received
            .await
            .map_err(|_| Error::transport("Network idle monitor initialization stopped"))?
    }

    async fn start_owned(transport: &Arc<Transport>, target: &str, fresh: bool) -> Result<Self> {
        let session = transport.attach_to_target(target).await?;
        let monitor = Self {
            transport: Arc::downgrade(transport),
            session,
            state: Arc::new(IdleState::new(target.into(), String::new(), fresh)),
        };
        transport.install_idle_route(&monitor.session, &monitor.state);
        // Sent together, so a remote Chrome costs one round trip.
        let session = &monitor.session;
        let command = |method, params| async move {
            transport
                .send_to_session_str::<_, Value>(session, method, &params)
                .await
        };
        let (tree, enabled) = join(
            command("Page.getFrameTree", json!({})),
            try_join_all([
                command("Page.enable", json!({})),
                command("Page.setLifecycleEventsEnabled", json!({"enabled":true})),
                // Chrome buffers response bodies per session, up to ~200 MB by
                // default. This one reads events only; captures use the page's.
                command(
                    "Network.enable",
                    json!({"maxPostDataSize":0,"maxTotalBufferSize":0,"maxResourceBufferSize":0}),
                ),
            ]),
        )
        .await;
        let tree = tree?;
        {
            let frame = &tree["frameTree"]["frame"];
            let mut state = monitor.state.state.lock_unpoisoned();
            state.frame = frame["id"]
                .as_str()
                .ok_or_else(|| Error::cdp_msg("Network idle monitor is missing its frame"))?
                .into();
            let loader = frame["loaderId"]
                .as_str()
                .ok_or_else(|| Error::cdp_msg("Network idle monitor is missing its loader"))?;
            // Events follow the tree on the wire: a loader one of them already
            // set is newer than the tree's.
            if state.loader.is_empty() {
                state.loader = loader.into();
            }
        }
        enabled?;
        {
            // Navigation during setup may have started requests before Network.enable.
            // An attached document only becomes trusted after a subsequent navigation.
            let mut state = monitor.state.state.lock_unpoisoned();
            state.armed = true;
            state.trusted = fresh;
        }
        Ok(monitor)
    }

    pub(crate) async fn wait(&self, idle: Duration, timeout: Duration) -> Result<()> {
        self.state.wait(idle, timeout).await
    }

    /// See [`IdleState::is_quiet`].
    pub(crate) fn is_quiet(&self, idle: Duration, since: Instant) -> Result<bool> {
        self.state.is_quiet(idle, since)
    }

    #[cfg(test)]
    pub(crate) fn loader(&self) -> String {
        self.state.state.lock_unpoisoned().loader.clone()
    }

    pub(crate) fn closed(&self) {
        self.state.fail("Network idle target closed");
    }

    /// Whether monitoring has failed permanently and must be recreated.
    pub(crate) fn failed(&self) -> bool {
        self.state.state.lock_unpoisoned().failure.is_some()
    }
}

impl Drop for NetworkMonitor {
    fn drop(&mut self) {
        self.closed();
        let Some(transport) = self.transport.upgrade() else {
            return;
        };
        let session = self.session.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let result = tokio::time::timeout(
                    Duration::from_secs(5),
                    transport.detach_session(&session),
                )
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    tracing::debug!("Network monitor detach was not acknowledged");
                }
                transport.remove_idle_route(&session);
            });
        } else {
            transport.remove_idle_route(&session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::Future, task::Context};

    fn state(trusted: bool) -> IdleState {
        let state = IdleState::new("main".into(), "loader".into(), trusted);
        state.state.lock().unwrap().armed = true;
        state
    }
    fn request(id: &str, kind: &str, frame: &str) -> Value {
        json!({"requestId":id,"loaderId":"loader","frameId":frame,"type":kind})
    }

    #[tokio::test(start_paused = true)]
    async fn request_identity_scope_and_limits_fail_without_false_idle() {
        let state = state(true);
        state.event(
            "Network.requestWillBeSent",
            &request("child", "Fetch", "child"),
        );
        state.event(
            "Network.requestWillBeSent",
            &request("socket", "WebSocket", "main"),
        );
        state.wait(Duration::ZERO, Duration::ZERO).await.unwrap();
        for _ in 0..3 {
            state.event(
                "Network.requestWillBeSent",
                &request("redirect", "Fetch", "main"),
            );
        }
        assert_eq!(state.state.lock().unwrap().active.len(), 1);
        state.event("Network.loadingFailed", &json!({"requestId":"redirect"}));
        state.event("Network.loadingFinished", &json!({"requestId":"redirect"}));
        state.wait(Duration::ZERO, Duration::ZERO).await.unwrap();
        for index in 0..MAX_ACTIVE {
            state.event(
                "Network.requestWillBeSent",
                &request(&index.to_string(), "XHR", "main"),
            );
        }
        state.event(
            "Network.requestWillBeSent",
            &request("overflow", "XHR", "main"),
        );
        assert_eq!(state.state.lock().unwrap().active.len(), MAX_ACTIVE);
        assert!(state
            .wait(Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err()
            .to_string()
            .contains("10000"));
    }

    /// Idle after each event of one fetch, answered with `response` and then
    /// `(dataLength, encodedDataLength)` chunks as Chrome 159 reported them.
    fn idle_after(response: &Value, chunks: &[(u64, u64)]) -> Vec<bool> {
        let state = state(true);
        state.event(
            "Network.requestWillBeSent",
            &request("fetch", "Fetch", "main"),
        );
        state.event(
            "Network.responseReceived",
            &json!({"requestId":"fetch","response":response}),
        );
        let idle = || state.is_quiet(Duration::ZERO, Instant::now()).unwrap();
        let mut seen = vec![idle()];
        for (data, encoded) in chunks {
            state.event(
                "Network.dataReceived",
                &json!({"requestId":"fetch","dataLength":data,"encodedDataLength":encoded}),
            );
            seen.push(idle());
        }
        // Chrome's own report, whenever it comes, ends the request once.
        for _ in 0..2 {
            state.event("Network.loadingFinished", &json!({"requestId":"fetch"}));
            assert!(idle());
        }
        assert!(state.state.lock().unwrap().active.is_empty());
        seen
    }

    #[tokio::test(start_paused = true)]
    async fn an_unread_body_ends_its_request_when_its_last_byte_arrives() {
        let http1 = |headers: Value| json!({"protocol":"http/1.1","headers":headers});
        let http2 = |headers: Value| json!({"protocol":"h2","headers":headers});
        let plain = json!({"Content-Length":"7"});
        let gzip = json!({"content-length":"22","content-encoding":"gzip"});

        assert_eq!(idle_after(&http1(plain.clone()), &[(7, 7)]), [false, true]);
        // An opaque reply hides its encoded size.
        assert_eq!(idle_after(&http1(plain.clone()), &[(7, 0)]), [false, true]);
        assert_eq!(
            idle_after(&http1(plain.clone()), &[(5, 5), (2, 0), (0, 2)]),
            [false, false, true, true]
        );
        // HTTP/2 framing makes 5 of 7 bytes count as 14 encoded ones.
        assert_eq!(
            idle_after(&http2(plain), &[(5, 14), (2, 20)]),
            [false, false, true]
        );
        // The declared length of a compressed body counts encoded bytes.
        assert_eq!(
            idle_after(&http1(gzip), &[(60, 0), (0, 12), (80, 10)]),
            [false, false, false, true]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_of_uncertain_size_keeps_its_request_running() {
        let plain = json!({"content-length":"2"});
        for (response, chunks) in [
            (
                json!({"protocol":"http/1.1","headers":{}}),
                [(2, 12), (0, 0)],
            ),
            (json!({"protocol":"http/1.1"}), [(2, 2), (0, 0)]),
            (
                json!({"protocol":"http/1.1","headers":{"content-length":"2, 2"}}),
                [(2, 2), (0, 0)],
            ),
            (
                json!({"protocol":"http/1.1","headers":{"content-length":"2","Transfer-Encoding":"chunked"}}),
                [(2, 7), (3, 13)],
            ),
            (
                json!({"protocol":"h2","headers":{"content-length":"43","content-encoding":"gzip"}}),
                [(2, 43), (48, 10)],
            ),
            // Cached: no encoded bytes. Chrome finishes these by itself.
            (
                json!({"protocol":"http/1.1","headers":{"content-length":"2","content-encoding":"gzip"}}),
                [(2, 0), (0, 0)],
            ),
            (
                json!({"protocol":"http/1.1","fromServiceWorker":true,"headers":plain}),
                [(2, 0), (3, 0)],
            ),
            // HEAD declares the length of a body it does not send.
            (
                json!({"protocol":"http/1.1","headers":plain}),
                [(0, 0), (0, 0)],
            ),
            (
                json!({"protocol":"h2","headers":{"content-length":"0"}}),
                [(0, 0), (2, 11)],
            ),
            // More than declared.
            (json!({"protocol":"h2","headers":plain}), [(5, 32), (0, 0)]),
        ] {
            assert_eq!(
                idle_after(&response, &chunks),
                [false, false, false],
                "{response}"
            );
        }
        let lying = json!({"protocol":"h2","headers":plain});
        assert_eq!(
            idle_after(&lying, &[(2, 11), (3, 21)]),
            [false, true, false]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_redirect_starts_the_body_count_again() {
        let state = state(true);
        let send = |method: &str, extra: Value| {
            let mut params = request("fetch", "Fetch", "main");
            params
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            state.event(method, &params);
            state.is_quiet(Duration::ZERO, Instant::now()).unwrap()
        };
        let reply = json!({"response":{"protocol":"http/1.1","headers":{"content-length":"2"}}});
        let bytes = json!({"dataLength":2,"encodedDataLength":2});
        for _ in 0..2 {
            assert!(!send("Network.requestWillBeSent", json!({})));
            assert!(!send("Network.dataReceived", bytes.clone()));
            assert!(!send("Network.responseReceived", reply.clone()));
            assert!(send("Network.dataReceived", bytes.clone()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn attached_epochs_ignore_same_document_and_stale_lifecycle_events() {
        let state = state(false);
        assert!(state.wait(Duration::ZERO, Duration::ZERO).await.is_err());
        state.event("Page.navigatedWithinDocument", &json!({"frameId":"main"}));
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"loader"}}),
        );
        assert!(state.wait(Duration::ZERO, Duration::ZERO).await.is_err());
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"new"}}),
        );
        state.event(
            "Page.lifecycleEvent",
            &json!({"frameId":"main","loaderId":"loader","name":"load"}),
        );
        assert!(state.wait(Duration::ZERO, Duration::ZERO).await.is_err());
        state.event(
            "Page.lifecycleEvent",
            &json!({"frameId":"main","loaderId":"new","name":"load"}),
        );
        state.wait(Duration::ZERO, Duration::ZERO).await.unwrap();
        state.fail("fixture disconnection");
        assert!(state
            .wait(Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err()
            .to_string()
            .contains("disconnection"));
    }

    #[tokio::test]
    async fn navigation_during_initialization_cannot_establish_tracking() {
        let state = IdleState::new("main".into(), "old".into(), false);
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"during-setup"}}),
        );
        state.event("Page.frameStoppedLoading", &json!({"frameId":"main"}));
        state.state.lock().unwrap().armed = true;
        assert!(state
            .wait(Duration::ZERO, Duration::ZERO)
            .await
            .unwrap_err()
            .to_string()
            .contains("full navigation"));
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"after-setup"}}),
        );
        state.event("Page.frameStoppedLoading", &json!({"frameId":"main"}));
        state.wait(Duration::ZERO, Duration::ZERO).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn each_wait_requires_its_own_quiet_period_and_obeys_its_deadline() {
        let state = state(true);
        tokio::time::advance(Duration::from_secs(1)).await;
        let start = Instant::now();
        state
            .wait(Duration::from_millis(100), Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(100));
        let start = Instant::now();
        assert_eq!(
            state
                .wait(Duration::from_secs(1), Duration::from_millis(100))
                .await
                .unwrap_err()
                .code(),
            crate::ErrorCode::Timeout
        );
        assert_eq!(start.elapsed(), Duration::from_millis(100));
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_poll_cannot_succeed_after_the_deadline() {
        let state = state(true);
        let wait = state.wait(Duration::from_millis(100), Duration::from_millis(150));
        tokio::pin!(wait);
        assert!(wait
            .as_mut()
            .poll(&mut Context::from_waker(
                futures_util::task::noop_waker_ref()
            ))
            .is_pending());
        tokio::time::advance(Duration::from_millis(200)).await;
        assert_eq!(wait.await.unwrap_err().code(), crate::ErrorCode::Timeout);
    }
}
