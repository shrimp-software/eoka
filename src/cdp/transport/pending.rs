//! Pending command registry, dispatch tokens and response routing.

use super::*;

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
    pub(super) sender: oneshot::Sender<Result<Value>>,
    pub(super) session: Option<Arc<str>>,
    /// Answered by the browser process, so a renderer crash does not fail it.
    pub(super) survives_crash: bool,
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
    pub(super) receiver: oneshot::Receiver<Result<Value>>,
    /// Replies carry only the command id; protocol errors get their method here.
    pub(super) method: Box<str>,
}

impl CommandResponse {
    pub(crate) async fn wait(self) -> Result<Value> {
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
const SESSION_GONE_CODE: i64 = -32001;
const SESSION_GONE_MESSAGE: &str = "Session with given id not found.";

/// Fail the pending requests sent to a detached session, returning the number drained.
pub(super) fn fail_session_pending(pending: &PendingMap, session: &str) -> usize {
    let requests: Vec<PendingRequest> = {
        let mut pending = pending.lock_unpoisoned();
        let ids: Vec<u64> = pending
            .iter()
            .filter(|(_, request)| request.session.as_deref() == Some(session))
            .map(|(id, _)| *id)
            .collect();
        ids.iter().filter_map(|id| pending.remove(id)).collect()
    };
    let count = requests.len();
    for request in requests {
        drop(request.sender.send(Err(Error::cdp_parts(
            None,
            Some(SESSION_GONE_CODE),
            SESSION_GONE_MESSAGE,
        ))));
    }
    count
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
}

pub(super) type Sessions = std::sync::Mutex<SessionHealth>;

impl SessionHealth {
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
    let requests: Vec<PendingRequest> = {
        let mut pending = pending.lock_unpoisoned();
        sessions
            .lock_unpoisoned()
            .crashed
            .insert(Arc::from(session));
        let ids: Vec<u64> = pending
            .iter()
            .filter(|(_, request)| {
                request.session.as_deref() == Some(session) && !request.survives_crash
            })
            .map(|(id, _)| *id)
            .collect();
        ids.iter().filter_map(|id| pending.remove(id)).collect()
    };
    for request in requests {
        drop(request.sender.send(Err(target_crashed())));
    }
}
