//! CDP Transport Layer
//!
//! Handles communication with Chrome via WebSocket (tokio-tungstenite) or,
//! for a Chrome eoka starts without a debugging port, its `DevTools` pipe.
//! Includes built-in filtering to block detectable CDP commands.

use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::Either;
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};
use tokio_tungstenite::WebSocketStream;

mod connect;
mod deflate;
mod interception;
mod link;
mod outlived;
mod pause_body;
mod pending;
#[cfg(unix)]
mod pipe;
mod process;
mod reader;
mod runtime;
mod shutdown;
mod starved;
mod writer;

use super::network_idle::{self, IdleRoutes, IdleState};
use super::network_use::{self, NetworkSwitch, NetworkUse};
use crate::error::{Error, Result};
use crate::util::LockExt;
pub use connect::CommandFilter;
#[cfg(test)]
use connect::{TransportParts, Wire};
pub use interception::RequestPause;
use interception::{
    request_interception_command, FetchInterceptor, RequestRoute, RequestRoutes, ResponseRoute,
    ResponseRoutes,
};
use link::{Link, LinkStream};
pub use pending::CommandDispatch;
pub(crate) use pending::OpenQuestion;
use pending::{
    crash_session, fail_pending, fail_session_pending, survives_crash, target_crashed,
    CommandResponse, CompletionRoutes, PendingMap, PendingRegistration, PendingRequest, Sessions,
    WithdrawOnDrop, DISPATCH_CLAIMED, DISPATCH_SENT, NAVIGATION_STARTS,
};
#[cfg(unix)]
pub(crate) use process::chrome_version_output;
use process::ChildCleanupGuard;
pub(crate) use process::{
    close_child, launch_chrome_with_profile_dir, names_debugging_port, stop_child, DevTools,
    DevToolsChannel,
};
pub(super) use reader::parse_event;
pub(crate) use runtime::RuntimeDirectory;
use shutdown::{ShutdownHandle, SocketShutdownGuard};

/// A connected WebSocket stream.
type WsStream = WebSocketStream<LinkStream>;
/// Write half of the connection to Chrome: a WebSocket or the `DevTools` pipe.
type WsSink = std::pin::Pin<
    Box<dyn futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Send>,
>;
/// Read half of the connection to Chrome.
type WsSource = std::pin::Pin<
    Box<
        dyn futures_util::Stream<
                Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
            > + Send,
    >,
>;

/// Write half, owned by the writer task. `close` also locks it for the
/// best-effort close frame; nothing else writes to the socket.
type SharedSink = Arc<Mutex<WsSink>>;

/// Why the connection stopped, recorded by whichever task saw it first.
type CloseReason = Arc<std::sync::Mutex<Option<String>>>;

fn record_close_reason(reason: &CloseReason, text: &str) {
    reason
        .lock_unpoisoned()
        .get_or_insert_with(|| text.to_owned());
}

/// One frame for the writer task. Commands carry their dispatch state so a
/// sender cancelled while queued is skipped instead of written later.
struct WriteItem {
    message: Message,
    claim: Option<Arc<AtomicU8>>,
    ack: Option<oneshot::Sender<Result<()>>>,
}

type WriteQueue = mpsc::UnboundedSender<WriteItem>;

/// Command ids stay below the automatic-reply range; both stay within int32,
/// because `DevTools` silently drops commands whose ids fall outside it.
const COMMAND_ID_MIN: u64 = 1;
const COMMAND_ID_MAX: u64 = 999_999_999;
pub(super) const AUTO_ID_MIN: u64 = 1_000_000_000;
pub(super) const AUTO_ID_MAX: u64 = i32::MAX as u64;

/// The id after `current` in `min..=max`, wrapping to `min`.
fn wrapping_next(current: u64, min: u64, max: u64) -> u64 {
    if current >= max {
        min
    } else {
        current + 1
    }
}

/// Take the id `counter` holds and advance it within `min..=max`.
pub(super) fn take_wrapping_id(counter: &AtomicU64, min: u64, max: u64) -> u64 {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = wrapping_next(current, min, max);
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return current,
            Err(actual) => current = actual,
        }
    }
}

#[derive(Serialize)]
struct CdpCommand<'a, P: Serialize> {
    id: u64,
    method: &'a str,
    params: &'a P,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
}

struct ReaderCompletionState {
    closed: Arc<AtomicBool>,
    reason: CloseReason,
    shutdown: SocketShutdownGuard,
    lifecycle: LifecycleSink,
    attach_routes: AttachRoutes,
    sessions: Arc<Sessions>,
    /// Signalled by the writer when it gives up, and when a silent connection
    /// turns out to be over. Shutting the socket down does not wake a pending
    /// read on every platform (Windows), so the reader also stops on this.
    writer_failed: Arc<tokio::sync::Notify>,
}

impl ReaderCompletionState {
    /// Ends the reader from outside, for the reason given.
    fn give_up(&self) -> impl FnOnce(&str) {
        let (reason, stop) = (Arc::clone(&self.reason), Arc::clone(&self.writer_failed));
        move |why| {
            record_close_reason(&reason, why);
            stop.notify_one();
        }
    }
}

/// Target lifecycle notifications for the connection's per-target state.
/// Delivered on a dedicated channel so a lagging event subscriber cannot lose them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetLifecycle {
    /// A session was detached; the target may or may not still exist.
    Detached { target_id: String },
    /// The target no longer exists (sent only while target discovery is on).
    Destroyed { target_id: String },
}

type LifecycleSink = Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<TargetLifecycle>>>>;

/// Listeners for `Target.attachedToTarget`/`detachedFromTarget` only. Child
/// setup needs every one of these and nothing else; on the broadcast channel
/// each page's listener would wake for every event of the browser and could
/// lag behind a flood, missing an attach that leaves a child paused.
type AttachRoutes = Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<Arc<CdpEvent>>>>>;

/// Largest CDP message accepted, matching Puppeteer. Full-page screenshots and
/// response bodies are base64 JSON and routinely exceed tens of MiB. tungstenite
/// cannot skip an oversized message, so exceeding this closes the connection.
const MAX_CDP_MESSAGE_BYTES: usize = 256 * 1024 * 1024;

/// WebSocket limits for every CDP socket, including the proxy's.
pub(super) fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_CDP_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_CDP_MESSAGE_BYTES))
}

/// Broadcast capacity for CDP events; see [`Transport::subscribe`] for lag.
pub const EVENT_CHANNEL_CAPACITY: usize = 4096;

/// Default per-command CDP response timeout.
pub(crate) const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(30);

/// Check if a command should be blocked (highly detectable by anti-bot)
fn is_blocked(method: &str) -> bool {
    matches!(
        method,
        "Runtime.enable"
            | "Runtime.disable"
            | "HeapProfiler.enable"
            | "HeapProfiler.disable"
            | "Profiler.enable"
            | "Profiler.disable"
            | "Debugger.enable"
            | "Debugger.disable"
            | "Console.enable"
            | "Console.disable"
    )
}

/// CDP transport with owned request-pause routing and automatic continuation.
///
/// # Drop
///
/// Dropping the last handle closes the socket, stops the reader and writer
/// tasks, fails pending commands, and, when this transport launched Chrome,
/// kills that Chrome and removes its runtime directory. A Chrome it only
/// connected to keeps running.
pub struct Transport {
    target_discovery: tokio::sync::OnceCell<()>,
    /// The [`DownloadWatch`](crate::DownloadWatch)es that read Chrome's download
    /// events. It sends them to a connection or not, whatever the context, so
    /// one that stops must leave them on for the others.
    pub(crate) download_watches: tokio::sync::Mutex<usize>,
    /// The Chrome child process (None when connecting to an existing instance
    /// or once owned cleanup has reaped it).
    child: std::sync::Mutex<Option<Child>>,
    runtime: std::sync::Mutex<Option<RuntimeDirectory>>,
    browser_endpoint: Option<String>,
    closed: Arc<AtomicBool>,
    /// WebSocket write half, owned by the writer task.
    writer: SharedSink,
    /// Normal-priority lane to the writer task (automatic replies use their own).
    commands: WriteQueue,
    writer_handle: tokio::task::JoinHandle<()>,
    lifecycle: LifecycleSink,
    attach_routes: AttachRoutes,
    /// Shuts the connection down without the writer lock, even under
    /// backpressure.
    shutdown_socket: Arc<ShutdownHandle>,
    /// Next message ID
    next_id: AtomicU64,
    /// Pending requests waiting for responses
    pending: Arc<PendingMap>,
    /// Crashed sessions and document counts, kept by the reader.
    sessions: Arc<Sessions>,
    completion_routes: Arc<CompletionRoutes>,
    pub(super) windows: super::window_turns::Windows,
    /// Weak reference: only the reader keeps the event stream open.
    event_tx: broadcast::WeakSender<Arc<CdpEvent>>,
    listened_to: AtomicBool,
    response_routes: ResponseRoutes,
    request_routes: RequestRoutes,
    idle_routes: IdleRoutes,
    request_base_auth: bool,
    /// Proxy credentials of sessions whose proxy is not the browser's.
    session_auth: interception::SessionAuth,
    network_uses: super::network_use::NetworkUses,
    /// Timeout for CDP commands
    cmd_timeout: std::time::Duration,
    /// How long a renderer command waits before its page is probed, and how
    /// long the probe may take before the page counts as unresponsive.
    pub(super) probe: ProbeTiming,
    /// Traffic of the WebSocket to a Chrome eoka did not start; `None` for its
    /// own, whose exit closes the connection.
    link: Option<Arc<Link>>,
    /// Reader task handle — checked for exit before sending commands.
    reader_handle: tokio::task::JoinHandle<()>,
    /// When true, refuse "detectable" commands (`Runtime.enable`, etc.) with an
    /// error instead of sending them. Defaults to true. Disable when you own the
    /// browser session and need full DevTools-equivalent control.
    filter_cdp: bool,
}

/// Why a page that has loaded nothing since eoka attached may not answer.
const HELD_PAGE: &str = "a script or JavaScript dialog may be blocking the page or, if it is \
     new, another client of this Chrome is suspended while it holds new pages";

/// When [`Transport::wait_probed`] probes a page, and for how long.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProbeTiming {
    pub(super) after: Duration,
    pub(super) timeout: Duration,
}

impl ProbeTiming {
    /// For an iframe whose page has answered already: the page can do without
    /// it. One that is merely busy answers sooner.
    pub(crate) const IFRAME: Self = Self {
        after: Duration::from_secs(2),
        timeout: Duration::from_secs(2),
    };
}

impl Default for ProbeTiming {
    /// A hung page fails after ~10s instead of the 30s command deadline; a
    /// script that blocks the page for longer is reported rather than waited
    /// out, unless its machine holds it up.
    fn default() -> Self {
        Self {
            after: Duration::from_secs(5),
            timeout: Duration::from_secs(5),
        }
    }
}

/// An event Chrome sent, as [`Transport::subscribe`] broadcasts it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CdpEvent {
    /// Event method name (e.g. "Network.requestWillBeSent").
    pub method: String,
    /// Event payload.
    pub params: Value,
    /// Session ID the event originated from, if any.
    pub session_id: Option<crate::SessionId>,
}

/// A command on its way to the writer task.
struct QueuedCommand {
    written: QueuedWrite,
    response: CommandResponse,
}

struct QueuedWrite(oneshot::Receiver<Result<()>>);

impl QueuedWrite {
    async fn wait(self) -> Result<()> {
        self.0
            .await
            .map_err(|_| Error::transport("CDP writer stopped before writing the command"))?
    }
}

impl Transport {
    pub(crate) async fn ensure_target_discovery(&self) -> Result<()> {
        self.target_discovery
            .get_or_try_init(|| async {
                self.send::<_, Value>("Target.setDiscoverTargets", &json!({"discover":true}))
                    .await?;
                Ok::<_, Error>(())
            })
            .await?;
        Ok(())
    }
    pub(crate) fn browser_endpoint(&self) -> Option<&str> {
        self.browser_endpoint.as_deref()
    }

    pub(crate) fn command_timeout(&self) -> Duration {
        self.cmd_timeout
    }

    /// How many main-frame documents `session` has committed. A backend node
    /// id is only meaningful within one count: a new renderer (after a crash
    /// or a cross-site navigation) numbers its nodes from scratch.
    pub(crate) fn document_epoch(&self, session: &str) -> u64 {
        self.sessions.lock_unpoisoned().document(session)
    }

    /// The URL of a navigation of `frame` (any frame when `None`) in
    /// `session` that has neither committed nor stopped yet.
    pub(crate) fn pending_navigation(&self, session: &str, frame: Option<&str>) -> Option<String> {
        self.sessions
            .lock_unpoisoned()
            .pending_navigation(session, frame)
    }

    /// Whether the page asked to navigate `frame` a moment ago and Chrome has
    /// neither started nor cancelled it. True for [`NAVIGATION_STARTS`] at most.
    pub(crate) fn is_leaving(&self, session: &str, frame: &str) -> bool {
        self.sessions
            .lock_unpoisoned()
            .requested_at(session, frame)
            .is_some_and(|asked| asked.elapsed() < NAVIGATION_STARTS)
    }

    /// Whether this is a Chrome eoka started, so one on this machine.
    #[cfg(target_os = "linux")]
    pub(crate) fn owns_chrome(&self) -> bool {
        self.child.lock_unpoisoned().is_some()
    }

    /// The JavaScript dialog open on `session`, if any.
    pub(crate) fn dialog(&self, session: &str) -> Option<crate::JavaScriptDialog> {
        self.sessions.lock_unpoisoned().dialog(session)
    }

    /// Resolves once a dialog is open on `session` (at once if one is).
    pub(crate) async fn dialog_opened(&self, session: &str) -> crate::JavaScriptDialog {
        let mut changes = self.sessions.lock_unpoisoned().dialog_changes();
        loop {
            if let Some(dialog) = self.dialog(session) {
                return dialog;
            }
            if changes.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Resolves once no dialog is open on `session` (at once if none is).
    pub(crate) async fn dialog_gone(&self, session: &str) {
        let mut changes = self.sessions.lock_unpoisoned().dialog_changes();
        while self.dialog(session).is_some() {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// Whether `session`'s renderer crashed and no navigation has replaced it.
    pub(crate) fn is_crashed(&self, session: &str) -> bool {
        self.sessions.lock_unpoisoned().is_crashed(session)
    }

    /// Whether the WebSocket reader or writer has exited.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
            || self.reader_handle.is_finished()
            || self.writer_handle.is_finished()
    }

    /// How long Chrome took to answer when connecting, if a network lies between
    /// here and a Chrome that eoka did not start.
    pub(crate) fn distance(&self) -> Option<Duration> {
        self.link.as_ref()?.distance()
    }

    /// Take Chrome for one that is `distance` away.
    #[cfg(test)]
    pub(crate) fn set_distance(&self, distance: Duration) {
        if let Some(link) = &self.link {
            link.set_distant(distance);
        }
    }

    /// Attach to a target with a flattened session and return the session id.
    pub(crate) async fn attach_to_target(&self, target_id: &str) -> Result<String> {
        let attached: super::types::TargetAttachToTargetResult = self
            .send(
                "Target.attachToTarget",
                &super::types::TargetAttachToTarget {
                    target_id: target_id.to_owned(),
                    flatten: true,
                },
            )
            .await?;
        Ok(attached.session_id)
    }

    /// Detach a flattened session.
    pub(crate) async fn detach_session(&self, session_id: &str) -> Result<()> {
        self.send::<_, Value>("Target.detachFromTarget", &json!({"sessionId": session_id}))
            .await
            .map(drop)
    }

    /// `Target.getTargetInfo` for one target, unparsed.
    pub(crate) async fn target_info(&self, target_id: &str) -> Result<Value> {
        self.send("Target.getTargetInfo", &json!({"targetId": target_id}))
            .await
    }

    /// Receive every `Target.attachedToTarget` and `Target.detachedFromTarget`
    /// event from now on, unbounded, so the receiver never lags. Ends when
    /// the connection closes.
    pub(crate) fn subscribe_attachments(&self) -> mpsc::UnboundedReceiver<Arc<CdpEvent>> {
        let (sender, receiver) = mpsc::unbounded_channel();
        if !self.is_closed() {
            self.attach_routes.lock_unpoisoned().push(sender);
        }
        receiver
    }

    /// Receive target lifecycle notifications. Replaces any earlier receiver.
    pub(crate) fn watch_target_lifecycle(&self) -> mpsc::UnboundedReceiver<TargetLifecycle> {
        let (sender, receiver) = mpsc::unbounded_channel();
        *self.lifecycle.lock_unpoisoned() = Some(sender);
        receiver
    }

    /// Refuse commands the stealth filter blocks with an error, not an empty result.
    fn check_filter(&self, method: &str) -> Result<()> {
        if self.filter_cdp && is_blocked(method) {
            tracing::debug!("Blocked CDP command: {}", method);
            return Err(Error::cdp_parts(
                Some(method.to_owned()),
                None,
                "blocked by the stealth command filter (filter_cdp; Mode::Plain allows it)",
            ));
        }
        Ok(())
    }

    /// Internal: send a CDP command with optional session ID. One deadline
    /// covers queueing, writing and the reply.
    async fn send_impl<C, R>(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: &C,
        dispatch: Option<&CommandDispatch>,
    ) -> Result<R>
    where
        C: Serialize,
        R: DeserializeOwned,
    {
        let claim = match dispatch {
            Some(dispatch) => dispatch.claim()?,
            None => Arc::new(AtomicU8::new(DISPATCH_CLAIMED)),
        };
        let _withdraw = WithdrawOnDrop(Arc::clone(&claim));
        self.check_filter(method)?;
        if let Some(link) = self.link.as_ref().filter(|_| !self.is_closed()) {
            link.check(method)?;
        }
        let session = session_id.map(Arc::<str>::from);
        let queue = || self.queue_command(session.as_ref(), method, params, claim);
        let network = session_id.filter(|_| method.starts_with("Network."));
        let queued = if let Some(network) = network.map(|session| self.network_use(session)) {
            let mut state = network.state();
            state.sending(method);
            queue()?
        } else {
            queue()?
        };
        parse_reply(&self.answer(session.as_ref(), method, queued).await?)
    }

    /// Turns `session`'s Network domain on or down, as `decide` finds right at
    /// the moment that the command is queued; not at all for `None`.
    pub(super) async fn set_network(
        &self,
        session: &str,
        network: &NetworkUse,
        decide: impl FnOnce(&mut network_use::State) -> Option<NetworkSwitch>,
    ) -> Result<()> {
        let claim = Arc::new(AtomicU8::new(DISPATCH_CLAIMED));
        let _withdraw = WithdrawOnDrop(Arc::clone(&claim));
        let session = Arc::<str>::from(session);
        let (method, queued) = {
            let mut state = network.state();
            let (method, params) = match decide(&mut state) {
                Some(NetworkSwitch::On(enable)) => ("Network.enable", json!(enable)),
                Some(NetworkSwitch::Off) => ("Network.disable", json!({})),
                None => return Ok(()),
            };
            if let Some(link) = self.link.as_ref().filter(|_| !self.is_closed()) {
                link.check(method)?;
            }
            let queued = self.queue_command(Some(&session), method, &params, claim)?;
            (method, queued)
        };
        self.answer(Some(&session), method, queued).await.map(drop)
    }

    /// Queues a command at once; [`Self::answer`] waits for it.
    fn queue_command<C: Serialize>(
        &self,
        session: Option<&Arc<str>>,
        method: &str,
        params: &C,
        claim: Arc<AtomicU8>,
    ) -> Result<QueuedCommand> {
        let (data, response) = self.prepare_command(session, method, params, false)?;
        let written = self.queue_write(data, claim)?;
        Ok(QueuedCommand { written, response })
    }

    /// The reply to a queued command. One deadline covers writing it and the
    /// reply.
    async fn answer(
        &self,
        session: Option<&Arc<str>>,
        method: &str,
        queued: QueuedCommand,
    ) -> Result<Box<RawValue>> {
        let QueuedCommand { written, response } = queued;
        let id = response.registration.id;
        let probed = session.filter(|_| !survives_crash(method));
        tokio::time::timeout(self.cmd_timeout, async {
            written.wait().await?;
            tracing::trace!("Sent CDP command: {} (id={})", method, id);
            match probed {
                Some(session) => {
                    let reply = std::pin::pin!(response.wait());
                    self.wait_probed(session, method, reply, self.probe).await
                }
                None => response.wait().await,
            }
        })
        .await
        .map_err(|_| {
            // Not Transport: the socket is alive, Chrome just did not answer.
            let mut message = format!(
                "CDP command {method} (id={id}) exceeded its {:?} deadline",
                self.cmd_timeout
            );
            if let Some(held) = probed.and_then(|session| self.held_by_navigation(session)) {
                message.push_str(": ");
                message.push_str(&held);
            } else if session.is_some_and(|session| self.may_be_a_held_page(session)) {
                message.push_str(": ");
                message.push_str(HELD_PAGE);
            }
            Error::coded(crate::ErrorCode::Unresponsive, message)
        })?
    }

    /// Read from an iframe's own session without waiting long for one that
    /// hangs: `None` once it has left the question and a probe unanswered for
    /// `patience`, while the browser itself still answers.
    ///
    /// The question then stays open, and until its answer arrives or the
    /// session ends the iframe counts as silent: see [`Self::is_silent`].
    /// Dropping the returned [`OpenQuestion`] ends that too.
    pub(crate) async fn ask_frame<R: DeserializeOwned>(
        &self,
        session: &str,
        method: &str,
        patience: ProbeTiming,
    ) -> Result<std::result::Result<R, OpenQuestion>> {
        self.check_filter(method)?;
        if let Some(link) = self.link.as_ref().filter(|_| !self.is_closed()) {
            link.check(method)?;
        }
        let session = Arc::<str>::from(session);
        let (data, response) = self.prepare_command(Some(&session), method, &json!({}), false)?;
        let id = response.registration.id;
        let claim = Arc::new(AtomicU8::new(DISPATCH_CLAIMED));
        let claimed = Arc::clone(&claim);
        let _withdraw = WithdrawOnDrop(Arc::clone(&claim));
        let mut reply = response.wait().boxed();
        let asked = tokio::time::timeout(self.cmd_timeout, async {
            self.write_command(data, claim).await?;
            self.wait_probed(&session, method, reply.as_mut(), patience)
                .await
        });
        let answer = asked.await.unwrap_or_else(|_| {
            // Also on a crowded machine, which says nothing about the iframe.
            let limit = self.cmd_timeout;
            let message = format!("CDP command {method} (id={id}) exceeded its {limit:?} deadline");
            Err(Error::coded(crate::ErrorCode::Unresponsive, message))
        });
        let error = match answer {
            Err(error) if error.code() == crate::ErrorCode::Unresponsive => error,
            answer => return parse_reply(&answer?).map(Ok),
        };
        // A browser that says nothing either tells nothing about the iframe.
        let params = json!({});
        let browser = self.ask(None, "Browser.getVersion", &params);
        let browser = tokio::time::timeout(self.probe.timeout, browser).await;
        if !matches!(browser, Ok(Some(_))) {
            return Err(error);
        }
        if claimed.load(Ordering::Acquire) != DISPATCH_SENT {
            return Err(error);
        }
        if let Some(request) = self.pending.lock_unpoisoned().get_mut(&id) {
            request.overdue = true;
            return Ok(Err(OpenQuestion { _reply: reply }));
        }
        parse_reply(&reply.await?).map(Ok)
    }

    /// Whether `session`'s iframe owes the answer to a question
    /// [`Self::ask_frame`] left open. Its renderer-side commands fail at once.
    pub(crate) fn is_silent(&self, session: &str) -> bool {
        pending::is_silent(&self.pending.lock_unpoisoned(), session)
    }

    /// Wait for a command the page's renderer answers. Once it has waited
    /// `probe.after`, a trivial `Runtime.evaluate` asks the same session
    /// whether its renderer answers at all: any reply (an error included) means
    /// it does and the wait goes on; none within `probe.timeout` means the page
    /// is stuck (a script that never yields, an open dialog, a frozen Chrome),
    /// and the command fails with `unresponsive` instead of waiting out the
    /// whole command deadline. On a link that still delivers earlier data, the
    /// page's answer may be queued behind it: see [`Self::caught_up`]. On a slow
    /// or crowded machine the page may be working all the same: see
    /// [`Self::wait_while_starved`].
    async fn wait_probed(
        &self,
        session: &Arc<str>,
        method: &str,
        mut reply: Pin<&mut (impl Future<Output = Result<Box<RawValue>>> + Send + ?Sized)>,
        timing: ProbeTiming,
    ) -> Result<Box<RawValue>> {
        let started = tokio::time::Instant::now();
        loop {
            if let Ok(reply) = tokio::time::timeout(timing.after, reply.as_mut()).await {
                return reply;
            }
            let mut probe = std::pin::pin!(self.probe(session));
            let overdue = Box::pin(self.wait_while_starved(session, timing.timeout));
            let answered = futures_util::future::select(reply.as_mut(), probe.as_mut());
            match futures_util::future::select(answered, overdue).await {
                Either::Left((Either::Left((reply, _)), _)) => return reply,
                Either::Left((Either::Right(((), _)), _)) => {}
                Either::Right(_) => {
                    // An answer that came just ahead of the end of the wait.
                    if let Some(reply) = reply.as_mut().now_or_never() {
                        return reply;
                    }
                    if probe.as_mut().now_or_never().is_some() {
                        continue;
                    }
                    if let Some(dialog) = self.dialog(session) {
                        return Err(dialog.blocks(false));
                    }
                    let elapsed = started.elapsed();
                    let message = match self.held_by_navigation(session) {
                        Some(held) => {
                            format!("CDP command {method} got no answer in {elapsed:?}: {held}")
                        }
                        None if self.link.as_ref().is_some_and(|link| link.is_doubtful()) => {
                            format!(
                                "CDP command {method} got no answer in {elapsed:?} and the \
                                 browser did not answer a ping either: the connection to it \
                                 may be lost, or Chrome is stopped"
                            )
                        }
                        None if self.may_be_a_held_page(session) => {
                            format!(
                                "CDP command {method} got no answer in {elapsed:?}: {HELD_PAGE}"
                            )
                        }
                        None => format!(
                            "CDP command {method} got no answer in {elapsed:?} and the page \
                             did not answer a liveness probe either: a script may be blocking \
                             it or a JavaScript dialog may be open"
                        ),
                    };
                    return Err(Error::coded(crate::ErrorCode::Unresponsive, message));
                }
            }
        }
    }

    /// Whether `session`'s page has loaded nothing since eoka attached, in a
    /// Chrome other clients may use.
    fn may_be_a_held_page(&self, session: &str) -> bool {
        self.link.is_some() && self.document_epoch(session) == 0
    }

    /// Why `session` may not answer: one of its navigations has not committed.
    fn held_by_navigation(&self, session: &str) -> Option<String> {
        self.pending_navigation(session, None).map(|url| {
            format!(
                "Chrome holds the page's commands while its navigation to {url} waits for the \
                 server; navigate elsewhere or reload to stop it"
            )
        })
    }

    /// One `Runtime.evaluate` of a constant in `session`, answered by its
    /// renderer's main thread. It runs no page code. Any reply counts.
    async fn probe(&self, session: &Arc<str>) {
        let params = json!({"expression": "0", "returnByValue": true, "silent": true});
        let answer = self.ask(Some(session), "Runtime.evaluate", &params).await;
        // The probe of a silent iframe is refused, which is no reply.
        if answer.is_none() && self.is_silent(session) {
            std::future::pending::<()>().await;
        }
    }

    /// Resolves once everything the browser had to send by now has arrived.
    ///
    /// Replies arrive in the order Chrome sends them, so on a slow link a small
    /// one waits for the large ones ahead of it. The browser process answers
    /// the question asked here at once, whatever the pages do: what has not
    /// arrived before that answer had not been sent. Gives up when the link
    /// stops delivering, and at once on one that has been silent. Chrome's own
    /// pipe and a Chrome eoka started have no such backlog.
    async fn caught_up(&self) {
        let Some(link) = self.link.as_ref().filter(|link| !link.is_doubtful()) else {
            return;
        };
        let params = json!({});
        let answer = async { drop(self.ask(None, "Browser.getVersion", &params).await) };
        link.while_delivering(self.probe.timeout, answer).await;
    }

    /// Send a command and wait for any reply to it: `None` for an error.
    async fn ask(
        &self,
        session: Option<&Arc<str>>,
        method: &str,
        params: &Value,
    ) -> Option<Box<RawValue>> {
        let (data, response) = self.prepare_command(session, method, params, false).ok()?;
        let claim = Arc::new(AtomicU8::new(DISPATCH_CLAIMED));
        self.write_command(data, claim).await.ok()?;
        response.wait().await.ok()
    }

    /// Register a pending reply and serialize the command. Ids are unique among
    /// pending commands and wrap within the command range.
    fn prepare_command<C: Serialize>(
        &self,
        session: Option<&Arc<str>>,
        method: &str,
        params: &C,
        completion: bool,
    ) -> Result<(String, CommandResponse)> {
        let mut pending = self.pending.lock_unpoisoned();
        if self.is_closed() {
            return Err(Error::transport("CDP transport is closed"));
        }
        if let Some(session) = session {
            if !survives_crash(method) && self.sessions.lock_unpoisoned().is_crashed(session) {
                return Err(target_crashed());
            }
            if !survives_crash(method) && pending::is_silent(&pending, session) {
                return Err(pending::frame_silent(method));
            }
        }
        let mut id = self.next_command_id();
        while pending.contains_key(&id) {
            id = self.next_command_id();
        }
        let completion = match (session, completion) {
            (Some(session), true) => {
                let mut routes = self.completion_routes.lock_unpoisoned();
                if routes.contains_key(session.as_ref()) {
                    return Err(Error::coded(
                        crate::ErrorCode::Busy,
                        "Native command completion is already owned for this session",
                    ));
                }
                routes.insert(Arc::clone(session), id);
                Some((Arc::clone(&self.completion_routes), Arc::clone(session)))
            }
            _ => None,
        };
        let (sender, receiver) = oneshot::channel();
        pending.insert(
            id,
            PendingRequest {
                sender,
                session: session.cloned(),
                survives_crash: survives_crash(method),
                overdue: false,
            },
        );
        drop(pending);
        // Dropping `response` on a serialization error withdraws the registration.
        let response = CommandResponse {
            registration: PendingRegistration {
                pending: Arc::clone(&self.pending),
                completion,
                id,
            },
            receiver,
            method: method.into(),
        };
        let data = serde_json::to_string(&CdpCommand {
            id,
            method,
            params,
            session_id: session.map(AsRef::as_ref),
        })?;
        Ok((data, response))
    }

    /// `next_id` starts at `COMMAND_ID_MIN` and only ever holds in-range ids.
    fn next_command_id(&self) -> u64 {
        take_wrapping_id(&self.next_id, COMMAND_ID_MIN, COMMAND_ID_MAX)
    }

    /// Queue one command for the writer task and wait until it is written.
    /// Dropping this future before the writer claims the command withdraws it.
    async fn write_command(&self, data: String, claim: Arc<AtomicU8>) -> Result<()> {
        self.queue_write(data, claim)?.wait().await
    }

    fn queue_write(&self, data: String, claim: Arc<AtomicU8>) -> Result<QueuedWrite> {
        if self.is_closed() {
            return Err(Error::transport("CDP transport is closed"));
        }
        let (ack, acked) = oneshot::channel();
        self.commands
            .send(WriteItem {
                message: Message::Text(data.into()),
                claim: Some(claim),
                ack: Some(ack),
            })
            .map_err(|_| Error::transport("CDP transport is closed"))?;
        Ok(QueuedWrite(acked))
    }

    pub(crate) async fn send_to_session_for_completion<C: Serialize>(
        &self,
        session_id: &Arc<str>,
        method: &str,
        params: &C,
        dispatch: &CommandDispatch,
    ) -> Result<(Result<()>, CommandResponse)> {
        let claim = dispatch.claim()?;
        let withdraw = WithdrawOnDrop(Arc::clone(&claim));
        self.check_filter(method)?;
        let (data, response) = self.prepare_command(Some(session_id), method, params, true)?;
        let id = response.registration.id;
        let written = tokio::time::timeout(self.cmd_timeout, self.write_command(data, claim))
            .await
            .unwrap_or_else(|_| {
                Err(Error::timeout(format!(
                    "CDP command {method} (id={id}) write exceeded its deadline"
                )))
            });
        // Withdraw before deciding, so the writer cannot send it afterwards.
        drop(withdraw);
        match written {
            Err(error) if !dispatch.may_have_been_sent() => Err(error),
            written => Ok((written, response)),
        }
    }

    /// Send a CDP command and wait for the response
    pub async fn send<C, R>(&self, method: &str, params: &C) -> Result<R>
    where
        C: Serialize,
        R: DeserializeOwned,
    {
        self.send_impl(None, method, params, None).await
    }

    /// Send a CDP command to a specific session
    pub(crate) async fn send_to_session_str<C, R>(
        &self,
        session_id: &str,
        method: &str,
        params: &C,
    ) -> Result<R>
    where
        C: Serialize,
        R: DeserializeOwned,
    {
        self.send_impl(Some(session_id), method, params, None).await
    }

    pub(super) fn install_idle_route(&self, session: &str, state: &Arc<IdleState>) {
        self.idle_routes
            .lock_unpoisoned()
            .insert(session.into(), Arc::downgrade(state));
    }

    pub(super) fn remove_idle_route(&self, session: &str) {
        self.idle_routes.lock_unpoisoned().remove(session);
    }

    /// Send a CDP command to a specific session.
    pub async fn send_to_session<C, R>(
        &self,
        session_id: &crate::SessionId,
        method: &str,
        params: &C,
    ) -> Result<R>
    where
        C: Serialize,
        R: DeserializeOwned,
    {
        self.send_to_session_str(session_id.as_str(), method, params)
            .await
    }

    /// Send one session command with cancellation-aware dispatch observation.
    ///
    /// The token is claimed on first poll, before validation. Reuse/concurrent
    /// use fails without dispatching another command. It is marked irrevocably
    /// immediately before sink insertion, after writer lock and sink readiness.
    /// Cancellation and errors never reset it; see [`CommandDispatch`].
    pub async fn send_to_session_with_dispatch<C, R>(
        &self,
        session_id: &crate::SessionId,
        method: &str,
        params: &C,
        dispatch: &CommandDispatch,
    ) -> Result<R>
    where
        C: Serialize,
        R: DeserializeOwned,
    {
        self.send_impl(Some(session_id.as_str()), method, params, Some(dispatch))
            .await
    }

    /// Configure manual request patterns while retaining proxy-auth interception.
    /// Passing `None` restores the transport's base policy instead of blindly disabling Fetch.
    /// Proxy authentication requires wildcard request-stage interception; consumers
    /// must then apply their own narrower URL filters.
    pub async fn set_request_interception(
        &self,
        session: &crate::SessionId,
        patterns: Option<Vec<Value>>,
    ) -> Result<()> {
        let session = session.as_str();
        let (method, params) = request_interception_command(self.answers_auth(session), patterns);
        self.send_to_session_str::<_, Value>(session, method, &params)
            .await?;
        Ok(())
    }

    /// Claim request pauses for one session; duplicate ownership is rejected.
    /// Full/closed queues fall back to automatic continuation and increment `dropped`.
    /// The consumer must resolve delivered pauses, including during shutdown.
    pub fn install_request_route(
        &self,
        session: &crate::SessionId,
        events: mpsc::Sender<RequestPause>,
        dropped: Arc<AtomicU64>,
    ) -> Result<()> {
        let mut routes = self.request_routes.lock_unpoisoned();
        // Check under the same lock used by shutdown to prevent late ownership.
        if self.is_closed() {
            return Err(Error::transport("CDP transport is closed"));
        }
        if routes.contains_key(session.as_str()) {
            return Err(Error::coded(
                crate::ErrorCode::Busy,
                "Request interception already owned for this session",
            ));
        }
        routes.insert(session.into(), RequestRoute { events, dropped });
        Ok(())
    }

    /// Remove ownership of future pauses. Already-delivered pauses still need resolution.
    pub fn remove_request_route(&self, session: &crate::SessionId) {
        self.request_routes
            .lock_unpoisoned()
            .remove(session.as_str());
    }

    /// Subscribe to CDP events. Each subscriber gets its own receiver; events
    /// published after subscribing are delivered to all live receivers as
    /// shared `Arc`s.
    ///
    /// A subscriber more than [`EVENT_CHANNEL_CAPACITY`] events behind receives
    /// `RecvError::Lagged(n)` once, then resumes with the oldest retained event.
    /// Treat a lag as possible loss of any event. A subscription made after
    /// closure is already closed.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        self.listened_to.store(true, Ordering::Relaxed);
        self.events()
    }

    /// Whether anyone but eoka has ever subscribed.
    pub(super) fn is_listened_to(&self) -> bool {
        self.listened_to.load(Ordering::Relaxed)
    }

    /// [`Self::subscribe`] for eoka itself.
    pub(crate) fn events(&self) -> broadcast::Receiver<Arc<CdpEvent>> {
        if !self.is_closed() {
            if let Some(sender) = self.event_tx.upgrade() {
                return sender.subscribe();
            }
        }
        let (_, receiver) = broadcast::channel(1);
        receiver
    }

    /// Answer `session`'s proxy auth challenges with `credentials` instead
    /// of the browser's: a session in a context with its own proxy, or one
    /// of its child frames. `None` answers none of them. Forgotten when the
    /// session detaches.
    pub(crate) fn set_session_proxy_auth(
        &self,
        session: &str,
        credentials: Option<(String, String)>,
    ) {
        self.session_auth
            .lock_unpoisoned()
            .insert(session.to_owned(), credentials);
    }

    /// Whether `session`'s proxy auth challenges are answered, so Fetch
    /// must stay on for it.
    fn answers_auth(&self, session: &str) -> bool {
        match self.session_auth.lock_unpoisoned().get(session) {
            Some(credentials) => credentials.is_some(),
            None => self.request_base_auth,
        }
    }

    /// Who needs `session`'s Network domain. Forgotten when it detaches.
    pub(super) fn network_use(&self, session: &str) -> Arc<super::network_use::NetworkUse> {
        let mut uses = self.network_uses.lock_unpoisoned();
        Arc::clone(uses.entry(session.to_owned()).or_default())
    }

    pub(crate) fn install_response_route(
        &self,
        session: &str,
        events: mpsc::Sender<Value>,
        dropped: Arc<AtomicU64>,
    ) {
        let mut routes = self.response_routes.lock_unpoisoned();
        if !self.is_closed() {
            routes.insert(session.to_owned(), ResponseRoute { events, dropped });
        }
    }

    pub(crate) fn remove_response_route(&self, session: &str) {
        self.response_routes.lock_unpoisoned().remove(session);
    }
}
#[cfg(test)]
mod tests;

/// Parse a command's raw reply into the caller's type.
pub(crate) fn parse_reply<R: DeserializeOwned>(reply: &RawValue) -> Result<R> {
    reader::parse_lenient(reply.get()).map_err(Into::into)
}
