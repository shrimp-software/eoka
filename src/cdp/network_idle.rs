//! Native, top-document fetch/XHR accounting on a private CDP session.

use super::{network_use::loaded_bytes, Transport};
use crate::util::LockExt;
use crate::{Error, Result};
use futures_util::future::{join, try_join_all};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

mod filter;
mod reopened;
mod stuck_load;
use filter::Filter;
use reopened::Reopened;
use stuck_load::StuckLoad;

const MAX_ACTIVE: usize = 10_000;
/// Documents left behind whose requests are remembered. Chrome keeps up to six
/// per tab for back and forward, and one with eoka's launch flags.
const MAX_LEFT: usize = 8;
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
    /// Documents that were followed from their start and then left, by loader,
    /// oldest first, with the requests they had running. Back or forward may
    /// bring one back as it was, and its requests go on.
    left: VecDeque<(String, HashMap<String, Request>)>,
    last_activity: Instant,
    /// While Chrome loads without a new document so far: whether the page
    /// moved within its document, as `replaceState` does. `None` otherwise.
    moved_within: Option<bool>,
    /// When the document last sent a request of any type or a socket message.
    last_asked: Instant,
    failure: Option<Cow<'static, str>>,
    load: StuckLoad,
    /// Chrome's network error if the document's own response broke off after
    /// the document committed.
    cut_off: Option<String>,
    /// Since a script last reopened the document with `document.open()`.
    reopened: Option<Reopened>,
}

impl State {
    fn is_idle(&self) -> bool {
        self.loaded && self.fetched()
    }

    fn fetched(&self) -> bool {
        self.active.values().all(Request::arrived)
    }

    /// An action begins. True if a load is pending now that a wait after the
    /// action may ignore, so that it is worth counting the page's timers.
    fn action_started(&mut self) -> bool {
        self.load.action_started() && !self.loaded && self.trusted
    }

    /// For a wait of `timeout` that may ignore the pending load: the page's
    /// timer count from before the action, and since when it has been quiet.
    fn stuck_load(&self, timeout: Duration) -> Option<(i64, Option<Instant>)> {
        if self.loaded || !self.trusted || self.failure.is_some() {
            return None;
        }
        let quiet_since = self.load.quiet_since().filter(|_| self.fetched());
        Some((self.load.ignorable(timeout)?, quiet_since))
    }

    fn lose_track(&mut self) {
        self.active.clear();
        self.left.clear();
        self.trusted = false;
        self.loaded = false;
        self.moved_within = None;
        self.load = StuckLoad::new();
        self.cut_off = None;
        self.reopened = None;
    }

    /// See [`NetworkMonitor::left_open`].
    fn left_open(&self) -> bool {
        self.fetched()
            && self
                .reopened
                .as_ref()
                .is_some_and(|reopened| reopened.settled(self.last_activity))
    }

    /// See [`NetworkMonitor::cut_off`].
    fn stopped_short(&self) -> Option<String> {
        self.cut_off
            .clone()
            .filter(|_| self.loaded && self.failure.is_none())
    }

    /// The document of `loader` replaces the current one. `restored` if it
    /// was left earlier and returns as it was: loaded, and maybe with requests
    /// still running.
    fn commit(&mut self, loader: &str, restored: bool) {
        let (kept, old) = std::mem::take(&mut self.active)
            .into_iter()
            .partition(|(_, request)| request.loader == loader);
        self.active = kept;
        let previous = std::mem::replace(&mut self.loader, loader.into());
        let returning = self.left.iter().position(|(left, _)| left == loader);
        let returning = returning.and_then(|index| self.left.remove(index));
        // Of a document that was attached to, requests may run unseen.
        let known = !restored || returning.is_some();
        if let Some((_, running)) = returning {
            self.active.extend(running);
        }
        if self.trusted {
            if self.left.len() >= MAX_LEFT {
                self.left.pop_front();
            }
            self.left.push_back((previous, old));
        }
        self.trusted = self.armed && known;
        // Chrome sends no load events for a restored document.
        self.loaded = restored;
        self.moved_within = None;
        self.cut_off = None;
        self.reopened = None;
    }

    /// Forgets a request that finished or failed. False if it was not followed.
    fn request_ended(&mut self, params: &Value) -> bool {
        let Some(id) = params["requestId"].as_str() else {
            return false;
        };
        // A navigation's request carries its loader's id. One that
        // `window.stop()`, `document.open()` or a new navigation ends is
        // canceled instead.
        if id == self.loader && params["canceled"] != true {
            self.cut_off = params["errorText"].as_str().map(str::to_owned);
        }
        self.requests()
            .find_map(|active| active.remove(id))
            .is_some()
    }

    /// The top document starts or stops loading, or moves within itself. False
    /// if that is no activity: Chrome reports `pushState`, `replaceState` and a
    /// fragment as a load that starts, moves within the document and stops.
    fn load_progress(&mut self, method: &str) -> bool {
        match method {
            "Page.navigatedWithinDocument" => {
                self.moved_within = self.moved_within.map(|_| true);
                false
            }
            "Page.frameStartedLoading" => {
                self.loaded = false;
                self.moved_within = Some(false);
                // Nothing is idle until it stops, which decides.
                false
            }
            _ => {
                self.loaded = true;
                self.moved_within.take() != Some(true)
            }
        }
    }

    fn requests(&mut self) -> impl Iterator<Item = &mut HashMap<String, Request>> {
        std::iter::once(&mut self.active).chain(self.left.iter_mut().map(|(_, active)| active))
    }

    fn request(&mut self, params: &Value) -> Option<&mut Request> {
        let id = params["requestId"].as_str()?;
        self.requests().find_map(|active| active.get_mut(id))
    }
}

pub(super) struct IdleState {
    state: Mutex<State>,
    /// Only for a distant Chrome.
    filter: Option<Filter>,
    changed: watch::Sender<u64>,
    after: Mutex<Option<After>>,
}

/// [`IdleState::loaded`] by a page whose messages fill the link.
pub(super) const TOO_MUCH: usize = usize::MAX;

/// What to do once the page has loaded `left` more bytes. `run` is told whether
/// its messages are too much for the link, which makes it due at once.
struct After {
    left: usize,
    run: Box<dyn FnOnce(bool) + Send>,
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
                left: VecDeque::new(),
                last_activity: Instant::now(),
                moved_within: None,
                last_asked: Instant::now(),
                failure: None,
                load: StuckLoad::new(),
                cut_off: None,
                reopened: None,
            }),
            filter: None,
            changed: watch::channel(0).0,
            after: Mutex::new(None),
        }
    }

    /// The page loaded this much.
    fn loaded(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let mut after = self.after.lock_unpoisoned();
        if let Some(waiting) = &mut *after {
            waiting.left = waiting.left.saturating_sub(bytes);
        }
        let due = after.take_if(|waiting| waiting.left == 0);
        drop(after);
        if let Some(due) = due {
            (due.run)(bytes == TOO_MUCH);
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

    /// Handles an event of one of this monitor's sessions.
    fn route(self: &Arc<Self>, session: &str, method: &str, params: &Value) {
        self.loaded(loaded_bytes(method, params, self.filter.is_some()));
        match &self.filter {
            Some(filter) => filter.event(self, session, method, params),
            None => self.event(method, params),
        }
    }

    /// One of this monitor's sessions ended.
    fn detached(self: &Arc<Self>, session: &str) {
        let filter = self.filter.as_ref();
        if !filter.is_some_and(|filter| filter.detached(self, session)) {
            self.fail("Network idle monitoring session detached");
        }
    }

    /// Requests may have begun or ended unseen. Nothing counts as idle until a
    /// navigation after [`Self::regain_track`].
    fn lose_track(&self) {
        let mut state = self.state.lock_unpoisoned();
        state.lose_track();
        state.armed = false;
        drop(state);
        self.wake();
    }

    fn regain_track(&self) {
        self.state.lock_unpoisoned().armed = true;
    }

    /// Stops counting the bodies received so far: a request still running ends
    /// only when Chrome says so.
    fn forget_bodies(&self) {
        for active in self.state.lock_unpoisoned().requests() {
            for request in active.values_mut() {
                request.body = None;
            }
        }
    }

    fn event(&self, method: &str, params: &Value) {
        let mut state = self.state.lock_unpoisoned();
        if state.failure.is_some() {
            return;
        }
        // Before the rest: it compares with the document's previous loader.
        let State {
            load,
            frame,
            loader,
            reopened,
            ..
        } = &mut *state;
        if method == "Page.documentOpened" && params["frame"]["id"] == **frame {
            *reopened = Some(Reopened::new());
        } else if let Some(reopened) = reopened {
            reopened.event(method, params, frame);
        }
        if load.event(method, params, frame, loader) {
            self.wake();
        }
        self.track(state, method, params);
    }

    /// Follows the top document and its own fetches.
    fn track(&self, mut state: MutexGuard<'_, State>, method: &str, params: &Value) {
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
                state.commit(loader, params["type"] == "BackForwardCacheRestore");
            }
            "Page.frameStartedLoading"
            | "Page.navigatedWithinDocument"
            | "Page.frameStoppedLoading" => {
                if params["frameId"].as_str() != Some(&state.frame) {
                    return;
                }
                if !state.load_progress(method) {
                    drop(state);
                    return self.wake();
                }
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
            "Network.webSocketFrameSent" => {
                state.last_asked = Instant::now();
                return;
            }
            "Network.requestWillBeSent" => {
                if params["frameId"].as_str() != Some(&state.frame) {
                    return;
                }
                state.last_asked = Instant::now();
                if !matches!(params["type"].as_str(), Some("Fetch" | "XHR")) {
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
                if !state.request_ended(params) {
                    return;
                }
            }
            "Inspector.detached" => {
                state.failure = Some("Network idle monitoring target disconnected".into());
            }
            // The target and this session survive a renderer crash. The dead
            // document's requests never finish; the navigation that loads a
            // new renderer is tracked from its commit, as after attaching.
            "Inspector.targetCrashed" => state.lose_track(),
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

    /// Waits until a load that was stuck before the last action is all that
    /// keeps the page busy, and has been for `idle`; returns the page's timer
    /// count from before that action. Pending when [`Self::wait`] decides.
    async fn wait_but_for_stuck_load(
        &self,
        idle: Duration,
        start: Instant,
        timeout: Duration,
    ) -> i64 {
        let mut changes = self.changed.subscribe();
        loop {
            let stuck = self.state.lock_unpoisoned().stuck_load(timeout);
            let Some((timers, quiet_since)) = stuck else {
                return std::future::pending().await;
            };
            let quiet_since = quiet_since.map(|since| since.max(start));
            if quiet_since.is_some_and(|since| since.elapsed() >= idle) {
                return timers;
            }
            let quiet_at = quiet_since.and_then(|since| since.checked_add(idle));
            let change = changes.changed();
            // The ordinary wait reports a monitor that stopped.
            let _ = match quiet_at {
                Some(at) => tokio::time::timeout_at(at, change).await,
                None => Ok(change.await),
            };
        }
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
                let state = state.upgrade();
                drop(routes);
                if let Some(state) = state {
                    state.detached(id);
                }
                return true;
            }
        }
    }
    let Some((session, state)) = session.and_then(|id| Some((id, routes.get(id)?.upgrade())))
    else {
        return false;
    };
    drop(routes);
    if let Some(state) = state {
        state.route(session, method, params);
    }
    true
}

pub(super) fn disconnect(routes: &IdleRoutes) {
    for state in routes.lock_unpoisoned().values().filter_map(Weak::upgrade) {
        state.fail("Network idle transport disconnected");
    }
}

/// What a session needs to watch a page's documents and requests.
fn setup_commands() -> [(&'static str, Value); 3] {
    [
        ("Page.enable", json!({})),
        ("Page.setLifecycleEventsEnabled", json!({"enabled":true})),
        // This session reads events only; captures use the page's.
        ("Network.enable", json!(super::NETWORK_ENABLE_NO_BODIES)),
    ]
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
        let mut state = IdleState::new(target.into(), String::new(), fresh);
        state.filter = transport
            .distance()
            .map(|distance| Filter::new(transport, &session, target, distance));
        let monitor = Self {
            transport: Arc::downgrade(transport),
            session,
            state: Arc::new(state),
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
            try_join_all(setup_commands().map(|(method, params)| command(method, params))),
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
        let start = Instant::now();
        loop {
            let rest = timeout.saturating_sub(start.elapsed());
            self.state.wait(idle, rest).await?;
            if !self.caught_up().await? || self.state.is_quiet(idle, start)? {
                return Ok(());
            }
        }
    }

    /// Waits until every event that a distant Chrome has sent so far has been
    /// counted, since a link that stalls looks like a quiet page. False for a near
    /// one, whose events are here at once.
    pub(crate) async fn caught_up(&self) -> Result<bool> {
        let Some(filter) = &self.state.filter else {
            return Ok(false);
        };
        if !filter.caught_up().await? {
            // Answers come in the order Chrome sends them, behind the events.
            let transport = self.transport.upgrade();
            transport
                .ok_or_else(|| Error::transport("Network idle transport disconnected"))?
                .send::<_, Value>("Browser.getVersion", &json!({}))
                .await?;
        }
        Ok(true)
    }

    /// See [`IdleState::wait_but_for_stuck_load`].
    pub(crate) async fn wait_but_for_stuck_load(
        &self,
        idle: Duration,
        start: Instant,
        timeout: Duration,
    ) -> i64 {
        self.state
            .wait_but_for_stuck_load(idle, start, timeout)
            .await
    }

    /// Runs `run` once the page has loaded `bytes` more, instead of what an
    /// earlier call asked for. [`TOO_MUCH`] waits for no more than that and
    /// leaves an earlier call alone.
    pub(crate) fn after_loading(&self, bytes: usize, run: Box<dyn FnOnce(bool) + Send>) {
        let mut after = self.state.after.lock_unpoisoned();
        if bytes != TOO_MUCH || after.is_none() {
            *after = Some(After { left: bytes, run });
        }
        drop(after);
        if self.state.filter.as_ref().is_some_and(Filter::is_filtering) {
            self.state.loaded(TOO_MUCH);
        }
    }

    /// See [`State::action_started`].
    pub(crate) fn action_started(&self) -> bool {
        self.state.state.lock_unpoisoned().action_started()
    }

    /// The action went through; the page had set `timers` before it.
    pub(crate) fn action_sent(&self, timers: i64) {
        self.state.state.lock_unpoisoned().load.action_sent(timers);
    }

    /// A caller's wait ended, whatever its result.
    pub(crate) fn wait_ended(&self) {
        self.state.state.lock_unpoisoned().load.wait_ended();
    }

    /// Whether the document has sent no request and no socket message since
    /// `since`. False when that is unknown: from a distant Chrome, socket
    /// messages may be left out (see [`Filter`]).
    pub(crate) fn asked_nothing_since(&self, since: Instant) -> bool {
        self.state.filter.is_none()
            && self
                .state
                .usable()
                .is_ok_and(|state| state.last_asked < since)
    }

    /// See [`IdleState::is_quiet`].
    pub(crate) async fn is_quiet(&self, idle: Duration, since: Instant) -> Result<bool> {
        Ok(self.state.is_quiet(idle, since)?
            && (!self.caught_up().await? || self.state.is_quiet(idle, since)?))
    }

    /// Chrome's network error if the document's response broke off and the
    /// document has stopped loading, so the rest of it never comes. `None`
    /// while another navigation is under way.
    pub(crate) fn cut_off(&self) -> Option<String> {
        self.state.state.lock_unpoisoned().stopped_short()
    }

    /// Whether a script reopened the document with `document.open()`, has not
    /// done so again for a moment, and nothing it wrote or fetches is still on
    /// its way.
    pub(crate) fn left_open(&self) -> bool {
        self.state.state.lock_unpoisoned().left_open()
    }

    #[cfg(test)]
    pub(crate) fn loader(&self) -> String {
        self.state.state.lock_unpoisoned().loader.clone()
    }

    pub(crate) fn closed(&self) {
        self.state.fail("Network idle target closed");
        if let Some(filter) = &self.state.filter {
            filter.close();
        }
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
    async fn anything_the_document_sends_is_noted_even_what_idle_ignores() {
        let state = state(true);
        let asked = |since| state.state.lock().unwrap().last_asked >= since;
        for (method, params, noted) in [
            (
                "Network.requestWillBeSent",
                request("1", "Fetch", "main"),
                true,
            ),
            (
                "Network.requestWillBeSent",
                request("2", "Script", "main"),
                true,
            ),
            ("Network.webSocketFrameSent", json!({"requestId":"3"}), true),
            (
                "Network.requestWillBeSent",
                request("4", "Fetch", "child"),
                false,
            ),
            (
                "Network.webSocketFrameReceived",
                json!({"requestId":"3"}),
                false,
            ),
        ] {
            tokio::time::advance(Duration::from_secs(1)).await;
            let since = Instant::now();
            state.event(method, &params);
            assert_eq!(asked(since), noted, "{method} {params}");
        }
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

    #[test]
    fn only_the_documents_own_failed_response_cuts_it_off() {
        let state = state(true);
        let cut_off = || state.state.lock().unwrap().stopped_short();
        let navigated = |loader: &str| {
            state.event("Page.frameStartedLoading", &json!({"frameId":"main"}));
            state.event(
                "Page.frameNavigated",
                &json!({"frame":{"id":"main","loaderId":loader}}),
            );
        };
        let failed = |request: &str, canceled: bool| {
            state.event(
                "Network.loadingFailed",
                &json!({"requestId":request,"type":"Document","errorText":"net::ERR_X","canceled":canceled}),
            );
        };
        let stopped =
            |frame: &str| state.event("Page.frameStoppedLoading", &json!({"frameId":frame}));

        navigated("page");
        failed("iframe", false);
        failed("page", true);
        stopped("main");
        assert_eq!(cut_off(), None);

        navigated("cut");
        failed("cut", false);
        stopped("child");
        assert_eq!(cut_off(), None, "the document still loads");
        stopped("main");
        assert_eq!(cut_off().as_deref(), Some("net::ERR_X"));

        // Another navigation starts, and is then replaced by a download.
        state.event("Page.frameStartedLoading", &json!({"frameId":"main"}));
        assert_eq!(cut_off(), None);
        stopped("main");
        assert!(cut_off().is_some());
        // The old document's end says nothing about the next one.
        navigated("next");
        failed("cut", false);
        stopped("main");
        assert_eq!(cut_off(), None);

        navigated("cut");
        failed("cut", false);
        state.event("Inspector.targetCrashed", &json!({}));
        stopped("main");
        assert_eq!(cut_off(), None);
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

    const LOOK: Duration = Duration::from_millis(1500);

    /// A parsed page whose load event waits for an image, after a first look
    /// that sat that out, `before` and six more silent seconds.
    async fn stuck_page(before: &[(&str, Value)]) -> IdleState {
        let state = state(true);
        state.state.lock().unwrap().loaded = false;
        state.event(
            "Network.requestWillBeSent",
            &request("img", "Image", "main"),
        );
        state.event(
            "Page.lifecycleEvent",
            &json!({"frameId":"main","loaderId":"loader","name":"DOMContentLoaded"}),
        );
        end_wait(&state);
        for (method, params) in before {
            state.event(method, params);
        }
        tokio::time::advance(LOOK * 4).await;
        state
    }

    fn end_wait(state: &IdleState) {
        state.state.lock().unwrap().load.wait_ended();
    }

    /// Whether a look after an action that caused `events` ends early.
    async fn look_after(state: &IdleState, events: &[(&str, Value)]) -> bool {
        state.state.lock().unwrap().action_started();
        for (method, params) in events {
            state.event(method, params);
        }
        state.state.lock().unwrap().load.action_sent(3);
        let start = Instant::now();
        let quiet = state.wait_but_for_stuck_load(Duration::from_millis(200), start, LOOK);
        let ended = tokio::time::timeout(LOOK, quiet).await == Ok(3);
        end_wait(state);
        ended
    }

    #[tokio::test(start_paused = true)]
    async fn a_look_after_an_action_ignores_a_load_stuck_before_it() {
        let started = |id, kind| ("Network.requestWillBeSent", request(id, kind, "main"));
        let ended = |id| ("Network.loadingFinished", json!({"requestId":id}));
        let state = stuck_page(&[]).await;
        for events in [
            vec![],
            vec![started("a", "Fetch"), ended("a")],
            vec![started("b", "Image"), ended("b")],
            vec![started("7.2", "Script"), ended("7.2")],
            vec![started("c", "Ping")],
        ] {
            assert!(look_after(&state, &events).await, "{events:?}");
        }
        // Only a pending load is worth asking the page for its timers.
        assert!(state.state.lock().unwrap().action_started());
        state.state.lock().unwrap().loaded = true;
        assert!(!state.state.lock().unwrap().action_started());
        state.state.lock().unwrap().loaded = false;
        end_wait(&state);
        // The ordinary wait still wants the load event.
        assert!(state.wait(Duration::ZERO, Duration::ZERO).await.is_err());
        // What an action leaves unfinished holds its look, and later ones
        // until it has been stuck for long as well.
        assert!(!look_after(&state, &[started("d", "Image")]).await);
        assert!(!look_after(&state, &[]).await);
        tokio::time::advance(LOOK * 4).await;
        assert!(look_after(&state, &[]).await);
        // The page's own fetches hold every look, however old.
        assert!(!look_after(&state, &[started("e", "Fetch")]).await);
        tokio::time::advance(LOOK * 4).await;
        assert!(!look_after(&state, &[]).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_may_show_a_late_result_keeps_the_whole_look() {
        for held in [
            (
                "Network.requestWillBeSent",
                request("7.1", "Script", "main"),
            ),
            (
                "Network.requestWillBeSent",
                request("x", "Document", "main"),
            ),
            ("Network.requestWillBeSent", request("x", "Fetch", "child")),
            ("Page.frameStartedLoading", json!({"frameId":"child"})),
            ("Network.webSocketCreated", json!({"requestId":"x"})),
        ] {
            let state = stuck_page(&[]).await;
            assert!(
                !look_after(&state, std::slice::from_ref(&held)).await,
                "{held:?}"
            );
        }
        // A connection from before the action may carry its answer.
        for open in [
            ("Network.requestWillBeSent", request("x", "XHR", "main")),
            ("Network.requestWillBeSent", request("x", "XHR", "child")),
            (
                "Network.requestWillBeSent",
                request("x", "EventSource", "main"),
            ),
            ("Network.webSocketCreated", json!({"requestId":"x"})),
            ("Network.webTransportCreated", json!({"transportId":"x"})),
            (
                "Network.requestWillBeSent",
                request("WORKER", "Script", "main"),
            ),
        ] {
            let state = stuck_page(std::slice::from_ref(&open)).await;
            assert!(!look_after(&state, &[]).await, "{open:?}");
        }
        // A page that was active on its own, or whose load still moves.
        for event in [
            ("Network.requestWillBeSent", request("x", "Fetch", "main")),
            ("Network.dataReceived", json!({"requestId":"img"})),
        ] {
            let state = stuck_page(&[]).await;
            assert!(look_after(&state, &[]).await);
            state.event(event.0, &event.1);
            state.event("Network.loadingFinished", &json!({"requestId":"x"}));
            tokio::time::advance(LOOK * 3).await;
            assert!(!look_after(&state, &[]).await, "{event:?}");
        }
        // A new document proves nothing yet.
        let state = stuck_page(&[]).await;
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"new"}}),
        );
        tokio::time::advance(LOOK * 4).await;
        assert!(!look_after(&state, &[]).await);
        // Without an action, or with a longer wait, the load counts.
        let state = stuck_page(&[]).await;
        let quiet = |timeout| {
            let idle = Duration::from_millis(200);
            tokio::time::timeout(
                LOOK,
                state.wait_but_for_stuck_load(idle, Instant::now(), timeout),
            )
        };
        assert!(quiet(LOOK).await.is_err());
        state.state.lock().unwrap().action_started();
        state.state.lock().unwrap().load.action_sent(3);
        assert!(quiet(LOOK * 2).await.is_err());
        assert!(quiet(LOOK).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_script_or_frame_may_carry_the_answer_to_a_request() {
        let fetch = [
            ("Network.requestWillBeSent", request("f", "Fetch", "main")),
            ("Network.loadingFinished", json!({"requestId":"f"})),
        ];
        let beacon = [("Network.requestWillBeSent", request("p", "Ping", "main"))];
        for (stuck, over) in [
            (
                (
                    "Network.requestWillBeSent",
                    request("7.1", "Script", "main"),
                ),
                ("Network.loadingFinished", json!({"requestId":"7.1"})),
            ),
            (
                ("Page.frameStartedLoading", json!({"frameId":"child"})),
                ("Page.frameStoppedLoading", json!({"frameId":"child"})),
            ),
        ] {
            let state = stuck_page(&[stuck]).await;
            end_wait(&state);
            tokio::time::advance(LOOK * 4).await;
            assert!(look_after(&state, &[]).await);
            assert!(!look_after(&state, &fetch).await);
            assert!(!look_after(&state, &beacon).await);
            assert!(look_after(&state, &[]).await);
            state.event(over.0, &over.1);
            tokio::time::advance(LOOK * 4).await;
            assert!(look_after(&state, &fetch).await);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_event_during_the_look_restarts_its_quiet_period() {
        let state = stuck_page(&[]).await;
        state.state.lock().unwrap().action_started();
        state.state.lock().unwrap().load.action_sent(3);
        let start = Instant::now();
        let later = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let fetch = request("late", "Fetch", "main");
            state.event("Network.requestWillBeSent", &fetch);
            tokio::time::sleep(Duration::from_millis(400)).await;
            state.event("Network.loadingFinished", &json!({"requestId":"late"}));
        };
        let quiet = state.wait_but_for_stuck_load(Duration::from_millis(200), start, LOOK);
        assert_eq!(join(quiet, later).await.0, 3);
        assert_eq!(start.elapsed(), Duration::from_millis(750));
    }

    fn commit(state: &IdleState, loader: &str, kind: &str) {
        state.event("Page.frameStartedLoading", &json!({"frameId":"main"}));
        let frame = json!({"frame":{"id":"main","loaderId":loader},"type":kind});
        if kind == "BackForwardCacheRestore" {
            // Chrome's order for a restored page, which sends no load event.
            state.event("Page.frameStoppedLoading", &json!({"frameId":"main"}));
            state.event("Page.frameNavigated", &frame);
        } else {
            state.event("Page.frameNavigated", &frame);
            state.event("Page.frameStoppedLoading", &json!({"frameId":"main"}));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_restored_page_is_loaded_and_keeps_its_running_requests() {
        const RESTORED: &str = "BackForwardCacheRestore";
        let state = state(true);
        let idle = || state.is_quiet(Duration::ZERO, Instant::now());
        let ended = |id: &str| state.event("Network.loadingFinished", &json!({"requestId":id}));
        for id in ["frozen", "ends-while-away"] {
            state.event("Network.requestWillBeSent", &request(id, "Fetch", "main"));
        }
        commit(&state, "next", "Navigation");
        assert!(
            idle().unwrap(),
            "the old page's requests are not this one's"
        );
        ended("ends-while-away");
        commit(&state, "loader", RESTORED);
        assert!(!idle().unwrap());
        ended("frozen");
        assert!(idle().unwrap());
        commit(&state, "next", RESTORED);
        assert!(idle().unwrap());

        // Only so many documents are remembered.
        for index in 0..MAX_LEFT * 2 {
            let id = format!("r{index}");
            let mut running = request(&id, "Fetch", "main");
            running["loaderId"] = state.state.lock().unwrap().loader.clone().into();
            state.event("Network.requestWillBeSent", &running);
            commit(&state, &format!("d{index}"), "Navigation");
        }
        assert_eq!(state.state.lock().unwrap().left.len(), MAX_LEFT);
        commit(&state, "next", RESTORED);
        assert!(idle().is_err(), "its requests were forgotten");
    }

    #[tokio::test(start_paused = true)]
    async fn a_restored_page_from_before_attaching_may_have_unseen_requests() {
        let state = state(false);
        commit(&state, "next", "Navigation");
        assert!(state.is_quiet(Duration::ZERO, Instant::now()).unwrap());
        commit(&state, "loader", "BackForwardCacheRestore");
        assert!(state.is_quiet(Duration::ZERO, Instant::now()).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn moving_within_the_document_is_no_activity() {
        const SECOND: Duration = Duration::from_secs(1);
        let state = state(true);
        let main = json!({"frameId":"main"});
        let start = Instant::now();
        let load = |within: bool| {
            state.event("Page.frameStartedLoading", &main);
            if within {
                state.event("Page.navigatedWithinDocument", &main);
            }
            assert!(!state.is_quiet(Duration::ZERO, start).unwrap());
            state.event("Page.frameStoppedLoading", &main);
        };
        tokio::time::advance(SECOND).await;
        load(true);
        assert!(state.is_quiet(SECOND, start).unwrap());
        // A navigation that ends without a document, such as a download.
        load(false);
        assert!(!state.is_quiet(SECOND, start).unwrap());
        // The end of a new document's load, whatever the document did meanwhile.
        tokio::time::advance(SECOND).await;
        state.event("Page.frameStartedLoading", &main);
        state.event(
            "Page.frameNavigated",
            &json!({"frame":{"id":"main","loaderId":"new"}}),
        );
        state.event("Page.navigatedWithinDocument", &main);
        tokio::time::advance(SECOND).await;
        assert!(!state.is_quiet(SECOND, start).unwrap());
        state.event("Page.frameStoppedLoading", &main);
        assert!(!state.is_quiet(SECOND, start).unwrap());
        // A request during the move counts.
        tokio::time::advance(SECOND).await;
        state.event("Page.frameStartedLoading", &main);
        let mut fetch = request("fetch", "Fetch", "main");
        fetch["loaderId"] = "new".into();
        state.event("Network.requestWillBeSent", &fetch);
        state.event("Page.navigatedWithinDocument", &main);
        state.event("Page.frameStoppedLoading", &main);
        state.event("Network.loadingFinished", &json!({"requestId":"fetch"}));
        assert!(!state.is_quiet(SECOND, start).unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_reopened_document_is_there_once_nothing_it_waits_for_is_left() {
        const GRACE: Duration = Duration::from_millis(500);
        let state = state(true);
        let left_open = || state.state.lock().unwrap().left_open();
        let opened = |frame: &str| {
            state.event("Page.documentOpened", &json!({"frame":{"id":frame}}));
        };
        opened("child");
        tokio::time::advance(GRACE).await;
        assert!(!left_open());
        opened("main");
        assert!(!left_open());
        for kind in ["Script", "Stylesheet", "Fetch"] {
            state.event("Network.requestWillBeSent", &request("1.2", kind, "main"));
            tokio::time::advance(GRACE).await;
            assert!(!left_open(), "{kind}");
            state.event("Network.loadingFinished", &json!({"requestId":"1.2"}));
            assert!(!left_open(), "{kind}: the reply may be written next");
            tokio::time::advance(GRACE).await;
            assert!(left_open(), "{kind}");
        }
        for kind in ["Image", "Media"] {
            state.event("Network.requestWillBeSent", &request("1.3", kind, "main"));
            assert!(left_open(), "{kind}");
        }
        opened("main");
        assert!(!left_open(), "it may still be written to");
        tokio::time::advance(GRACE).await;
        assert!(left_open());
        commit(&state, "new", "Navigation");
        assert!(!left_open());
    }
}
