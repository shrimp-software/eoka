use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::watch;

use super::read_ahead::ReadAhead;
use super::{error, RecordingSlot, COMMAND_LIMIT};
use crate::cdp::transport::CdpEvent;
use crate::cdp::types::{Empty, IoClose, ScreenRecordingResult};
use crate::cdp::Transport;
use crate::util::LockExt;
use crate::Error;

/// How long a change on the page takes to reach Chrome's recorder.
const LAST_CHANGE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Starting,
    Running,
    Streaming,
    Eof,
    Broken,
    Closed,
}

pub(super) struct Lifecycle {
    pub(super) phase: Phase,
    // Start handle, then a distinct stop handle; clear only after IO.close succeeds.
    pub(super) streams: [Option<String>; 2],
    pub(super) start_dispatched: bool,
    pub(super) stop_attempted: bool,
    pub(super) stopped: bool,
    pub(super) failure: Option<Error>,
    pub(super) reads: ReadAhead,
}

impl Lifecycle {
    pub(super) fn new() -> Self {
        Self {
            phase: Phase::Starting,
            streams: [None, None],
            start_dispatched: false,
            stop_attempted: false,
            stopped: false,
            failure: None,
            reads: ReadAhead::new(),
        }
    }

    pub(super) fn begin_stop(&mut self) -> Result<bool, Error> {
        match self.phase {
            Phase::Streaming | Phase::Eof => Ok(false),
            Phase::Closed => Err(error::invalid_state("recording is closed".into())),
            _ if self.stop_attempted => Err(self.failure.clone().unwrap_or_else(|| {
                error::cleanup_uncertain("stop completion was not acknowledged".into())
            })),
            _ => {
                self.stop_attempted = true;
                Ok(true)
            }
        }
    }
}

pub(crate) struct RecordingState {
    pub(super) transport: Weak<Transport>,
    pub(super) session_id: String,
    pub(super) target_id: String,
    pub(super) lifecycle: tokio::sync::Mutex<Lifecycle>,
    pub(super) loss: watch::Sender<Option<Error>>,
    pub(super) finished: AtomicBool,
    pub(super) cleanup_requested: AtomicBool,
    pub(super) read_in_flight: AtomicBool,
}

impl RecordingState {
    pub(super) async fn command<C, R>(&self, method: &str, params: &C) -> Result<R, Error>
    where
        C: serde::Serialize,
        R: serde::de::DeserializeOwned,
    {
        let transport = self
            .transport
            .upgrade()
            .ok_or_else(|| Error::transport("Recording connection dropped"))?;
        tokio::time::timeout(
            COMMAND_LIMIT,
            transport.send_to_session_str(&self.session_id, method, params),
        )
        .await
        .map_err(|_| Error::timeout(format!("{method} did not complete within 10 seconds")))?
    }

    pub(super) fn check_loss(&self) -> Result<(), Error> {
        if let Some(error) = self.loss.borrow().as_ref() {
            return Err(error.clone());
        }
        if self
            .transport
            .upgrade()
            .is_none_or(|transport| transport.is_closed())
        {
            return Err(Error::transport("Recording connection disconnected"));
        }
        Ok(())
    }

    /// Resolves once this recording is to be cleaned up.
    pub(super) async fn cleanup_asked(&self) {
        while !self.cleanup_requested.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(super) fn check_operable(&self) -> Result<(), Error> {
        self.check_loss()?;
        if self.cleanup_requested.load(Ordering::Acquire) {
            return Err(error::invalid_state(
                "recording cleanup has been requested".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn monitor(state: &Arc<Self>, transport: &Arc<Transport>) {
        let mut events = transport.events();
        let weak = Arc::downgrade(state);
        tokio::spawn(async move {
            let mut crashed = false;
            loop {
                let event = tokio::time::timeout(Duration::from_millis(100), events.recv()).await;
                let Some(state) = weak.upgrade() else { break };
                if state.finished.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(Ok(event)) = &event {
                    if event.session_id.as_ref().map(crate::SessionId::as_str)
                        == Some(state.session_id.as_str())
                    {
                        match event.method.as_str() {
                            "Inspector.targetCrashed" => crashed = true,
                            "Inspector.targetReloadedAfterCrash" => crashed = false,
                            _ => {}
                        }
                    }
                }
                let error = if let Err(error) = state.check_loss() {
                    Some(error)
                } else {
                    match event.as_ref().map(|event| event.as_deref()) {
                        Ok(Ok(CdpEvent {
                            method,
                            params,
                            session_id,
                        })) if (method == "Target.targetDestroyed"
                            && params["targetId"] == state.target_id)
                            || (method == "Target.detachedFromTarget"
                                && params["sessionId"] == state.session_id)
                            // Chrome's browser process records, so a crashed tab
                            // still has its video. Chrome detaches its inspector
                            // later, but the session lives on.
                            || (method == "Inspector.detached"
                                && session_id.as_ref().map(crate::SessionId::as_str)
                                    == Some(state.session_id.as_str())
                                && !crashed) =>
                        {
                            Some(error::precondition(format!(
                                "recording target lost: {method}"
                            )))
                        }
                        Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                            Some(error::cleanup_uncertain(
                                "Recording target event observation lagged".into(),
                            ))
                        }
                        _ => None,
                    }
                };
                if let Some(error) = error {
                    state.loss.send_replace(Some(error));
                    break;
                }
            }
        });
    }

    pub(super) fn finish_locked(&self, lifecycle: &mut Lifecycle, slot: &RecordingSlot) {
        lifecycle.phase = Phase::Closed;
        self.finished.store(true, Ordering::Release);
        let mut active = slot.lock_unpoisoned();
        if active
            .as_ref()
            .is_some_and(|state| std::ptr::eq(state.as_ref(), self))
        {
            *active = None;
        }
    }

    /// Lets what the page showed last reach the video: Chrome drops the
    /// pictures that are still on their way to its recorder at a stop.
    pub(super) async fn show_last_change(&self, phase: Phase) {
        if phase == Phase::Running {
            let cleanup = std::pin::pin!(self.cleanup_asked());
            let _ = tokio::time::timeout(LAST_CHANGE, cleanup).await;
        }
    }

    pub(super) async fn stop_locked(&self, lifecycle: &mut Lifecycle) -> Result<(), Error> {
        if !lifecycle.begin_stop()? {
            return Ok(());
        }
        let result: Result<ScreenRecordingResult, _> =
            self.command("Page.stopScreenRecording", &Empty {}).await;
        match result {
            Ok(result) => {
                if lifecycle.streams[0].as_ref() != Some(&result.stream) {
                    lifecycle.streams[1] = Some(result.stream);
                }
                lifecycle.stopped = true;
                lifecycle.phase = Phase::Streaming;
                Ok(())
            }
            Err(error) => {
                lifecycle.phase = Phase::Broken;
                let error =
                    error::cleanup_uncertain(format!("stop was dispatched exactly once: {error}"));
                lifecycle.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    pub(super) async fn cleanup_locked(
        &self,
        lifecycle: &mut Lifecycle,
        slot: &RecordingSlot,
    ) -> Result<(), Error> {
        if lifecycle.phase == Phase::Closed {
            return Ok(());
        }
        lifecycle.reads.clear();
        let mut failure = None;
        if !lifecycle.start_dispatched {
            lifecycle.stopped = true;
        } else if !lifecycle.stopped {
            if let Err(error) = self.stop_locked(lifecycle).await {
                failure = Some(error);
            }
        }
        // Both start and stop declare a stream. Close every distinct handle even
        // when stop failed, without ever reissuing a potentially dispatched stop.
        for stream in &mut lifecycle.streams {
            let Some(handle) = stream.as_deref() else {
                continue;
            };
            let closed: Result<serde_json::Value, _> =
                self.command("IO.close", &IoClose { handle }).await;
            if let Err(error) = closed {
                failure = Some(error::cleanup_uncertain(match failure {
                    Some(previous) => format!("{previous}; IO.close: {error}"),
                    None => format!("IO.close: {error}"),
                }));
            } else {
                *stream = None;
            }
        }
        if let Some(error) = failure {
            lifecycle.phase = Phase::Broken;
            lifecycle.failure = Some(error.clone());
            return Err(error);
        }
        self.finish_locked(lifecycle, slot);
        Ok(())
    }
}
