use std::pin::pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{select, Either};
use tokio::sync::watch;
use tokio::time::Instant;

use super::handle::owned;
use super::state::{Lifecycle, Phase};
use super::{error, NativeRecording, NativeRecordingOptions, RecordingSlot, RecordingState};
use crate::cdp::types::{RuntimeEvaluate, RuntimeEvaluateResult, ScreenRecordingResult};
use crate::cdp::Transport;
use crate::util::{deadline_after, LockExt};
use crate::{Error, Page};

fn classify_start(error: Error) -> Error {
    use crate::error::classify::{recording_start_failure, RecordingStartFailure};
    let message = || error.message().to_owned();
    match recording_start_failure(&error) {
        Some(RecordingStartFailure::Unsupported) => error::unsupported(message()),
        Some(RecordingStartFailure::AlreadyActive) => error::already_active(),
        Some(RecordingStartFailure::Precondition) => error::precondition(message()),
        None => error,
    }
}

/// How long a start waits for a loading top-level document to finish.
const LOAD_WAIT: Duration = Duration::from_secs(10);

/// Waits until the top-level document has loaded, so a recording started
/// right after a navigation (which returns once the DOM is ready) does not fail.
async fn wait_for_load(state: &RecordingState) -> Result<(), Error> {
    let deadline = deadline_after(Instant::now(), LOAD_WAIT);
    loop {
        let ready: RuntimeEvaluateResult = state
            .command(
                "Runtime.evaluate",
                &RuntimeEvaluate {
                    await_promise: false,
                    context_id: None,
                    expression:
                        "({ready:document.readyState==='complete',top:window===window.top})",
                    object_group: None,
                    return_by_value: true,
                },
            )
            .await?;
        let value = ready
            .result
            .value
            .filter(|_| ready.exception_details.is_none());
        match value {
            Some(value) if value["top"] == true && value["ready"] == true => {
                return state.check_operable();
            }
            Some(value) if value["top"] == true && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            _ => {
                return Err(error::precondition(
                    "document must be complete and top-level".into(),
                ))
            }
        }
    }
}

/// [`wait_for_load`], unless a dialog holds the page: Chrome records it all
/// the same, and says itself when the page has not loaded. A start that is to
/// be cleaned up, as at `Browser::close`, does not wait at all.
async fn wait_until_ready(state: &RecordingState, transport: &Transport) -> Result<(), Error> {
    let load = pin!(wait_for_load(state));
    let dialog = pin!(transport.dialog_opened(&state.session_id));
    let cleanup = pin!(state.cleanup_asked());
    match select(select(dialog, cleanup), load).await {
        Either::Left(_) => state.check_operable(),
        Either::Right((loaded, _)) => loaded,
    }
}

/// Cleans up a failed start; `error` stands unless cleanup fails too.
async fn abandon(
    state: &RecordingState,
    lifecycle: &mut Lifecycle,
    slot: &RecordingSlot,
    error: Error,
) -> Error {
    match state.cleanup_locked(lifecycle, slot).await {
        Ok(()) => error,
        Err(cleanup) => error::cleanup_uncertain(format!("start: {error}; {cleanup}")),
    }
}

impl Page {
    /// Start Chrome's native MP4 recorder on a ready, active top-level target.
    /// A document that is still loading gets up to 10 seconds to finish first.
    /// An open JavaScript dialog is no obstacle.
    /// Options are validated before dispatch. This never falls back to screencast
    /// frames or an external encoder. A cancelled start still owns its cleanup.
    pub async fn start_recording(
        &self,
        options: NativeRecordingOptions,
    ) -> Result<NativeRecording, Error> {
        let params = options.params()?;
        let slot = self.session.recording_slot();
        let (state, transport) = {
            let mut active = slot.lock_unpoisoned();
            if active.is_some() {
                return Err(error::already_active());
            }
            let transport = Arc::clone(self.session.transport());
            let (loss, _) = watch::channel(None);
            let state = Arc::new(RecordingState {
                transport: Arc::downgrade(&transport),
                session_id: self.session.session_id().as_str().into(),
                target_id: self.session.target_id().as_str().into(),
                lifecycle: tokio::sync::Mutex::new(Lifecycle::new()),
                loss,
                finished: AtomicBool::new(false),
                cleanup_requested: AtomicBool::new(false),
                read_in_flight: AtomicBool::new(false),
            });
            *active = Some(Arc::clone(&state));
            (state, transport)
        };
        RecordingState::monitor(&state, &transport);
        owned(async move {
            let mut lifecycle = state.lifecycle.lock().await;
            if lifecycle.phase != Phase::Starting {
                return Err(error::invalid_state(
                    "start was cancelled before native dispatch".into(),
                ));
            }
            let preflight = wait_until_ready(&state, &transport).await;
            if let Err(error) = preflight {
                state.finish_locked(&mut lifecycle, &slot);
                return Err(error);
            }
            lifecycle.start_dispatched = true;
            let started: Result<ScreenRecordingResult, _> =
                state.command("Page.startScreenRecording", &params).await;
            match started {
                Ok(result) => {
                    lifecycle.streams[0] = Some(result.stream);
                    lifecycle.phase = Phase::Running;
                    if let Err(error) = state.check_operable() {
                        return Err(abandon(&state, &mut lifecycle, &slot, error).await);
                    }
                    drop(lifecycle);
                    Ok(NativeRecording {
                        state,
                        slot,
                        transport,
                    })
                }
                Err(error) if error.cdp_context().is_some() => {
                    // Chromium resets media_recorder_ on every failed Start result.
                    state.finish_locked(&mut lifecycle, &slot);
                    Err(classify_start(error))
                }
                Err(error) => Err(abandon(&state, &mut lifecycle, &slot, error).await),
            }
        })
        .await
    }
}
