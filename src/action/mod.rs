//! Deadline-bounded actions with explicit, observable completion conditions.
pub(crate) mod call;
mod code_boxes;
mod destination;
pub(crate) mod dispatch;
mod effects;
mod locator;
mod perform;
mod popup;
mod reformat;
mod runner;
mod typed_focus;
mod types;
mod url_match;

pub use call::ActionCall;
pub(crate) use locator::{
    call_in_top_world, call_on, is_visible, open_top_world, owned_frame_id, stale,
};
pub use locator::{ControlState, Locator};
pub(crate) use perform::{wheel_place, WheelPlace};
pub(crate) use types::validate_headers;
pub use types::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

#[derive(Default)]
pub(crate) struct ActionState {
    pub gate: Arc<Mutex<()>>,
    pub cleanup_failed: AtomicBool,
}

impl ActionState {
    /// Take the per-target input gate. What an earlier cleanup could not
    /// release is tried again; refused while that fails too, or once the
    /// caller has pressed something since.
    pub(crate) async fn admit(&self, page: &crate::Page) -> crate::Result<OwnedMutexGuard<()>> {
        let gate = self.gate.clone().lock_owned().await;
        if self.cleanup_failed.load(Ordering::Acquire) {
            let release = page.release_leftover_inputs();
            // The refusal below tells of a failure.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), release).await;
        }
        if self.cleanup_failed.load(Ordering::Acquire) {
            return Err(crate::Error::input_state(
                "Previous action input cleanup failed; release_all_inputs is required",
            ));
        }
        Ok(gate)
    }
}
