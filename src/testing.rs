//! Fixtures for crates that test their handling of eoka's errors and
//! receipts. Behind the `test-util` feature and hidden from the docs: it is
//! not part of the supported API and may change in any release. Enable it
//! only for tests (`[dev-dependencies] eoka = { features = ["test-util"] }`).

use crate::{ActionKind, ActionReceipt, Error, ErrorCode};

/// An error with `code`. A code that a [`crate::Detail`] variant owns gets
/// that variant, with `message` as its selector, operation or text.
pub fn error(code: ErrorCode, message: impl Into<String>) -> Error {
    let message = message.into();
    match code {
        ErrorCode::CdpError => Error::cdp_msg(message),
        ErrorCode::TargetClosed => {
            Error::cdp_parts(None, Some(crate::error::SESSION_NOT_FOUND), message)
        }
        ErrorCode::JavaScript => javascript_error(message),
        ErrorCode::ElementNotFound => Error::element_not_found(message),
        ErrorCode::ElementNotVisible => Error::element_not_visible(message),
        ErrorCode::ValueMismatch => Error::value_mismatch(message, 0, 0),
        ErrorCode::ResultTooLarge => Error::too_large(0),
        ErrorCode::RetryExhausted => Error::retry_exhausted(1, Error::timeout(message)),
        ErrorCode::Patching => Error::patching(message, "fixture"),
        code => Error::coded(code, message),
    }
}

/// A `cdp_error` from a command reply.
pub fn cdp_error(method: impl Into<String>, code: i64, message: impl Into<String>) -> Error {
    Error::cdp(method, code, message)
}

/// A `javascript_error` with `message` as its text.
pub fn javascript_error(message: impl Into<String>) -> Error {
    Error::javascript_exception(&serde_json::json!({ "text": message.into() }))
}

/// A `transport` error with a source.
pub fn transport_error(
    context: impl Into<String>,
    source: impl std::error::Error + Send + Sync + 'static,
) -> Error {
    Error::transport_io(context, source)
}

/// A `value_mismatch` error.
pub fn value_mismatch(selector: impl Into<String>, expected: usize, actual: usize) -> Error {
    Error::value_mismatch(selector, expected, actual)
}

/// A `result_too_large` error.
pub fn too_large(maximum_bytes: usize) -> Error {
    Error::too_large(maximum_bytes)
}

/// A `retry_exhausted` error around `last`.
pub fn retry_exhausted(attempts: u32, last: Error) -> Error {
    Error::retry_exhausted(attempts, last)
}

/// A `patching` error in `operation`.
pub fn patching(operation: impl Into<String>, message: impl Into<String>) -> Error {
    Error::patching(operation, message)
}

/// A failed action with `code`, its receipt and cause.
pub fn action_error(code: ErrorCode, receipt: ActionReceipt, cause: Error) -> Error {
    Error::action(code, receipt, cause)
}

/// A receipt that has dispatched nothing yet.
pub fn receipt(action: ActionKind, target_id: impl Into<crate::TargetId>) -> ActionReceipt {
    ActionReceipt::new(action, target_id)
}
