//! Pending command registry, dispatch tokens and response routing.

use futures_util::future::BoxFuture;

use super::*;
use std::time::Instant;

/// Dispatch states shared by [`CommandDispatch`] and queued writes.
const DISPATCH_UNUSED: u8 = 0;
pub(super) const DISPATCH_CLAIMED: u8 = 1;
pub(super) const DISPATCH_SENT: u8 = 2;
const DISPATCH_WITHDRAWN: u8 = 3;

/// Withdraw a queued command when its sender stops waiting before the
/// writer claims it. After the writer claims it, this does nothing.
pub(super) struct WithdrawOnDrop(pub(super) Arc<AtomicU8>);

impl Drop for WithdrawOnDrop {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            DISPATCH_CLAIMED,
            DISPATCH_WITHDRAWN,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Pending requests map — accessed from both the async reader task and
/// `send_impl`; the lock is held very briefly so a std Mutex is fine.
pub(super) type PendingMap = std::sync::Mutex<HashMap<u64, PendingRequest>>;

/// A pending request waiting for a response, with the session it was sent to
/// so a detached or crashed session can fail it at once.
pub(super) struct PendingRequest {
    pub(super) sender: oneshot::Sender<Result<Box<RawValue>>>,
    pub(super) session: Option<Arc<str>>,
    /// Answered by the browser process, so a renderer crash does not fail it.
    pub(super) survives_crash: bool,
    /// Left open by [`Transport::ask_frame`]: its session is silent until the
    /// answer arrives.
    pub(super) overdue: bool,
}

/// A question an iframe has not answered; it stays open until this is dropped.
pub(crate) struct OpenQuestion {
    pub(super) _reply: BoxFuture<'static, Result<Box<RawValue>>>,
}

/// Whether `session` owes the answer to an [`OpenQuestion`].
pub(super) fn is_silent(pending: &HashMap<u64, PendingRequest>, session: &str) -> bool {
    pending
        .values()
        .any(|request| request.overdue && request.session.as_deref() == Some(session))
}

pub(super) fn frame_silent(method: &str) -> Error {
    Error::coded(
        crate::ErrorCode::Unresponsive,
        format!(
            "CDP command {method} was not sent: the iframe has not answered an earlier one, so \
             a script may be blocking it; it can be used again once it answers"
        ),
    )
}

pub(super) type CompletionRoutes = std::sync::Mutex<HashMap<Arc<str>, u64>>;

/// One-shot observation token for a single tracked command send.
///
/// A token cannot be reused, including after failure or cancellation. Concurrent
/// attempts with the same token are rejected except for the first polled send.
/// It does not acknowledge delivery or retract an already dispatched command.
#[derive(Default)]
pub struct CommandDispatch {
    // Shared with the writer task, which marks the command sent.
    state: Arc<AtomicU8>,
}

impl CommandDispatch {
    /// Create an unused token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the command may have entered the WebSocket sink.
    ///
    /// True is irrevocable and does not mean delivery or success. False permits
    /// safe handoff only after the associated send future has terminated or been
    /// dropped; an active send can still progress and change this observation.
    pub fn may_have_been_sent(&self) -> bool {
        self.state.load(Ordering::Acquire) == DISPATCH_SENT
    }

    pub(super) fn claim(&self) -> Result<Arc<AtomicU8>> {
        self.state
            .compare_exchange(
                DISPATCH_UNUSED,
                DISPATCH_CLAIMED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| Arc::clone(&self.state))
            .map_err(|_| Error::transport("CommandDispatch token already used"))
    }
}

pub(super) struct PendingRegistration {
    pub(super) pending: Arc<PendingMap>,
    pub(super) completion: Option<(Arc<CompletionRoutes>, Arc<str>)>,
    pub(super) id: u64,
}

impl Drop for PendingRegistration {
    fn drop(&mut self) {
        self.pending.lock_unpoisoned().remove(&self.id);
        if let Some((routes, session)) = &self.completion {
            let mut routes = routes.lock_unpoisoned();
            if routes.get(session.as_ref()) == Some(&self.id) {
                routes.remove(session.as_ref());
            }
        }
    }
}

pub(crate) struct CommandResponse {
    pub(super) registration: PendingRegistration,
    pub(super) receiver: oneshot::Receiver<Result<Box<RawValue>>>,
    /// Replies carry only the command id; protocol errors get their method here.
    pub(super) method: Box<str>,
}

impl CommandResponse {
    pub(crate) async fn wait(self) -> Result<Box<RawValue>> {
        let result = self
            .receiver
            .await
            .map_err(|error| Error::transport(format!("Response channel closed: {error}")))?;
        drop(self.registration);
        result.map_err(|error| error.with_cdp_method(&self.method))
    }
}

/// Fail and remove every pending request, returning the number drained.
pub(super) fn fail_pending(pending: &PendingMap, context: &str) -> usize {
    let requests = std::mem::take(&mut *pending.lock_unpoisoned());
    let count = requests.len();
    for request in requests.into_values() {
        drop(request.sender.send(Err(Error::transport(context))));
    }
    count
}

/// Chrome's reply to a command for a session that no longer exists. Pending
/// commands of a detached session fail with the same error, so callers that
/// already classify it as "target closed" keep working.
const SESSION_GONE_MESSAGE: &str = "Session with given id not found.";

/// Remove the pending requests sent to `session` that `matches` selects.
fn take_session_requests(
    pending: &mut HashMap<u64, PendingRequest>,
    session: &str,
    matches: impl Fn(&PendingRequest) -> bool,
) -> Vec<PendingRequest> {
    let ids: Vec<u64> = pending
        .iter()
        .filter(|(_, request)| request.session.as_deref() == Some(session) && matches(request))
        .map(|(id, _)| *id)
        .collect();
    ids.iter().filter_map(|id| pending.remove(id)).collect()
}

/// Fail the pending requests sent to a detached session.
pub(super) fn fail_session_pending(pending: &PendingMap, session: &str) {
    let requests = take_session_requests(&mut pending.lock_unpoisoned(), session, |_| true);
    for request in requests {
        drop(request.sender.send(Err(Error::cdp_parts(
            None,
            Some(crate::error::SESSION_NOT_FOUND),
            SESSION_GONE_MESSAGE,
        ))));
    }
}

/// What the reader knows about each session's renderer. Locked only while
/// holding the pending map's lock (or alone), so a command is either failed by
/// a crash or refused after it.
#[derive(Default)]
pub(super) struct SessionHealth {
    /// Sessions whose renderer crashed and has not been replaced yet.
    crashed: std::collections::HashSet<Arc<str>>,
    /// Main-frame documents committed per session: a node id from an earlier
    /// count may name a different node, in a new renderer.
    documents: HashMap<Arc<str>, u64>,
    /// The JavaScript dialog open on each session, from
    /// `Page.javascriptDialogOpening` until `Page.javascriptDialogClosed`.
    dialogs: HashMap<Arc<str>, crate::JavaScriptDialog>,
    /// Bumped whenever a dialog opens or goes away.
    dialog_changes: tokio::sync::watch::Sender<u64>,
    /// Navigations that started and have neither committed nor stopped, by
    /// session and frame id, with their URL. Chrome holds a frame's
    /// renderer-side commands until its navigation commits or stops.
    navigations: HashMap<(Arc<str>, String), String>,
    /// Navigations a page asked for that have not started, by session and
    /// frame id, and when it asked.
    requested: HashMap<(Arc<str>, String), Instant>,
}

/// How long after a page asked for a navigation it may start. It takes a few
/// ms; Chrome's word that it started or was cancelled may be lost.
pub(super) const NAVIGATION_STARTS: Duration = Duration::from_millis(500);

pub(super) type Sessions = std::sync::Mutex<SessionHealth>;

impl SessionHealth {
    /// The renderer is gone, and any dialog it showed with it.
    fn crash(&mut self, session: &str) {
        self.crashed.insert(Arc::from(session));
        self.dialog_closed(session);
        self.navigations.retain(|(owner, _), _| &**owner != session);
        self.requested.retain(|(owner, _), _| &**owner != session);
    }

    pub(super) fn is_crashed(&self, session: &str) -> bool {
        self.crashed.contains(session)
    }

    pub(super) fn document(&self, session: &str) -> u64 {
        self.documents.get(session).copied().unwrap_or(0)
    }

    pub(super) fn new_document(&mut self, session: &str) {
        *self.documents.entry(Arc::from(session)).or_default() += 1;
    }

    /// The crashed page has a new renderer; its document is not loaded yet,
    /// but node ids from before the crash already mean nothing.
    pub(super) fn recovered(&mut self, session: &str) {
        self.crashed.remove(session);
        self.new_document(session);
    }

    pub(super) fn forget(&mut self, session: &str) {
        self.crashed.remove(session);
        self.documents.remove(session);
        self.dialog_closed(session);
        self.navigations.retain(|(owner, _), _| &**owner != session);
        self.requested.retain(|(owner, _), _| &**owner != session);
    }

    /// The page asked Chrome to navigate `frame` to another document.
    pub(super) fn navigation_requested(&mut self, session: &str, frame: &str) {
        self.requested
            .insert((Arc::from(session), frame.to_owned()), Instant::now());
    }

    /// What the page asked for started, was cancelled, or went with its document.
    pub(super) fn request_ended(&mut self, session: &str, frame: &str) {
        self.requested
            .remove(&(Arc::from(session), frame.to_owned()));
    }

    /// When the page asked to navigate `frame`, if that has neither started nor
    /// been cancelled.
    pub(super) fn requested_at(&self, session: &str, frame: &str) -> Option<Instant> {
        self.requested
            .iter()
            .find(|((owner, id), _)| &**owner == session && id == frame)
            .map(|(_, asked)| *asked)
    }

    pub(super) fn navigation_started(&mut self, session: &str, frame: &str, url: &str) {
        self.request_ended(session, frame);
        self.navigations
            .insert((Arc::from(session), frame.to_owned()), url.to_owned());
    }

    /// The frame's navigation committed, stopped or failed, or the frame went away.
    pub(super) fn navigation_ended(&mut self, session: &str, frame: &str) {
        self.navigations
            .remove(&(Arc::from(session), frame.to_owned()));
    }

    /// The URL of a navigation still pending in `session`: in `frame`, or in
    /// any of its frames when `frame` is `None`.
    pub(super) fn pending_navigation(&self, session: &str, frame: Option<&str>) -> Option<String> {
        self.navigations
            .iter()
            .find(|((owner, id), _)| &**owner == session && frame.is_none_or(|f| f == id))
            .map(|(_, url)| url.clone())
    }

    pub(super) fn dialog(&self, session: &str) -> Option<crate::JavaScriptDialog> {
        self.dialogs.get(session).cloned()
    }

    /// A receiver that sees every later dialog change, for a waiter that
    /// checks [`dialog`](Self::dialog) after taking it.
    pub(super) fn dialog_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.dialog_changes.subscribe()
    }

    pub(super) fn dialog_opened(&mut self, session: &str, dialog: crate::JavaScriptDialog) {
        self.dialogs.insert(Arc::from(session), dialog);
        self.dialog_changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub(super) fn dialog_closed(&mut self, session: &str) {
        if self.dialogs.remove(session).is_some() {
            // A "leave page?" dialog held the navigation up until now.
            for ((owner, _), asked) in &mut self.requested {
                if &**owner == session {
                    *asked = Instant::now();
                }
            }
            self.dialog_changes.send_modify(|n| *n = n.wrapping_add(1));
        }
    }
}

/// Commands that may still reach a crashed page; the rest would wait for a
/// renderer that is gone, and fail at once instead. Navigation loads a new one.
/// Chrome 156 answered the probed ones on a crashed tab: navigation and
/// history, `stopLoading`, `bringToFront`, `setDownloadBehavior`, screencast,
/// `Network.getCookies`, and the `Target`, `Browser`, `IO`, `Fetch`,
/// `Storage` and `Security` domains. The other entries are browser-side
/// operations (dialogs, screen recording, cookie writes) not probed yet.
/// Chrome is not consistent within a domain (`Network.enable` hangs), so
/// anything unlisted is refused, including commands that answer but cannot
/// take effect without a renderer (input, device metrics).
pub(super) fn survives_crash(method: &str) -> bool {
    let (domain, command) = method.split_once('.').unwrap_or((method, ""));
    match domain {
        "Target" | "Browser" | "IO" | "Fetch" | "Storage" | "Security" | "SystemInfo" => true,
        "Page" => matches!(
            command,
            "navigate"
                | "reload"
                | "getNavigationHistory"
                | "navigateToHistoryEntry"
                | "stopLoading"
                | "close"
                | "bringToFront"
                | "setDownloadBehavior"
                | "handleJavaScriptDialog"
                | "startScreencast"
                | "stopScreencast"
                | "screencastFrameAck"
                | "startScreenRecording"
                | "stopScreenRecording"
        ),
        "Network" => matches!(
            command,
            "getCookies" | "getAllCookies" | "setCookie" | "setCookies" | "deleteCookies"
        ),
        _ => false,
    }
}

pub(super) fn target_crashed() -> Error {
    Error::coded(
        crate::ErrorCode::TargetCrashed,
        "The page's renderer crashed; goto or reload it to recover",
    )
}

/// Mark `session` crashed and fail its pending commands that its renderer
/// would have answered: they never will be.
pub(super) fn crash_session(pending: &PendingMap, sessions: &Sessions, session: &str) {
    let requests = {
        let mut pending = pending.lock_unpoisoned();
        sessions.lock_unpoisoned().crash(session);
        take_session_requests(&mut pending, session, |request| !request.survives_crash)
    };
    for request in requests {
        drop(request.sender.send(Err(target_crashed())));
    }
}
