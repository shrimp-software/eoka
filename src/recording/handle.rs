use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use base64::Engine;
use tokio::sync::oneshot;

use super::state::{Lifecycle, Phase};
use super::{error, RecordingChunk, RecordingSlot, RecordingState, CHUNK_BYTES};
use crate::cdp::types::IoReadResult;
use crate::cdp::Transport;
use crate::util::LockExt;
use crate::Error;

/// Owned target-bound recorder. Stop, read to EOF, then close to release Chrome's
/// temporary stream storage. Dropping schedules bounded best-effort cancellation.
/// No file policy, transcoding, fallback engine, or whole-video buffering is used.
///
/// # Examples
///
/// ```no_run
/// use std::io::Write;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// let mut options = eoka::NativeRecordingOptions::default();
/// options.fps = Some(30.0);
/// let recording = page.start_recording(options).await?;
/// page.locator("#play").click().await?;
/// recording.stop().await?;
/// let mut file = std::fs::File::create("capture.mp4")?;
/// loop {
///     let chunk = recording.read_chunk().await?;
///     file.write_all(&chunk.data)?;
///     if chunk.eof {
///         break;
///     }
/// }
/// recording.close().await?;
/// # Ok(()) }
/// ```
///
/// Needs the `recording` cargo feature (on by default).
pub struct NativeRecording {
    pub(super) state: Arc<RecordingState>,
    pub(super) slot: RecordingSlot,
    // Keep the connection available for explicit and drop cleanup, not Chrome ownership.
    pub(super) transport: Arc<Transport>,
}

struct ReadDeliveryGuard<'a> {
    recording: &'a NativeRecording,
    armed: bool,
}

impl Drop for ReadDeliveryGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.recording
                .state
                .loss
                .send_replace(Some(error::invalid_state(
                    "read waiter cancelled before receiving its stream chunk".into(),
                )));
            schedule_cleanup(
                &self.recording.state,
                &self.recording.slot,
                &self.recording.transport,
            );
        }
        self.recording
            .state
            .read_in_flight
            .store(false, Ordering::Release);
    }
}

fn schedule_cleanup(state: &Arc<RecordingState>, slot: &RecordingSlot, transport: &Arc<Transport>) {
    if state.finished.load(Ordering::Acquire) {
        return;
    }
    state.cleanup_requested.store(true, Ordering::Release);
    let state = Arc::clone(state);
    let slot = Arc::clone(slot);
    let transport = Arc::clone(transport);
    crate::util::spawn_detached(async move {
        let mut lifecycle = state.lifecycle.lock().await;
        if let Err(error) = state.cleanup_locked(&mut lifecycle, &slot).await {
            tracing::warn!("Dropped recording operation cleanup: {error}");
        }
        drop(transport);
    });
}

impl NativeRecording {
    /// Stop capture exactly once and make the native MP4 stream readable.
    /// Takes 100 ms more, so that the video ends with what the page shows now.
    /// A tab that crashed still gives its video; one that closed does not.
    /// Cancellation of this waiter does not cancel the owned native transition.
    pub async fn stop(&self) -> Result<(), Error> {
        let state = Arc::clone(&self.state);
        owned(async move {
            let mut lifecycle = state.lifecycle.lock().await;
            state.check_operable()?;
            state.show_last_change(lifecycle.phase).await;
            state.check_operable()?;
            state.stop_locked(&mut lifecycle).await?;
            state.check_loss()
        })
        .await
    }

    /// Read at most 64 KiB. Call only after stop; EOF remains explicit on repeat.
    /// Overlapping reads are rejected until the preceding chunk is delivered.
    /// Up to 16 chunks are requested at a time, so draining a remote Chrome does
    /// not cost a round trip per chunk.
    /// A cancelled read waiter cancels the recorder: consumed bytes cannot safely
    /// be recovered without buffering, so a later read cannot silently skip them.
    pub async fn read_chunk(&self) -> Result<RecordingChunk, Error> {
        self.state.check_operable()?;
        self.state
            .read_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                error::invalid_state("another read is awaiting delivery of its stream chunk".into())
            })?;
        let state = Arc::clone(&self.state);
        let slot = Arc::clone(&self.slot);
        let transport = Arc::clone(&self.transport);
        let mut delivery = ReadDeliveryGuard {
            recording: self,
            armed: true,
        };
        let (sent, received) = oneshot::channel();
        tokio::spawn(async move {
            let mut lifecycle = state.lifecycle.lock().await;
            let result = async {
                state.check_operable()?;
                match lifecycle.phase {
                    Phase::Eof => {
                        return Ok(RecordingChunk {
                            data: Vec::new(),
                            eof: true,
                        })
                    }
                    Phase::Streaming => {}
                    _ => {
                        return Err(error::invalid_state(
                            "stop must succeed before reading".into(),
                        ))
                    }
                }
                let Lifecycle { streams, reads, .. } = &mut *lifecycle;
                let stream = streams
                    .iter()
                    .rev()
                    .find_map(Option::as_deref)
                    .ok_or_else(|| error::invalid_state("native stream missing".into()))?;
                let response = reads.next(&transport, &state.session_id, stream).await?;
                state.check_loss()?;
                let chunk = decode_chunk(response)?;
                if chunk.eof {
                    lifecycle.phase = Phase::Eof;
                    // Reads sent past the end hold nothing.
                    lifecycle.reads.clear();
                }
                Ok(chunk)
            }
            .await;
            let failed = result.is_err()
                && !matches!(
                    lifecycle.phase,
                    Phase::Running | Phase::Starting | Phase::Closed
                );
            if sent.send(result).is_err() || failed {
                state.cleanup_requested.store(true, Ordering::Release);
                let _ = state.cleanup_locked(&mut lifecycle, &slot).await;
            }
            drop(transport);
        });
        let result = received.await.map_err(|_| {
            error::cleanup_uncertain("Owned read worker ended without a result".into())
        })?;
        delivery.armed = false;
        result
    }

    /// Stop if necessary, close native stream storage, and release the target.
    /// Cleanup is bounded; failed acknowledgements retain the target reservation.
    pub async fn close(&self) -> Result<(), Error> {
        cancel_state(
            Arc::clone(&self.state),
            Arc::clone(&self.slot),
            Some(Arc::clone(&self.transport)),
        )
        .await
    }

    /// Discard capture with the same truthful, bounded cleanup as close.
    pub async fn cancel(&self) -> Result<(), Error> {
        self.close().await
    }

    /// Wait for target/session loss or connection failure while capture is running.
    ///
    /// Always ends: with the loss error when the target, session or
    /// connection goes away (browser exit and page close included, observed
    /// within about 100ms), or with an `invalid_state` error once this
    /// recording has been closed or cancelled without a failure. Cancel-safe.
    pub async fn wait_for_failure(&self) -> Error {
        let mut loss = self.state.loss.subscribe();
        loop {
            if let Some(error) = loss.borrow_and_update().clone() {
                return error;
            }
            if self.state.finished.load(Ordering::Acquire) {
                return error::invalid_state("recording closed without a failure".into());
            }
            // The health monitor stops once the recording finishes, so poll
            // that flag too rather than wait on a sender that never fires.
            match tokio::time::timeout(Duration::from_millis(100), loss.changed()).await {
                Ok(Ok(())) | Err(_) => {}
                Ok(Err(_)) => return Error::transport("Recording health observer closed"),
            }
        }
    }
}

impl Drop for NativeRecording {
    fn drop(&mut self) {
        schedule_cleanup(&self.state, &self.slot, &self.transport);
    }
}

pub(super) async fn owned<T: Send + 'static>(
    operation: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> Result<T, Error> {
    tokio::spawn(operation).await.map_err(|_| {
        error::cleanup_uncertain("Owned recording transition ended without a result".into())
    })?
}

pub(crate) async fn cancel_slot(slot: &RecordingSlot) -> Result<(), Error> {
    let state = slot.lock_unpoisoned().clone();
    let Some(state) = state else { return Ok(()) };
    cancel_state(state, Arc::clone(slot), None).await
}

pub(crate) async fn cancel_owned_slot(
    slot: &RecordingSlot,
    transport: &Arc<Transport>,
    session_id: Option<&str>,
) -> Result<(), Error> {
    let state = slot.lock_unpoisoned().clone();
    let Some(state) = state else { return Ok(()) };
    if !Weak::ptr_eq(&state.transport, &Arc::downgrade(transport))
        || session_id.is_some_and(|session_id| state.session_id != session_id)
    {
        return Ok(());
    }
    cancel_state(state, Arc::clone(slot), None).await
}

/// Requests cleanup and waits a bounded time for it. `keepalive` holds the
/// connection open until the owned cleanup ends.
async fn cancel_state(
    state: Arc<RecordingState>,
    slot: RecordingSlot,
    keepalive: Option<Arc<Transport>>,
) -> Result<(), Error> {
    state.cleanup_requested.store(true, Ordering::Release);
    bounded_cleanup(async move {
        let mut lifecycle = state.lifecycle.lock().await;
        let result = state.cleanup_locked(&mut lifecycle, &slot).await;
        drop(keepalive);
        result
    })
    .await
}

/// Upper bound on waiting for an explicit cleanup acknowledgement.
const CLEANUP_ACK_TIMEOUT: Duration = Duration::from_secs(40);

async fn bounded_cleanup(
    operation: impl Future<Output = Result<(), Error>> + Send + 'static,
) -> Result<(), Error> {
    tokio::time::timeout(CLEANUP_ACK_TIMEOUT, owned(operation))
        .await
        .map_err(|_| {
            error::cleanup_uncertain(format!(
                "Cleanup acknowledgement exceeded {CLEANUP_ACK_TIMEOUT:?}; owned cleanup remains scheduled"
            ))
        })?
}

pub(super) fn decode_chunk(response: IoReadResult) -> Result<RecordingChunk, Error> {
    let data = if response.base64_encoded {
        // Reject an oversized protocol chunk before decoded allocation.
        if response.data.len() > CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(Error::decode("IO.read exceeded the requested 64 KiB bound"));
        }
        base64::engine::general_purpose::STANDARD
            .decode(response.data)
            .map_err(|error| Error::decode(format!("Recording IO.read base64: {error}")))?
    } else {
        response.data.into_bytes()
    };
    if data.len() > CHUNK_BYTES {
        return Err(Error::decode("IO.read exceeded the requested 64 KiB bound"));
    }
    Ok(RecordingChunk {
        data,
        eof: response.eof,
    })
}
