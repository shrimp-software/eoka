//! Error types for eoka

use std::error::Error as StdError;
use std::fmt;
use std::sync::Arc;

pub(crate) mod classify;
mod code;
pub use code::ErrorCode;

/// Chrome's protocol error code for a command sent to a session (page,
/// frame or worker) that no longer exists.
pub(crate) const SESSION_NOT_FOUND: i64 = -32001;

/// Result type for eoka operations
pub type Result<T> = std::result::Result<T, Error>;

/// Error type for eoka: a [`Detail`] that decides its stable
/// [`ErrorCode`], and a message.
///
/// Branch on [`Error::code`], or match [`Error::detail`] for structured
/// context; the code is derived from the detail, so the two always agree.
/// [`Error::receipt`] and [`Error::cause`] expose an action failure's
/// evidence and underlying error, and [`Error::cdp_context`] the method and
/// code of a Chrome protocol error.
///
/// Only eoka raises these errors: there are no public constructors besides
/// the `From` conversions for io and JSON errors. Crates built on eoka wrap
/// it in their own error type.
///
/// # Examples
///
/// ```no_run
/// use eoka::{Detail, ErrorCode, Expectation};
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// match page.locator("#pay").click().expect(Expectation::visible("#paid")).await {
///     Ok(receipt) => println!("paid in {:?}", receipt.elapsed),
///     Err(error) if error.code() == ErrorCode::TargetUnavailable => {
///         println!("no pay button: {}", error.message());
///     }
///     Err(error) if error.is_retryable() => println!("safe to retry: {error}"),
///     Err(error) => {
///         if let Detail::Action { receipt, .. } = error.detail() {
///             println!("dispatch: {:?}", receipt.dispatch);
///         }
///         return Err(error);
///     }
/// }
/// # Ok(()) }
/// ```
///
/// `{:?}`, which `fn main() -> eoka::Result<()>` prints, is the `Display`
/// text and the code; `{:#?}` shows the whole structure, receipt included.
#[derive(Clone)]
pub struct Error {
    message: String,
    detail: Detail,
    source: Option<Arc<dyn StdError + Send + Sync>>,
    /// A raw input command (mouse, key, text) was sent and may have landed.
    input_sent: bool,
    /// For an `ambiguous_target`, whether one of the matches may be leaving.
    motion: Motion,
}

/// Whether one of several matches is on its way out of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Motion {
    #[default]
    None,
    /// A CSS transition is set up but does not run: Vue starts one a frame or
    /// two after it put the replacement in.
    Possible,
    /// An animation that will end is running.
    Running,
}

/// Structured context of an [`Error`]. Each variant owns its codes:
/// [`Error::code`] is [`Detail::code`].
///
/// `#[non_exhaustive]`: match with a `_ =>` arm.
///
/// # Examples
///
/// ```
/// # fn describe(error: &eoka::Error) -> String {
/// use eoka::Detail;
/// match error.detail() {
///     Detail::ElementNotFound { selector } => format!("missing {selector}"),
///     Detail::Cdp { method: Some(method), .. } => format!("Chrome refused {method}"),
///     Detail::JavaScript { line, column } => format!("page threw at {line}:{column}"),
///     _ => error.to_string(),
/// }
/// # }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Detail {
    /// No context beyond the code, which is never one that another variant
    /// owns.
    Code(ErrorCode),
    /// A `cdp_error`: a Chrome protocol error or an eoka-internal invariant.
    /// `method`/`code` carry command context when the error came from a
    /// command response, and are `None` otherwise. Chrome's `-32001`
    /// ("Session with given id not found") is `target_closed` instead.
    Cdp {
        /// CDP command method that failed, if known.
        method: Option<String>,
        /// CDP error code, if known.
        code: Option<i64>,
    },
    /// A `javascript_error`: page JavaScript threw. [`Error::message`] is
    /// the exception's description with its position, never the evaluated
    /// source.
    JavaScript {
        /// One-based line of the throw, within the evaluated function.
        line: u32,
        /// One-based column of the throw.
        column: u32,
    },
    /// A failed high-level action, including whether its effect is uncertain.
    Action {
        /// The action code: the cause's, mapped onto the action codes.
        code: ErrorCode,
        /// Dispatch and verification evidence retained on failure.
        receipt: Box<crate::ActionReceipt>,
        /// Underlying cause of the failure.
        cause: Box<Error>,
    },
    /// `element_not_found`: no element matched. [`Error::message`] is the
    /// full text; the selector lives here.
    ElementNotFound {
        /// Selector or description of the element.
        selector: String,
    },
    /// `element_not_visible`: the element exists in the DOM but is not
    /// rendered.
    ElementNotVisible {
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

impl Detail {
    /// The stable code of an error with this detail.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Code(code) | Self::Action { code, .. } => *code,
            Self::Cdp {
                code: Some(SESSION_NOT_FOUND),
                ..
            } => ErrorCode::TargetClosed,
            Self::Cdp { .. } => ErrorCode::CdpError,
            Self::JavaScript { .. } => ErrorCode::JavaScript,
            Self::ElementNotFound { .. } => ErrorCode::ElementNotFound,
            Self::ElementNotVisible { .. } => ErrorCode::ElementNotVisible,
            Self::ValueMismatch { .. } => ErrorCode::ValueMismatch,
            Self::TooLarge { .. } => ErrorCode::ResultTooLarge,
            Self::RetryExhausted { .. } => ErrorCode::RetryExhausted,
            Self::Patching { .. } => ErrorCode::Patching,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = &self.message;
        match &self.detail {
            Detail::Action { code, cause, .. }
                if cause.code() == *code && matches!(cause.detail, Detail::Code(_)) =>
            {
                write!(f, "Action {cause}")
            }
            Detail::Action { code, cause, .. } => write!(f, "Action {code}: {cause}"),
            Detail::Cdp { method, code } => match (method, code) {
                (Some(m), Some(c)) => write!(f, "CDP error in {m}: {message} (code {c})"),
                (Some(m), None) => write!(f, "CDP error in {m}: {message}"),
                _ => write!(f, "CDP error: {message}"),
            },
            Detail::JavaScript { .. }
            | Detail::ElementNotFound { .. }
            | Detail::ElementNotVisible { .. } => f.write_str(message),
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
            Detail::Code(code) => match code {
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
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            return f
                .debug_struct("Error")
                .field("message", &self.message)
                .field("detail", &self.detail)
                .field("source", &self.source)
                .field("input_sent", &self.input_sent)
                .finish();
        }
        let text = self.to_string();
        let code = self.code().as_str();
        if text.contains(code) {
            f.write_str(&text)
        } else {
            write!(f, "{text} [{code}]")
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
        Self::new(error.to_string(), Detail::Code(ErrorCode::Io)).with_source(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::new(error.to_string(), Detail::Code(ErrorCode::Serialization)).with_source(error)
    }
}

impl Error {
    fn new(message: impl Into<String>, detail: Detail) -> Self {
        Self {
            message: message.into(),
            detail,
            source: None,
            input_sent: false,
            motion: Motion::None,
        }
    }

    /// Several elements match a strict locator.
    pub(crate) fn ambiguous_target(message: impl Into<String>, motion: Motion) -> Self {
        Self {
            motion,
            ..Self::coded(ErrorCode::AmbiguousTarget, message)
        }
    }

    /// How the matches of an `ambiguous_target` were moving.
    pub(crate) fn motion(&self) -> Motion {
        self.motion
    }

    /// Marks an error from sending a raw input command: the input may have
    /// reached the page, so [`Error::is_retryable`] refuses it.
    pub(crate) fn input_may_have_landed(mut self) -> Self {
        self.input_sent = true;
        self
    }

    fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> Self {
        self.source = Some(Arc::new(source));
        self
    }

    /// A page JavaScript exception, from CDP `exceptionDetails`.
    pub(crate) fn javascript(details: &crate::cdp::types::ExceptionDetails) -> Self {
        let position = |n: i32| u32::try_from(n.saturating_add(1)).unwrap_or(0);
        Self::new(
            details.message(),
            Detail::JavaScript {
                line: position(details.line_number),
                column: position(details.column_number),
            },
        )
    }

    /// A page JavaScript exception from raw CDP `exceptionDetails`.
    pub(crate) fn javascript_exception(details: &serde_json::Value) -> Self {
        match serde_json::from_value::<crate::cdp::types::ExceptionDetails>(details.clone()) {
            Ok(details) => Self::javascript(&details),
            Err(_) => Self::new(
                "JavaScript exception details unavailable",
                Detail::JavaScript { line: 0, column: 0 },
            ),
        }
    }

    /// An [`ErrorCode::Transport`] error with context.
    pub(crate) fn transport(context: impl Into<String>) -> Self {
        Self::coded(ErrorCode::Transport, context)
    }

    /// A [`crate::DispatchObserver`] refused a command.
    pub(crate) fn observer(source: Box<dyn StdError + Send + Sync>) -> Self {
        let mut error = Self::transport("dispatch observer refused");
        error.source = Some(Arc::from(source));
        error
    }

    /// An [`ErrorCode::Transport`] error with a source.
    pub(crate) fn transport_io(
        context: impl Into<String>,
        source: impl StdError + Send + Sync + 'static,
    ) -> Self {
        Self::transport(context).with_source(source)
    }

    /// A CDP error with full command context.
    pub(crate) fn cdp(method: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self::cdp_parts(Some(method.into()), Some(code), message)
    }

    /// A `cdp_error` without command context: an eoka-internal invariant.
    pub(crate) fn cdp_msg(message: impl Into<String>) -> Self {
        Self::cdp_parts(None, None, message)
    }

    pub(crate) fn cdp_parts(
        method: Option<String>,
        code: Option<i64>,
        message: impl Into<String>,
    ) -> Self {
        Self::new(message, Detail::Cdp { method, code })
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

    /// An error eoka raised itself, with a code no [`Detail`] variant owns.
    /// It displays as `"{code}: {message}"`, except that `transport`,
    /// `serialization`, `io`, `invalid_url` and `chrome_not_found` keep
    /// their fixed wording.
    pub(crate) fn coded(code: ErrorCode, message: impl Into<String>) -> Self {
        debug_assert!(
            !code.has_detail(),
            "{code} is owned by a Detail variant; use its constructor"
        );
        Self::new(message, Detail::Code(code))
    }

    /// An [`ErrorCode::Timeout`] error.
    pub(crate) fn timeout(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::Timeout, message)
    }

    /// An [`ErrorCode::LaunchFailed`] error.
    pub(crate) fn launch(message: impl Into<String>) -> Self {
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

    /// An [`ErrorCode::ElementNotFound`] error.
    pub(crate) fn element_not_found(selector: impl Into<String>) -> Self {
        let selector = selector.into();
        Self::new(
            format!("Element not found: {selector}"),
            Detail::ElementNotFound { selector },
        )
    }

    /// An [`ErrorCode::ElementNotVisible`] error: the element exists in the
    /// DOM but is not rendered.
    pub(crate) fn element_not_visible(selector: impl Into<String>) -> Self {
        let selector = selector.into();
        Self::new(
            format!(
                "Element not visible: '{selector}' exists in DOM but is not rendered (hidden, display:none, or off-screen)"
            ),
            Detail::ElementNotVisible { selector },
        )
    }

    /// An [`ErrorCode::InvalidUrl`] error. The message should omit the URL,
    /// which may hold secrets.
    pub(crate) fn invalid_url(message: impl Into<String>) -> Self {
        Self::coded(ErrorCode::InvalidUrl, message)
    }

    /// An [`ErrorCode::ValueMismatch`] error from character counts, never the
    /// values.
    pub(crate) fn value_mismatch(
        selector: impl Into<String>,
        expected_chars: usize,
        actual_chars: usize,
    ) -> Self {
        let selector = selector.into();
        Self::new(
            format!("the control holds {actual_chars} characters after filling {expected_chars}"),
            Detail::ValueMismatch {
                selector,
                expected_chars,
                actual_chars,
            },
        )
    }

    /// An [`ErrorCode::ResultTooLarge`] error for a JavaScript result over
    /// its UTF-8 JSON byte limit.
    pub(crate) fn too_large(maximum_bytes: usize) -> Self {
        Self::new(
            format!("result exceeds its JSON byte limit of {maximum_bytes}"),
            Detail::TooLarge { maximum_bytes },
        )
    }

    /// An [`ErrorCode::RetryExhausted`] error around the last failure.
    pub(crate) fn retry_exhausted(attempts: u32, last: Error) -> Self {
        Self::new(
            String::new(),
            Detail::RetryExhausted {
                attempts,
                last: Box::new(last),
            },
        )
    }

    /// A failed-action error with its receipt and underlying cause.
    pub(crate) fn action(code: ErrorCode, receipt: crate::ActionReceipt, cause: Error) -> Self {
        Self::new(
            String::new(),
            Detail::Action {
                code,
                receipt: Box::new(receipt),
                cause: Box::new(cause),
            },
        )
    }

    /// An [`ErrorCode::ChromeNotFound`] error.
    pub(crate) fn chrome_not_found() -> Self {
        Self::coded(ErrorCode::ChromeNotFound, "Chrome not found")
    }

    /// An [`ErrorCode::Patching`] error.
    #[cfg_attr(
        not(any(feature = "patcher", feature = "test-util", test)),
        expect(dead_code, reason = "only the patcher raises it")
    )]
    pub(crate) fn patching(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(
            message,
            Detail::Patching {
                operation: operation.into(),
            },
        )
    }

    /// Whether Chrome raised this error: a protocol error or a page
    /// JavaScript exception. Lifecycle classification gates on it.
    pub(crate) fn raised_by_chrome(&self) -> bool {
        matches!(self.detail, Detail::Cdp { .. } | Detail::JavaScript { .. })
    }

    /// The stable code of this error.
    pub fn code(&self) -> ErrorCode {
        self.detail.code()
    }

    /// The message as raised: a coded error's text, Chrome's CDP message or
    /// a transport error's context, which `Display` prefixes with the code or
    /// a fixed wording. An element error's message is its full text (the
    /// selector is in [`Detail::ElementNotFound`] or
    /// [`Detail::ElementNotVisible`]); `value_mismatch` and
    /// `result_too_large` carry a fixed phrase. An action or exhausted retry
    /// returns its cause's message.
    pub fn message(&self) -> &str {
        match &self.detail {
            Detail::Action { cause, .. } => cause.message(),
            Detail::RetryExhausted { last, .. } => last.message(),
            _ => &self.message,
        }
    }

    /// Structured context, which decides the code.
    pub fn detail(&self) -> &Detail {
        &self.detail
    }

    /// The receipt of a failed action.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use eoka::Expectation;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let result = page
    ///     .locator("#pay")
    ///     .click()
    ///     .expect(Expectation::visible("#receipt"))
    ///     .await;
    /// if let Err(error) = &result {
    ///     if let Some(receipt) = error.receipt() {
    ///         // Whether the click was sent decides whether a retry is safe.
    ///         println!("{}: dispatch {:?}", error.code(), receipt.dispatch);
    ///     }
    /// }
    /// # Ok(()) }
    /// ```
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

    /// The method and CDP code of a `cdp_error`, each when known. `None`
    /// for every other code, `javascript_error` included.
    pub fn cdp_context(&self) -> Option<(Option<&str>, Option<i64>)> {
        match &self.detail {
            Detail::Cdp { method, code } => Some((method.as_deref(), *code)),
            _ => None,
        }
    }

    /// Whether retrying the same call unchanged can succeed.
    ///
    /// Follows [`ErrorCode::is_transient`]: usage errors (invalid URLs,
    /// arguments or options, serialization, oversized results, a missing
    /// Chrome, invalid held-input state) are permanent. Input is never
    /// repeated once it may have landed: an action error is transient only
    /// when its receipt says no input was sent, and an error from a raw
    /// input command ([`Mouse`](crate::Mouse), [`Keyboard`](crate::Keyboard),
    /// [`Human`](crate::stealth::Human)) is never retryable. Other calls,
    /// such as [`Page::eval`](crate::Page::eval), are retryable on transient
    /// codes, so retry only script that is safe to run twice.
    pub fn is_retryable(&self) -> bool {
        match &self.detail {
            Detail::Action { code, receipt, .. } => {
                receipt.dispatch == crate::DispatchState::NotSent && code.is_transient()
            }
            detail => !self.input_sent && detail.code().is_transient(),
        }
    }
}

#[cfg(test)]
mod tests;
