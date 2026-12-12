use super::*;
use std::error::Error as StdError;

fn io() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "boom")
}

fn receipt(dispatch: crate::DispatchState) -> crate::ActionReceipt {
    {
        let mut receipt = crate::ActionReceipt::new(crate::ActionKind::Click, "t");
        receipt.dispatch = dispatch;
        receipt
    }
}

/// One case per former `Error` variant (and shape): `to_string()` reaches
/// the eoka-tools wire, so each text is pinned byte for byte. The last field
/// is the pre-struct `is_retryable`: `Coded` followed `is_transient`;
/// `InvalidUrl`, `Serialization`, `EvaluationTooLarge`, `ChromeNotFound`,
/// `ValueMismatch` and `RetryExhausted` were permanent; everything else
/// (transport, CDP, element, io, patching) was transient.
#[expect(clippy::too_many_lines, reason = "a table of every error")]
fn display_cases() -> Vec<(Error, &'static str, ErrorCode, bool)> {
    let serde_err = serde_json::from_str::<u8>("x").unwrap_err();
    vec![
        (
            Error::coded(ErrorCode::HistoryUnavailable, "no entry"),
            "history_unavailable: no entry",
            ErrorCode::HistoryUnavailable,
            false,
        ),
        (
            Error::action(
                ErrorCode::TargetUnavailable,
                receipt(crate::DispatchState::NotSent),
                Error::element_not_found("#a"),
            ),
            "Action target_unavailable: Element not found: #a",
            ErrorCode::TargetUnavailable,
            true,
        ),
        (
            Error::action(
                ErrorCode::InvalidArgument,
                receipt(crate::DispatchState::NotSent),
                Error::coded(ErrorCode::InvalidArgument, "bad locator"),
            ),
            "Action invalid_argument: bad locator",
            ErrorCode::InvalidArgument,
            false,
        ),
        (
            Error::transport("ctx"),
            "Transport error: ctx",
            ErrorCode::Transport,
            true,
        ),
        (
            Error::transport_io("ctx", io()),
            "Transport error: ctx: boom",
            ErrorCode::Transport,
            true,
        ),
        (
            Error::cdp("M.x", -1, "boom"),
            "CDP error in M.x: boom (code -1)",
            ErrorCode::CdpError,
            true,
        ),
        (
            Error::cdp_parts(Some("M.x".into()), None, "boom"),
            "CDP error in M.x: boom",
            ErrorCode::CdpError,
            true,
        ),
        (
            Error::cdp_parts(None, Some(-32001), "boom"),
            "CDP error: boom",
            ErrorCode::TargetClosed,
            false,
        ),
        (Error::cdp_msg("boom"), "CDP error: boom", ErrorCode::CdpError, true),
        (
            Error::element_not_found("#a"),
            "Element not found: #a",
            ErrorCode::ElementNotFound,
            true,
        ),
        (
            Error::element_not_visible("#a"),
            "Element not visible: '#a' exists in DOM but is not rendered (hidden, display:none, or off-screen)",
            ErrorCode::ElementNotVisible,
            true,
        ),
        (
            Error::invalid_url("bad"),
            "Invalid URL: bad",
            ErrorCode::InvalidUrl,
            false,
        ),
        (
            Error::value_mismatch("#p", 8, 6),
            "Value mismatch for #p: the control holds 6 characters after filling 8",
            ErrorCode::ValueMismatch,
            false,
        ),
        (
            Error::from(serde_err),
            "Serialization error: expected value at line 1 column 1",
            ErrorCode::Serialization,
            false,
        ),
        (
            Error::too_large(7),
            "Evaluation result exceeds its JSON byte limit of 7",
            ErrorCode::ResultTooLarge,
            false,
        ),
        (Error::from(io()), "IO error: boom", ErrorCode::Io, true),
        (
            Error::chrome_not_found(),
            "Chrome not found",
            ErrorCode::ChromeNotFound,
            false,
        ),
        (
            Error::patching("scan", "bad elf"),
            "Patching error in scan: bad elf",
            ErrorCode::Patching,
            true,
        ),
        (
            Error::retry_exhausted(3, Error::timeout("slow")),
            "Retry exhausted after 3 attempts: timeout: slow",
            ErrorCode::RetryExhausted,
            false,
        ),
        (
            Error::retry_exhausted(
                2,
                Error::action(
                    ErrorCode::ActionTimeout,
                    receipt(crate::DispatchState::NotSent),
                    Error::timeout("late"),
                ),
            ),
            "Retry exhausted after 2 attempts: Action action_timeout: timeout: late",
            ErrorCode::RetryExhausted,
            false,
        ),
    ]
}

#[test]
fn display_matches_every_former_variant_byte_for_byte() {
    for (error, expected, code, retryable) in display_cases() {
        assert_eq!(error.to_string(), expected);
        assert_eq!(error.clone().to_string(), expected, "clone of {expected}");
        assert_eq!(error.code(), code, "{expected}");
        assert_eq!(error.is_retryable(), retryable, "{expected}");
    }
}

#[test]
fn is_retryable_follows_transience_and_dispatch() {
    assert!(!Error::coded(ErrorCode::AmbiguousTarget, "x").is_retryable());
    assert!(Error::timeout("x").is_retryable());
    assert!(Error::launch("x").is_retryable());
    assert!(Error::decode("x").is_retryable());
    assert!(Error::coded(ErrorCode::NavigationFailed, "x").is_retryable());
    assert!(Error::coded(ErrorCode::ActionabilityChanged, "x").is_retryable());
    assert!(!Error::input_state("x").is_retryable());
    assert!(!Error::invalid_argument("x").is_retryable());
    let sent = Error::action(
        ErrorCode::TargetUnavailable,
        receipt(crate::DispatchState::MayHaveBeenSent),
        Error::element_not_found("#a"),
    );
    assert!(!sent.is_retryable());
    let permanent = Error::action(
        ErrorCode::AmbiguousTarget,
        receipt(crate::DispatchState::NotSent),
        Error::coded(ErrorCode::AmbiguousTarget, "x"),
    );
    assert!(!permanent.is_retryable());
}

#[test]
fn accessors_expose_receipt_cause_cdp_and_source() {
    let action = Error::action(
        ErrorCode::TargetUnavailable,
        receipt(crate::DispatchState::NotSent),
        Error::element_not_found("#a"),
    );
    assert_eq!(action.receipt().unwrap().action, crate::ActionKind::Click);
    let cause = action.cause().unwrap();
    assert_eq!(cause.code(), ErrorCode::ElementNotFound);
    assert!(matches!(cause.detail(), Detail::ElementNotFound { selector } if selector == "#a"));
    assert_eq!(cause.message(), "Element not found: #a");
    assert_eq!(action.message(), "Element not found: #a");
    assert_eq!(
        action.source().unwrap().to_string(),
        "Element not found: #a"
    );

    let retry = Error::retry_exhausted(3, Error::timeout("slow"));
    assert!(matches!(
        retry.detail(),
        Detail::RetryExhausted { attempts: 3, .. }
    ));
    assert_eq!(retry.cause().unwrap().code(), ErrorCode::Timeout);
    assert_eq!(retry.message(), "slow");
    assert!(retry.receipt().is_none());

    let cdp = Error::cdp("DOM.resolveNode", -32000, "gone");
    assert_eq!(
        cdp.cdp_context(),
        Some((Some("DOM.resolveNode"), Some(-32000)))
    );
    assert_eq!(cdp.message(), "gone");
    assert_eq!(Error::cdp_msg("x").cdp_context(), Some((None, None)));
    assert!(Error::timeout("x").cdp_context().is_none());

    // Reply errors gain the command's method only when they lack one.
    let reply = Error::cdp_parts(None, Some(-32602), "bad").with_cdp_method("Page.navigate");
    assert_eq!(
        reply.cdp_context(),
        Some((Some("Page.navigate"), Some(-32602)))
    );
    let bare = Error::cdp_msg("bad").with_cdp_method("Page.navigate");
    assert_eq!(bare.cdp_context(), Some((None, None)));

    let io_error = Error::transport_io("Failed to connect", io());
    assert_eq!(io_error.source().unwrap().to_string(), "boom");
    assert_eq!(io_error.clone().source().unwrap().to_string(), "boom");
    assert!(Error::transport("plain").source().is_none());
    assert!(Error::from(serde_json::from_str::<u8>("x").unwrap_err())
        .source()
        .is_some());
}

/// A page exception is `javascript_error` with its one-based position, not a
/// protocol error, but lifecycle classification still treats it as Chrome's.
#[test]
fn javascript_exceptions_have_their_own_code() {
    let error = Error::javascript_exception(&serde_json::json!({
        "text": "Uncaught",
        "lineNumber": 0,
        "columnNumber": 4,
        "exception": {"type": "object", "description": "TypeError: x is null"},
    }));
    assert_eq!(error.code(), ErrorCode::JavaScript);
    assert!(matches!(
        error.detail(),
        Detail::JavaScript { line: 1, column: 5 }
    ));
    assert_eq!(
        error.to_string(),
        "JavaScript error: TypeError: x is null at 1:5"
    );
    assert!(error.cdp_context().is_none());
    assert!(error.raised_by_chrome());
    assert!(error.is_retryable());
}

/// The code is read from the detail, so every constructor's pair agrees.
#[test]
fn code_follows_detail() {
    for (error, code) in [
        (Error::cdp_msg("x"), ErrorCode::CdpError),
        (Error::element_not_found("#a"), ErrorCode::ElementNotFound),
        (
            Error::element_not_visible("#a"),
            ErrorCode::ElementNotVisible,
        ),
        (Error::value_mismatch("#a", 1, 2), ErrorCode::ValueMismatch),
        (Error::too_large(1), ErrorCode::ResultTooLarge),
        (Error::patching("scan", "x"), ErrorCode::Patching),
        (
            Error::retry_exhausted(2, Error::timeout("x")),
            ErrorCode::RetryExhausted,
        ),
        (Error::timeout("x"), ErrorCode::Timeout),
    ] {
        assert_eq!(error.code(), code);
        assert_eq!(error.detail().code(), code);
        assert_eq!(
            code.has_detail(),
            !matches!(error.detail(), Detail::Code(_)),
            "{code}"
        );
    }
}

#[test]
fn observer_refusals_keep_their_source() {
    let error = Error::observer("intent storage unavailable".into());
    assert_eq!(error.code(), ErrorCode::Transport);
    assert_eq!(
        error.to_string(),
        "Transport error: dispatch observer refused: intent storage unavailable"
    );
    assert!(StdError::source(&error).is_some());
}

#[test]
fn raw_input_errors_are_never_retryable() {
    let sent = Error::transport("socket closed").input_may_have_landed();
    assert_eq!(sent.code(), ErrorCode::Transport);
    assert!(!sent.is_retryable());
    assert!(Error::transport("socket closed").is_retryable());
}

#[test]
fn debug_is_the_message_and_code_and_alternate_is_the_structure() {
    let action = Error::action(
        ErrorCode::ExpectationAlreadySatisfied,
        receipt(crate::DispatchState::NotSent),
        Error::coded(ErrorCode::ExpectationAlreadySatisfied, "already holds"),
    );
    assert_eq!(
        format!("{action:?}"),
        "Action expectation_already_satisfied: already holds"
    );
    let missing = Error::element_not_found("#a");
    assert_eq!(
        format!("{missing:?}"),
        "Element not found: #a [element_not_found]"
    );
    assert!(format!("{action:#?}").contains("receipt"));
}

#[test]
fn javascript_errors_keep_only_stack_frames_in_page_scripts() {
    let error = Error::javascript_exception(&serde_json::json!({
        "text": "Uncaught",
        "lineNumber": 0,
        "columnNumber": 0,
        "exception": {"type": "object", "description": "Error: page boom\n    at boom (https://site.test/app.js:1:31)\n    at eval (eval at <anonymous> (:2:34), <anonymous>:1:8)\n    at <anonymous>:48:2"},
    }));
    assert_eq!(
        error.to_string(),
        "JavaScript error: Error: page boom\n    at boom (https://site.test/app.js:1:31) at 1:1"
    );
}
