//! Whether Chrome holds each new page until this client resumes it.
//!
//! `Target.setAutoAttach` with `waitForDebuggerOnStart` is how a popup gets
//! its identity before its scripts run, but it covers the whole browser: a
//! client that stops running (Ctrl-Z, a debugger) would keep every other
//! client of that Chrome from opening a page. Only a page the user has just
//! acted on can open a popup, so a client that has sent its pages nothing for
//! [`IDLE`] lets go, and takes hold again on the same connection ahead of its
//! next page command.

use super::*;
use tokio::time::Instant;

/// How long after the last page command new pages stay held. Chrome lets a
/// page open popups for 5s after a click; past that it blocks them.
pub(super) const IDLE: Duration = Duration::from_secs(10);

/// Lets a target run.
pub(crate) const RESUME: &str = "Runtime.runIfWaitingForDebugger";

/// Lets go of a target.
pub(crate) const DETACH: &str = "Target.detachFromTarget";

/// Whether a session's command uses this client's pages. These two also answer
/// for other clients' targets, and neither can make a page open a popup.
pub(super) fn uses_pages(method: &str) -> bool {
    method != RESUME && method != DETACH
}

/// Browser-level auto-attach to new pages, held or not.
pub(crate) fn attach_new_pages(hold: bool) -> Value {
    json!({
        "autoAttach": true,
        "waitForDebuggerOnStart": hold,
        "flatten": true,
        "filter": [{"type": "page"}, {"exclude": true}],
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// Hold always, unless [`NewPages::release_when_idle`] is called.
    Hold,
    ReleaseWhenIdle,
    /// Hold always, whatever is called later.
    #[cfg(feature = "cdp-proxy")]
    Pinned,
}

struct State {
    policy: Policy,
    released: bool,
    /// Page commands waiting for their reply.
    in_flight: usize,
    /// When the last page command was sent or ended.
    used: Instant,
}

impl State {
    /// When new pages may be released, if nothing uses this client's pages
    /// until then.
    fn release_at(&self) -> Option<Instant> {
        (self.policy == Policy::ReleaseWhenIdle && !self.released && self.in_flight == 0)
            .then(|| self.used + IDLE)
    }
}

/// This client's hold on new pages.
pub(crate) struct NewPages {
    state: std::sync::Mutex<State>,
    /// Signalled when an idle wait has to look again.
    changed: tokio::sync::Notify,
}

impl Default for NewPages {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(State {
                policy: Policy::Hold,
                released: false,
                in_flight: 0,
                used: Instant::now(),
            }),
            changed: tokio::sync::Notify::new(),
        }
    }
}

impl NewPages {
    /// Release new pages whenever this client is idle.
    pub(crate) fn release_when_idle(&self) {
        let mut state = self.state.lock_unpoisoned();
        if state.policy == Policy::Hold {
            state.policy = Policy::ReleaseWhenIdle;
            self.changed.notify_one();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_released(&self) -> bool {
        self.state.lock_unpoisoned().released
    }

    /// Resolves when [`Transport::release_new_pages`] is due.
    pub(crate) async fn idle(&self) {
        loop {
            let (release_at, in_flight) = {
                let state = self.state.lock_unpoisoned();
                (state.release_at(), state.in_flight > 0)
            };
            match release_at {
                Some(at) if at <= Instant::now() => return,
                Some(at) => tokio::time::sleep_until(at).await,
                // Looking again later is cheaper than a wake-up per command.
                None if in_flight => tokio::time::sleep(IDLE).await,
                None => self.changed.notified().await,
            }
        }
    }
}

/// One page command in flight.
pub(super) struct PageUse(Arc<NewPages>);

impl Drop for PageUse {
    fn drop(&mut self) {
        let mut state = self.0.state.lock_unpoisoned();
        state.in_flight = state.in_flight.saturating_sub(1);
        state.used = Instant::now();
    }
}

impl Transport {
    pub(crate) fn new_pages(&self) -> &Arc<NewPages> {
        &self.new_pages
    }

    /// Hold new pages from now on, idle or not: a client eoka does not see
    /// drives its pages.
    #[cfg(feature = "cdp-proxy")]
    pub(crate) fn always_hold_new_pages(&self) {
        let mut state = self.new_pages.state.lock_unpoisoned();
        state.policy = Policy::Pinned;
        self.hold(&mut state);
    }

    /// Count a page command, about to be queued, and hold new pages first if
    /// they were released: Chrome runs one connection's commands in order.
    pub(super) fn use_pages(&self) -> PageUse {
        let mut state = self.new_pages.state.lock_unpoisoned();
        state.in_flight += 1;
        self.hold(&mut state);
        drop(state);
        PageUse(Arc::clone(&self.new_pages))
    }

    fn hold(&self, state: &mut State) {
        if state.released {
            state.released = false;
            self.queue_attach(true);
            self.new_pages.changed.notify_one();
        }
    }

    /// Release new pages if this client is still idle. Returns whether it was.
    pub(crate) fn release_new_pages(&self) -> bool {
        let mut state = self.new_pages.state.lock_unpoisoned();
        let due = state.release_at().is_some_and(|at| at <= Instant::now());
        if due {
            state.released = true;
            self.queue_attach(false);
        }
        due
    }

    /// Queue the command without waiting for its reply, which changes
    /// nothing. Called with the state locked, so that no page command gets
    /// ahead of it.
    fn queue_attach(&self, hold: bool) {
        let params = attach_new_pages(hold);
        if let Ok((data, _reply)) =
            self.prepare_command(None, "Target.setAutoAttach", &params, false)
        {
            // Fails only on a closed connection, which holds nothing.
            let _ = self.commands.send(WriteItem {
                message: Message::Text(data.into()),
                claim: None,
                ack: None,
            });
        }
    }
}
