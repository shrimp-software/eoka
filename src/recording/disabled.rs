//! Stand-ins for the recording hooks the connection calls when the
//! `recording` feature is off: no slot, nothing to cancel.

use std::sync::Arc;

use crate::cdp::Transport;
use crate::Error;

/// No recorder can be active without the feature.
pub(crate) type RecordingSlot = Arc<()>;

pub(crate) fn recording_for_target(_endpoint: Option<&str>, _target_id: &str) -> RecordingSlot {
    Arc::default()
}

#[expect(
    clippy::unused_async,
    reason = "matches the recording feature's signature"
)]
pub(crate) async fn cancel_slot(_slot: &RecordingSlot) -> Result<(), Error> {
    Ok(())
}

#[expect(
    clippy::unused_async,
    reason = "matches the recording feature's signature"
)]
pub(crate) async fn cancel_owned_slot(
    _slot: &RecordingSlot,
    _transport: &Arc<Transport>,
    _session_id: Option<&str>,
) -> Result<(), Error> {
    Ok(())
}
