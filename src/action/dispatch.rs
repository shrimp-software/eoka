use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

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
    /// The element taking the pointer while the target is covered.
    covered_by: Mutex<Option<String>>,
}

impl Dispatch {
    pub(crate) fn new(observer: Option<Arc<dyn DispatchObserver>>) -> Self {
        Self {
            observer,
            tokens: Mutex::new(Vec::new()),
            preparation: AtomicBool::new(false),
            preparation_announced: AtomicBool::new(false),
            context: Mutex::new("queue admission"),
            covered_by: Mutex::new(None),
        }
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

    pub(crate) fn note_cover(&self, element: Option<&str>) {
        *self.covered_by.lock_unpoisoned() = element.map(str::to_owned);
    }

    pub(crate) fn covered_by(&self) -> Option<String> {
        self.covered_by.lock_unpoisoned().clone()
    }

    pub(crate) async fn send(
        &self,
        session: &Session,
        method: &str,
        params: Value,
        preparation: bool,
    ) -> Result<Value> {
        // Preparation intent is one fact per action: announce it before the
        // first preparation command only (a human move sends one per mouse
        // tick). Every primary command is announced.
        if let Some(observer) = &self.observer {
            if !preparation || !self.preparation_announced.load(Ordering::Acquire) {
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
            }
        }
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
