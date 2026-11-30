//! Error types for eoka

use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;

pub(crate) mod classify;
mod code;
pub use code::ErrorCode;

/// Result type for eoka operations
pub type Result<T> = std::result::Result<T, Error>;

/// Error type for eoka: a stable [`ErrorCode`], a message and a
/// [`Detail`] with structured context.
///
/// Branch on [`Error::code`]. [`Error::receipt`] and [`Error::cause`]
/// expose an action failure's evidence and underlying error, and
/// [`Error::cdp_context`] the method and code of a Chrome protocol error.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Error {
    code: ErrorCode,
    message: String,
    detail: Detail,
    form: Form,
    source: Option<Arc<dyn StdError + Send + Sync>>,
}

/// Structured context of an [`Error`], beyond its code and message.
///
/// `#[non_exhaustive]`: match with a `_ =>` arm.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Detail {
    /// No further context.
    None,
    /// A Chrome protocol error. `method`/`code` carry command context when
    /// the error came from a command response, and are `None` for
    /// context-free failures.
    Cdp {
        /// CDP command method that failed, if known.
        method: Option<String>,
        /// CDP error code, if known.
        code: Option<i64>,
    },
    /// A failed high-level action, including whether its effect is uncertain.
    Action {
        /// Dispatch and verification evidence retained on failure.
        receipt: Box<crate::ActionReceipt>,
        /// Underlying cause of the failure.
        cause: Box<Error>,
    },
    /// An element was not found, or exists in the DOM but is not rendered.
    Element {
        /// Selector or description of the element.
        selector: String,
    },
    /// A form control settled on a different value than requested, for
    /// example because of a mask, `maxlength` or trimming. Values are not
    /// included: they may be passwords. Only their lengths are.
    ValueMismatch {
        /// Description of the filled control.
        selector: String,
        /// Character count of the requested value.
        expected_chars: usize,
        /// Character count of the value read back from the DOM.
        actual_chars: usize,
    },
    /// A checked JavaScript result exceeded its UTF-8 JSON byte limit.
    TooLarge {
        /// Maximum encoded result size accepted by the caller.
        maximum_bytes: usize,
    },
    /// Every attempt of a retried operation failed.
    RetryExhausted {
        /// Number of attempts made before giving up.
        attempts: u32,
        /// The last error encountered.
        last: Box<Error>,
    },
    /// Binary patching failed.
    Patching {
        /// Patching operation that failed.
        operation: String,
    },
}

/// How `Display` renders an error without structured detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `"{code}: {message}"`, for errors raised through [`Error::coded`].
    Coded,
    /// The fixed wording of the dedicated constructors.
    Named,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = &self.message;
        match &self.detail {
            Detail::Action { cause, .. } => write!(f, "Action {}: {cause}", self.code),
            Detail::Cdp { method, code } => match (method, code) {
                (Some(m), Some(c)) => write!(f, "CDP error in {m}: {message} (code {c})"),
                (Some(m), None) => write!(f, "CDP error in {m}: {message}"),
                _ => write!(f, "CDP error: {message}"),
            },
            Detail::Element { selector } if self.code == ErrorCode::ElementNotVisible => write!(
                f,
                "Element not visible: '{selector}' exists in DOM but is not rendered (hidden, display:none, or off-screen)"
            ),
            Detail::Element { selector } => write!(f, "Element not found: {selector}"),
            Detail::ValueMismatch {
                selector,
                expected_chars,
                actual_chars,
            } => write!(
                f,
                "Value mismatch for {selector}: the control holds {actual_chars} characters after filling {expected_chars}"
            ),
            Detail::TooLarge { maximum_bytes } => write!(
                f,
                "Evaluation result exceeds its JSON byte limit of {maximum_bytes}"
            ),
            Detail::RetryExhausted { attempts, last } => {
                write!(f, "Retry exhausted after {attempts} attempts: {last}")
            }
            Detail::Patching { operation } => {
                write!(f, "Patching error in {operation}: {message}")
            }
            Detail::None if self.form == Form::Named => match self.code {
                ErrorCode::Transport => match &self.source {
                    Some(source) => write!(f, "Transport error: {message}: {source}"),
                    None => write!(f, "Transport error: {message}"),
                },
                ErrorCode::Serialization => write!(f, "Serialization error: {message}"),
                ErrorCode::Io => write!(f, "IO error: {message}"),
                ErrorCode::InvalidUrl => write!(f, "Invalid URL: {message}"),
                ErrorCode::ChromeNotFound => f.write_str("Chrome not found"),
                code => write!(f, "{code}: {message}"),
            },
            Detail::None => write!(f, "{}: {message}", self.code),
        }
    }
}

impl StdError for Error {
    /// The action or retry's inner error, else the io or serde error.
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match &self.detail {
            Detail::Action { cause, .. } => Some(cause.as_ref()),
            Detail::RetryExhausted { last, .. } => Some(last.as_ref()),
            _ => self
                .source
                .as_deref()
                .map(|source| source as &(dyn StdError + 'static)),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::named(ErrorCode::Io, error.to_string()).with_source(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::named(ErrorCode::Serialization, error.to_string()).with_source(error)
    }
}

impl Error {
    fn new(code: ErrorCode, message: impl Into<String>, detail: Detail, form: Form) -> Self {
        Self {
            code,
            message: message.into(),
            detail,
            form,
            source: None,
        }
    }

    fn named(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::new(code, message, Detail::None, Form::Named)
    }

    fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.source = Some(Arc::new(source));
        self
    }

    /// Decode a CDP JavaScript exception without exposing protocol implementation types.
    pub fn javascript_exception(details: &serde_json::Value) -> Self {
        match serde_json::from_value::<crate::cdp::types::ExceptionDetails>(details.clone()) {
            Ok(details) => Self::cdp_msg(details.message()),
            Err(_) => Self::cdp_msg("JavaScript exception details unavailable"),
        }
    }

    /// Create an [`ErrorCode::Transport`] error with context.
    pub fn transport(context: impl Into<String>) -> Self {
        Self::named(ErrorCode::Transport, context)
    }

    /// Create an [`ErrorCode::Transport`] error with an IO source.
    pub fn transport_io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::transport(context).with_source(source)
    }

    /// Create a CDP error with full command context.
    pub fn cdp(method: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self::cdp_parts(Some(method.into()), Some(code), message)
    }

    /// Create a CDP error without command context.
    pub fn cdp_msg(message: impl Into<String>) -> Self {
        Self::cdp_parts(None, None, message)
    }

    pub(crate) fn cdp_parts(
        method: Option<String>,
        code: Option<i64>,
        message: impl Into<String>,
    ) -> Self {
        Self::new(
            ErrorCode::CdpError,
            message,
            Detail::Cdp { method, code },
            Form::Named,
        )
    }

    /// Names the command of a CDP reply error, which Chrome sends without
    /// it. Other errors, and replies that already name one, are unchanged.
    pub(crate) fn with_cdp_method(mut self, command: &str) -> Self {
        if let Detail::Cdp {
            method: method @ None,
            code: Some(_),
        } = &mut self.detail
        {
            *method = Some(command.to_owned());
        }
        self
    }

    /// Create an error eoka raised itself, with a stable code. It displays
    /// as `"{code}: {message}"`.
    pub fn coded(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::new(code, message, Detail::None, Form::Coded)
    }

    /// Create an [`ErrorCode::Timeout`] error. This and [`Error::launch`] are
    /// shortcuts for the codes callers commonly raise; use [`Error::coded`]
    /// for any other code.
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::Timeout, message)
    }

    /// Create an [`ErrorCode::LaunchFailed`] error.
    pub fn launch(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::LaunchFailed, message)
    }

    pub(crate) fn navigation(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::NavigationFailed, message)
    }

    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::InvalidArgument, message)
    }

    pub(crate) fn decode(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::DecodeFailed, message)
    }

    pub(crate) fn input_state(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::InputState, message)
    }

    /// Create an [`ErrorCode::ElementNotFound`] error.
    pub fn element_not_found(selector: impl Into<String>) -> Self {
        let selector = selector.into();
        Self::new(
            ErrorCode::ElementNotFound,
            selector.clone(),
            Detail::Element { selector },
            Form::Named,
        )
    }

    /// Create an [`ErrorCode::ElementNotVisible`] error: the element exists
    /// in the DOM but is not rendered.
    pub fn element_not_visible(selector: impl Into<String>) -> Self {
        let selector = selector.into();
        Self::new(
            ErrorCode::ElementNotVisible,
            selector.clone(),
            Detail::Element { selector },
            Form::Named,
        )
    }

    /// Create an [`ErrorCode::InvalidUrl`] error. The message should omit the
    /// URL, which may hold secrets.
    pub fn invalid_url(message: impl Into<String>) -> Self {
        Self::named(ErrorCode::InvalidUrl, message)
    }

    /// Create an [`ErrorCode::ValueMismatch`] error from character counts,
    /// never the values.
    pub fn value_mismatch(
        selector: impl Into<String>,
        expected_chars: usize,
        actual_chars: usize,
    ) -> Self {
        let selector = selector.into();
        Self::new(
            ErrorCode::ValueMismatch,
            format!("the control holds {actual_chars} characters after filling {expected_chars}"),
            Detail::ValueMismatch {
                selector,
                expected_chars,
                actual_chars,
            },
            Form::Named,
        )
    }

    /// Create an [`ErrorCode::ResultTooLarge`] error for a JavaScript result
    /// over its UTF-8 JSON byte limit.
    pub fn too_large(maximum_bytes: usize) -> Self {
        Self::new(
            ErrorCode::ResultTooLarge,
            format!("result exceeds its JSON byte limit of {maximum_bytes}"),
            Detail::TooLarge { maximum_bytes },
            Form::Named,
        )
    }

    /// Create an [`ErrorCode::RetryExhausted`] error around the last failure.
    pub fn retry_exhausted(attempts: u32, last: Error) -> Self {
        Self::new(
            ErrorCode::RetryExhausted,
            last.to_string(),
            Detail::RetryExhausted {
                attempts,
                last: Box::new(last),
            },
            Form::Named,
        )
    }

    /// Create a failed-action error with its receipt and underlying cause.
    pub fn action(code: ErrorCode, receipt: crate::ActionReceipt, cause: Error) -> Self {
        Self::new(
            code,
            cause.to_string(),
            Detail::Action {
                receipt: Box::new(receipt),
                cause: Box::new(cause),
            },
            Form::Named,
        )
    }

    /// Create an [`ErrorCode::ChromeNotFound`] error.
    pub fn chrome_not_found() -> Self {
        Self::named(ErrorCode::ChromeNotFound, "Chrome not found")
    }

    /// Create an [`ErrorCode::Patching`] error.
    pub fn patching(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::Patching,
            message,
            Detail::Patching {
                operation: operation.into(),
            },
            Form::Named,
        )
    }

    /// The stable code of this error.
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// The message as raised: a coded error's text, Chrome's CDP message, a
    /// transport error's context or an element's selector. `Display` adds
    /// the code or a fixed prefix.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Structured context beyond the code and message.
    pub fn detail(&self) -> &Detail {
        &self.detail
    }

    /// The receipt of a failed action.
    pub fn receipt(&self) -> Option<&crate::ActionReceipt> {
        match &self.detail {
            Detail::Action { receipt, .. } => Some(receipt),
            _ => None,
        }
    }

    /// The error inside a failed action, or the last error of an exhausted
    /// retry.
    pub fn cause(&self) -> Option<&Error> {
        match &self.detail {
            Detail::Action { cause, .. } => Some(cause),
            Detail::RetryExhausted { last, .. } => Some(last),
            _ => None,
        }
    }

    /// The method and CDP code of a Chrome protocol error, each when known.
    pub fn cdp_context(&self) -> Option<(Option<&str>, Option<i64>)> {
        match &self.detail {
            Detail::Cdp { method, code } => Some((method.as_deref(), *code)),
            _ => None,
        }
    }

    /// Whether this is an action failure (carries a receipt).
    pub(crate) fn is_action(&self) -> bool {
        matches!(self.detail, Detail::Action { .. })
    }

    /// Whether retrying the same call unchanged can succeed.
    ///
    /// Follows [`ErrorCode::is_transient`]: usage errors (invalid URLs,
    /// arguments or options, serialization, oversized results, a missing
    /// Chrome, invalid held-input state) are permanent. An action error is
    /// transient only when no input was sent and its code is transient, so a
    /// retry never repeats input that may have landed.
    pub fn is_retryable(&self) -> bool {
        match &self.detail {
            Detail::Action { receipt, .. } => {
                receipt.dispatch == crate::DispatchState::NotSent && self.code.is_transient()
            }
            _ => self.code.is_transient(),
        }
    }
}

#[cfg(test)]
mod tests;
