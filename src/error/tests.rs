use super::*;
use std::error::Error as StdError;

fn io() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "boom")
}

fn receipt(dispatch: crate::DispatchState) -> crate::ActionReceipt {
    crate::ActionReceipt {
        destination_target_id: None,
        started_at_ms: 0,
        finished_at_ms: 0,
        download_guid: None,
        action: "click".into(),
        target_id: "t".into(),
        outcome: crate::ActionOutcome::NotDispatched,
        dispatch,
        preparation_may_have_executed: false,
        verification: None,
        elapsed_ms: 0,
        already_satisfied: false,
        cleanup_pending: false,
    }
}

/// One case per former `Error` variant (and shape): `to_string()` reaches
/// the eoka-tools wire, so each text is pinned byte for byte.
fn display_cases() -> Vec<(Error, &'static str, ErrorCode)> {
    let serde_err = serde_json::from_str::<u8>("x").unwrap_err();
    vec![
        (
            Error::coded(ErrorCode::HistoryUnavailable, "no entry"),
            "history_unavailable: no entry",
            ErrorCode::HistoryUnavailable,
        ),
        (
            Error::action(
                ErrorCode::TargetUnavailable,
                receipt(crate::DispatchState::NotSent),
                Error::element_not_found("#a"),
            ),
            "Action target_unavailable: Element not found: #a",
            ErrorCode::TargetUnavailable,
        ),
        (
            Error::transport("ctx"),
            "Transport error: ctx",
            ErrorCode::Transport,
        ),
        (
            Error::transport_io("ctx", io()),
            "Transport error: ctx: boom",
            ErrorCode::Transport,
        ),
        (
            Error::cdp("M.x", -1, "boom"),
            "CDP error in M.x: boom (code -1)",
            ErrorCode::CdpError,
        ),
        (
            Error::cdp_parts(Some("M.x".into()), None, "boom"),
            "CDP error in M.x: boom",
            ErrorCode::CdpError,
        ),
        (
            Error::cdp_parts(None, Some(-32001), "boom"),
            "CDP error: boom",
            ErrorCode::CdpError,
        ),
        (Error::cdp_msg("boom"), "CDP error: boom", ErrorCode::CdpError),
        (
            Error::element_not_found("#a"),
            "Element not found: #a",
            ErrorCode::ElementNotFound,
        ),
        (
            Error::element_not_visible("#a"),
            "Element not visible: '#a' exists in DOM but is not rendered (hidden, display:none, or off-screen)",
            ErrorCode::ElementNotVisible,
        ),
        (
            Error::invalid_url("bad"),
            "Invalid URL: bad",
            ErrorCode::InvalidUrl,
        ),
        (
            Error::value_mismatch("#p", 8, 6),
            "Value mismatch for #p: the control holds 6 characters after filling 8",
            ErrorCode::ValueMismatch,
        ),
        (
            Error::from(serde_err),
            "Serialization error: expected value at line 1 column 1",
            ErrorCode::Serialization,
        ),
        (
            Error::too_large(7),
            "Evaluation result exceeds its JSON byte limit of 7",
            ErrorCode::ResultTooLarge,
        ),
        (Error::from(io()), "IO error: boom", ErrorCode::Io),
        (
            Error::chrome_not_found(),
            "Chrome not found",
            ErrorCode::ChromeNotFound,
        ),
        (
            Error::patching("scan", "bad elf"),
            "Patching error in scan: bad elf",
            ErrorCode::Patching,
        ),
        (
            Error::retry_exhausted(3, Error::timeout("slow")),
            "Retry exhausted after 3 attempts: timeout: slow",
            ErrorCode::RetryExhausted,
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
        ),
    ]
}

#[test]
fn display_matches_every_former_variant_byte_for_byte() {
    for (error, expected, code) in display_cases() {
        assert_eq!(error.to_string(), expected);
        assert_eq!(error.clone().to_string(), expected, "clone of {expected}");
        assert_eq!(error.code(), code, "{expected}");
    }
}

/// `Error::coded` keeps `"{code}: {message}"` for every code, including
/// codes that dedicated constructors display in their own wording.
#[test]
fn coded_errors_always_display_code_and_message() {
    for code in [
        ErrorCode::InvalidUrl,
        ErrorCode::Transport,
        ErrorCode::Io,
        ErrorCode::ChromeNotFound,
        ErrorCode::ElementNotFound,
        ErrorCode::CdpError,
    ] {
        let error = Error::coded(code, "x");
        assert_eq!(error.to_string(), format!("{code}: x"));
        assert!(error.cdp_context().is_none());
    }
}

/// The pre-struct `is_retryable` table: `Coded` followed
/// `is_transient`; `InvalidUrl`, `Serialization`, `EvaluationTooLarge`,
/// `ChromeNotFound`, `ValueMismatch` and `RetryExhausted` were permanent;
/// everything else (transport, CDP, element, io, patching) was transient.
#[test]
fn is_retryable_keeps_the_former_table() {
    let expected = [
        ("history_unavailable: no entry", false),
        ("Action target_unavailable: Element not found: #a", true),
        ("Transport error: ctx", true),
        ("Transport error: ctx: boom", true),
        ("CDP error in M.x: boom (code -1)", true),
        ("CDP error in M.x: boom", true),
        ("CDP error: boom", true),
        ("CDP error: boom", true),
        ("Element not found: #a", true),
        ("Element not visible: '#a' exists in DOM but is not rendered (hidden, display:none, or off-screen)", true),
        ("Invalid URL: bad", false),
        ("Value mismatch for #p: the control holds 6 characters after filling 8", false),
        ("Serialization error: expected value at line 1 column 1", false),
        ("Evaluation result exceeds its JSON byte limit of 7", false),
        ("IO error: boom", true),
        ("Chrome not found", false),
        ("Patching error in scan: bad elf", true),
        ("Retry exhausted after 3 attempts: timeout: slow", false),
        ("Retry exhausted after 2 attempts: Action action_timeout: timeout: late", false),
    ];
    let cases = display_cases();
    assert_eq!(cases.len(), expected.len());
    for ((error, text, _), (expected_text, retryable)) in cases.iter().zip(expected) {
        assert_eq!(*text, expected_text);
        assert_eq!(error.is_retryable(), retryable, "{text}");
    }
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
    assert_eq!(action.receipt().unwrap().action, "click");
    let cause = action.cause().unwrap();
    assert_eq!(cause.code(), ErrorCode::ElementNotFound);
    assert!(matches!(cause.detail(), Detail::Element { selector } if selector == "#a"));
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

#[test]
fn test_error_codes_compare_with_their_string_form() {
    let error = Error::coded(ErrorCode::HistoryUnavailable, "no entry");
    assert_eq!(error.code(), ErrorCode::HistoryUnavailable);
    assert!(ErrorCode::HistoryUnavailable == "history_unavailable");
    assert_eq!(
        serde_json::to_value(ErrorCode::ValueMismatch).unwrap(),
        serde_json::json!("value_mismatch")
    );
}

#[test]
fn test_value_mismatch_hides_values() {
    let error = Error::value_mismatch("#password", 8, 6);
    let text = error.to_string();
    assert!(text.contains("#password") && text.contains('8') && text.contains('6'));
}
