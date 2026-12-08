//! Native recording failures, as [`Error`]s with their codes.

use crate::{Error, ErrorCode};

/// This Chrome build does not support native recording.
pub(crate) fn unsupported(message: String) -> Error {
    Error::coded(ErrorCode::Unsupported, message)
}

/// The target is not a ready, active top-level page, or was lost.
pub(crate) fn precondition(message: String) -> Error {
    Error::coded(ErrorCode::PreconditionFailed, message)
}

/// This target already has an owned recorder or uncertain cleanup.
pub(crate) fn already_active() -> Error {
    Error::coded(
        ErrorCode::Busy,
        "a native recording is already active on this target",
    )
}

/// Options cannot be represented by native CDP recording parameters.
pub(crate) fn invalid_options(message: String) -> Error {
    Error::coded(ErrorCode::InvalidArgument, message)
}

/// The requested operation is invalid for the handle's current state.
pub(crate) fn invalid_state(message: String) -> Error {
    Error::coded(ErrorCode::InvalidState, message)
}

/// Cleanup was not acknowledged; the target reservation remains held.
pub(crate) fn cleanup_uncertain(message: String) -> Error {
    Error::coded(ErrorCode::CleanupUncertain, message)
}
