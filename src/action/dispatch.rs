use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Instant;

use super::{DispatchObserver, DispatchState};
use crate::util::LockExt;
use crate::{
    cdp::{transport::CommandDispatch, Session},
    Error, Result,
};
use serde_json::Value;

pub(crate) struct Dispatch {
    observer: Option<Arc<dyn DispatchObserver>>,
    tokens: Mutex<Vec<(Arc<CommandDispatch>, Arc<AtomicBool>)>>,
    preparation: AtomicBool,
    /// Whether the observer has accepted this action's preparation intent.
    preparation_announced: AtomicBool,
    context: Mutex<&'static str>,
    /// Why preparation is waiting on the target (covered by what, out of
    /// view, moving), kept across the frame wait between checks.
    blocker: Mutex<Option<String>>,
    missing_option: Mutex<Option<String>>,
    /// Whether the target was not where the pointer went to press it.
    missed: AtomicBool,
    /// When the action's deadline passes.
    deadline: Instant,
}

impl Dispatch {
    pub(crate) fn new(observer: Option<Arc<dyn DispatchObserver>>, deadline: Instant) -> Self {
        Self {
            deadline,
            observer,
            tokens: Mutex::new(Vec::new()),
            preparation: AtomicBool::new(false),
            preparation_announced: AtomicBool::new(false),
            context: Mutex::new("queue admission"),
            blocker: Mutex::new(None),
            missing_option: Mutex::new(None),
            missed: AtomicBool::new(false),
        }
    }

    /// When the action's deadline passes.
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Whether an observer accepts each command before it is sent.
    pub(crate) fn observed(&self) -> bool {
        self.observer.is_some()
    }

    pub(crate) fn state(&self) -> DispatchState {
        let tokens = self.tokens.lock_unpoisoned();
        if !tokens.iter().any(|(token, _)| token.may_have_been_sent()) {
            DispatchState::NotSent
        } else if tokens
            .iter()
            .any(|(token, ack)| token.may_have_been_sent() && !ack.load(Ordering::Acquire))
        {
            DispatchState::MayHaveBeenSent
        } else {
            DispatchState::Acknowledged
        }
    }

    pub(crate) fn prepared(&self) -> bool {
        self.preparation.load(Ordering::Acquire)
    }

    pub(crate) fn note(&self, context: &'static str) {
        *self.context.lock_unpoisoned() = context;
    }

    pub(crate) fn context(&self) -> &'static str {
        *self.context.lock_unpoisoned()
    }

    pub(crate) fn note_blocker(&self, blocker: Option<String>) {
        *self.blocker.lock_unpoisoned() = blocker;
    }

    pub(crate) fn blocker(&self) -> Option<String> {
        self.blocker.lock_unpoisoned().clone()
    }

    /// What the last look at a drop-down found instead of the option, which
    /// outlives the preparation of the next look.
    pub(crate) fn note_missing_option(&self, found: String) {
        *self.missing_option.lock_unpoisoned() = Some(found);
    }

    pub(crate) fn missing_option(&self) -> Option<String> {
        self.missing_option.lock_unpoisoned().clone()
    }

    /// The target was not where the pointer went to press it. Returns whether
    /// that happened to this action before.
    pub(crate) fn missed_again(&self) -> bool {
        self.missed.swap(true, Ordering::Relaxed)
    }

    pub(crate) async fn send(
        &self,
        session: &Session,
        method: &str,
        params: Value,
        preparation: bool,
    ) -> Result<Value> {
        self.announce(preparation).await?;
        self.send_announced(session, method, params, preparation)
            .await
    }

    /// Ask the observer to allow the next command.
    ///
    /// Preparation intent is one fact per action: it is announced before the
    /// first preparation command only (a human move sends one per mouse tick).
    /// Every primary command is announced.
    pub(crate) async fn announce(&self, preparation: bool) -> Result<()> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        if preparation && self.preparation_announced.load(Ordering::Acquire) {
            return Ok(());
        }
        observer
            .before_dispatch(if preparation {
                crate::DispatchPhase::Preparation
            } else {
                crate::DispatchPhase::Input
            })
            .await
            .map_err(Error::observer)?;
        if preparation {
            self.preparation_announced.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Something else is about to send a preparation command.
    pub(crate) async fn prepare(&self) -> Result<()> {
        self.announce(true).await?;
        self.preparation.store(true, Ordering::Release);
        Ok(())
    }

    /// Send a command that [`Self::announce`] has asked for. It is queued the
    /// first time the future is polled.
    pub(crate) async fn send_announced(
        &self,
        session: &Session,
        method: &str,
        params: Value,
        preparation: bool,
    ) -> Result<Value> {
        let token = Arc::new(CommandDispatch::new());
        let acknowledged = Arc::new(AtomicBool::new(false));
        if preparation {
            self.preparation.store(true, Ordering::Release);
        } else {
            self.tokens
                .lock_unpoisoned()
                .push((token.clone(), acknowledged.clone()));
        }
        let result = session.send_tracked(method, &params, &token).await;
        if result.is_ok() {
            acknowledged.store(true, Ordering::Release);
        }
        result
    }
}
