//! Target-bound native Chrome MP4 recording with bounded, in-order IO.

mod error;
mod handle;
mod options;
mod read_ahead;
mod registry;
mod start;
mod state;

pub use handle::NativeRecording;
pub(crate) use handle::{cancel_owned_slot, cancel_slot};
pub use options::{NativeRecordingOptions, RecordingChunk};
pub(crate) use registry::{recording_for_target, RecordingSlot};
pub(crate) use state::RecordingState;

use std::time::Duration;

const CHUNK_BYTES: usize = 64 * 1024;
const COMMAND_LIMIT: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests;
