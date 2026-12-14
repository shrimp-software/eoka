use std::{collections::HashMap, time::Duration};

use super::*;

#[test]
fn missing_target_ms_is_serialized_only_when_changed() {
    let defaults = serde_json::to_value(ActionOptions::default()).unwrap();
    assert!(defaults.get("missing_target_ms").is_none());
    let options: ActionOptions = serde_json::from_value(defaults).unwrap();
    assert_eq!(options.missing_target_ms, 5_000);
    let raised = ActionOptions::default().with_missing_target(Duration::from_secs(20));
    assert_eq!(
        serde_json::to_value(raised).unwrap()["missing_target_ms"],
        20_000
    );
}

#[test]
fn role_and_label_queries_default_to_any_name_and_substring_matching() {
    let role: LocatorQuery = serde_json::from_str(r#"{"kind":"role","role":"button"}"#).unwrap();
    assert_eq!(
        role,
        LocatorQuery::Role {
            role: "button".into(),
            name: None,
            matching: TextMatch::Contains
        }
    );
    let label: LocatorQuery = serde_json::from_str(r#"{"kind":"label","text":"Email"}"#).unwrap();
    assert_eq!(label, LocatorSpec::label("Email").query);
    assert_eq!(
        LocatorSpec::role_named("link", "Docs").query,
        LocatorQuery::Role {
            role: "link".into(),
            name: Some("Docs".into()),
            matching: TextMatch::Contains
        }
    );
    let spec = LocatorSpec::role("textbox");
    assert_eq!((spec.frame_id, spec.index), (None, None));
}

#[test]
fn action_timeouts_round_sub_millisecond_up_and_saturate() {
    assert_eq!(duration_to_ms(Duration::ZERO), 0);
    assert_eq!(duration_to_ms(Duration::from_nanos(1)), 1);
    assert_eq!(duration_to_ms(Duration::from_millis(1)), 1);
    assert_eq!(duration_to_ms(Duration::from_micros(1_500)), 2);
    assert_eq!(duration_to_ms(Duration::from_secs(86_400)), 86_400_000);
    assert_eq!(
        duration_to_ms(Duration::from_secs(86_400) + Duration::from_nanos(1)),
        86_400_001
    );
    assert_eq!(duration_to_ms(Duration::MAX), u64::MAX);
    let defaults = ActionDefaults {
        timeout: Duration::from_nanos(1),
        ..ActionDefaults::default()
    };
    assert_eq!(defaults.options().timeout_ms, 1);
    assert_eq!(ActionDefaults::default().timeout, Duration::from_secs(30));
}

/// One action of every variant, with its expected kind, whether it has a
/// target, requires an expectation and navigates.
fn every_action() -> Vec<(Action, &'static str, bool, bool, bool)> {
    let t = || LocatorSpec::css("a");
    let mut headers = HashMap::new();
    headers.insert("x-test".to_owned(), "1".to_owned());
    vec![
        (Action::click(t()), "click", true, true, false),
        (Action::double_click(t()), "double_click", true, true, false),
        (Action::hover(t()), "hover", true, false, false),
        (Action::fill(t(), "x"), "fill", true, false, false),
        (Action::type_text(t(), "x"), "type", true, true, false),
        (Action::insert_text("x"), "type", false, true, false),
        (Action::select(t(), ["v"]), "select", true, false, false),
        (
            Action::Upload {
                target: t(),
                files: vec![],
            },
            "upload",
            true,
            false,
            false,
        ),
        (Action::press_key("Enter"), "press_key", false, true, false),
        (Action::Submit { target: t() }, "submit", true, true, false),
        (Action::Focus { target: t() }, "focus", true, false, false),
        (
            Action::ScrollIntoView { target: t() },
            "scroll_into_view",
            true,
            false,
            false,
        ),
        (
            Action::Drag {
                target: t(),
                dx: 1.0,
                dy: 1.0,
            },
            "drag",
            true,
            true,
            false,
        ),
        (Action::navigate("u"), "navigate", false, false, true),
        (
            Action::Navigate {
                url: "u".into(),
                referrer: Some("r".into()),
                headers,
            },
            "navigate",
            false,
            false,
            true,
        ),
        (Action::reload(), "reload", false, false, true),
        (Action::back(), "back", false, false, true),
        (Action::forward(), "forward", false, false, true),
        (Action::History { delta: -2 }, "history", false, false, true),
    ]
}

#[test]
fn actions_round_trip_through_json() {
    for (action, kind, ..) in every_action() {
        let json = serde_json::to_value(&action).unwrap();
        let back: Action = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), json, "{kind}");
    }
}

#[test]
fn defaults_are_left_out_of_serialized_actions() {
    assert_eq!(
        serde_json::to_value(Action::click("#a")).unwrap(),
        serde_json::json!({"kind":"click","target":{"query":{"kind":"css","selector":"#a"},"frame_id":null,"index":null}})
    );
    let mut human = Action::double_click("#a");
    human.humanize().unwrap();
    let json = serde_json::to_value(&human).unwrap();
    assert_eq!(json["pace"], "human");
    assert_eq!(json["count"], "double");
}

/// Scripts saved by eoka 0.26 and earlier still load, as today's actions.
#[test]
fn old_action_kinds_and_fields_still_deserialize() {
    let parse = |json: serde_json::Value| -> serde_json::Value {
        let action: Action = serde_json::from_value(json).unwrap();
        serde_json::to_value(action).unwrap()
    };
    let target = serde_json::json!("css:#a");
    for (old, delta) in [("back", -1), ("forward", 1), ("reload", 0)] {
        assert_eq!(
            parse(serde_json::json!({"kind": old})),
            serde_json::json!({"kind":"history","delta":delta})
        );
    }
    let option = parse(serde_json::json!({"kind":"select_option","target":target,"value":"v"}));
    assert_eq!(option["kind"], "select");
    assert_eq!(option["values"], serde_json::json!(["v"]));
    assert_eq!(option["by"], "value_or_label");
    let label = parse(serde_json::json!({"kind":"select_text","target":target,"text":"Two"}));
    assert_eq!(label["values"], serde_json::json!(["Two"]));
    assert_eq!(label["by"], "label");
    let insert = parse(serde_json::json!({"kind":"insert_text","text":"x"}));
    assert_eq!(insert, serde_json::json!({"kind":"type","text":"x"}));
    let headers =
        parse(serde_json::json!({"kind":"navigate_with_headers","url":"u","headers":{"a":"b"}}));
    assert_eq!(
        headers,
        serde_json::json!({"kind":"navigate","url":"u","headers":{"a":"b"}})
    );
    let click =
        parse(serde_json::json!({"kind":"click","target":target,"human":true,"double":true}));
    assert_eq!(
        (&click["pace"], &click["count"]),
        (&serde_json::json!("human"), &serde_json::json!("double"))
    );
    let plain =
        parse(serde_json::json!({"kind":"click","target":target,"human":false,"double":false}));
    assert!(plain.get("pace").is_none() && plain.get("count").is_none());
    let hover = parse(serde_json::json!({"kind":"hover","target":target,"human":true}));
    assert_eq!(hover["pace"], "human");
}

#[test]
fn only_pointer_and_text_actions_have_a_human_form() {
    for (mut action, kind, ..) in every_action() {
        let human = matches!(kind, "click" | "double_click" | "hover" | "fill" | "type");
        assert_eq!(action.humanize().is_ok(), human, "{kind}");
    }
    let mut fill = Action::fill("#a", "x");
    fill.humanize().unwrap();
    assert!(matches!(
        fill,
        Action::Fill {
            input_mode: Some(InputMode::Human),
            ..
        }
    ));
}

#[test]
fn expectation_constructors_take_selector_strings() {
    assert_eq!(
        Expectation::text_contains("#w", "Hi"),
        Expectation::Text {
            target: LocatorSpec::css("#w"),
            value: "Hi".into(),
            matching: TextMatch::Contains,
        }
    );
    assert_eq!(
        Expectation::visible(LocatorSpec::text("Saved")),
        Expectation::Visible {
            target: LocatorSpec::text("Saved")
        }
    );
    assert_eq!(
        Expectation::url_contains("/done"),
        Expectation::Url {
            value: "/done".into(),
            matching: TextMatch::Contains
        }
    );
    assert_eq!(Expectation::all([Expectation::DocumentReady]).kind(), "all");
}

#[test]
fn action_kind_target_expectation_and_navigation() {
    for (action, kind, targeted, requires, navigates) in every_action() {
        assert_eq!(action.kind().as_str(), kind);
        assert_eq!(
            action.target(),
            targeted.then(|| LocatorSpec::css("a")).as_ref(),
            "{kind}"
        );
        assert_eq!(action.requires_expectation(), requires, "{kind}");
        assert_eq!(action.is_navigation(), navigates, "{kind}");
    }
}

#[test]
fn only_a_reload_or_a_fragmentless_goto_always_replaces_the_document() {
    assert!(Action::navigate("https://example.com/next").replaces_document());
    assert!(Action::reload().replaces_document());
    assert!(!Action::navigate("https://example.com/next#part").replaces_document());
    assert!(!Action::back().replaces_document());
    assert!(!Action::forward().replaces_document());
    assert!(!Action::click(LocatorSpec::css("a")).replaces_document());
}

#[test]
fn default_options_wait_for_the_target_for_thirty_seconds() {
    let options = ActionOptions::default();
    assert_eq!(options.target, TargetWait::Wait);
    assert_eq!(options.timeout_ms, 30_000);
    assert_eq!(options.destination, Destination::CurrentOrNew);
    assert!(options.expect.is_none() && options.observer.is_none());
    // Deserialized defaults agree with `Default`.
    let parsed: ActionOptions = serde_json::from_str("{}").unwrap();
    assert_eq!(parsed.target, options.target);
    let fail_fast: ActionOptions = serde_json::from_str(r#"{"wait_for_target":false}"#).unwrap();
    assert_eq!(fail_fast.target, TargetWait::FailFast);
    let wire = serde_json::to_value(ActionOptions::default().fail_fast()).unwrap();
    assert_eq!(wire["wait_for_target"], false);
    assert_eq!(parsed.timeout_ms, options.timeout_ms);
}

#[test]
fn text_match_keeps_the_bool_wire_flags() {
    let exact: LocatorQuery =
        serde_json::from_value(serde_json::json!({"kind": "text", "text": "Go", "exact": true}))
            .unwrap();
    assert_eq!(
        exact,
        LocatorQuery::Text {
            text: "Go".into(),
            matching: TextMatch::Exact
        }
    );
    assert_eq!(serde_json::to_value(&exact).unwrap()["exact"], true);
    let substring: LocatorQuery =
        serde_json::from_value(serde_json::json!({"kind": "label", "text": "Email"})).unwrap();
    assert!(matches!(
        substring,
        LocatorQuery::Label {
            matching: TextMatch::Contains,
            ..
        }
    ));

    let url: Expectation =
        serde_json::from_value(serde_json::json!({"kind": "url", "value": "/done"})).unwrap();
    assert_eq!(url, Expectation::url("/done"));
    let part = serde_json::to_value(Expectation::url_contains("/done")).unwrap();
    assert_eq!(part["contains"], true);
}

#[test]
fn goto_refuses_a_url_without_a_scheme_before_dispatch() {
    for url in [
        "https://example.com/a?x=1",
        "about:blank",
        "data:text/html,<p>x",
        "file:///tmp/a.html",
        "chrome://version",
        "  https://example.com",
    ] {
        assert!(Action::navigate(url).validate().is_ok(), "{url}");
    }
    for url in [
        "/next",
        "page.html",
        "example.com/a",
        "127.0.0.1:8080/x",
        "localhost:8080/x",
        "javascript:alert(1)",
        " JavaScript:void(0)",
        "",
    ] {
        let error = Action::navigate(url).validate().unwrap_err();
        assert_eq!(error.code(), crate::ErrorCode::InvalidArgument, "{url}");
    }
    let error = Action::navigate("/a?token=secret").validate().unwrap_err();
    assert!(!error.message().contains("secret"), "{error}");
}

#[test]
fn goto_refuses_a_url_chrome_cannot_hold_and_headers_chrome_rejects() {
    let long = format!("data:text/html,{}", "a".repeat(2 * 1024 * 1024));
    let error = Action::navigate(long).validate().unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::InvalidArgument);
    for (name, value) in [
        ("bad name", "x"),
        ("", "x"),
        ("X-A", "a\nb"),
        ("X-B", "a\rb"),
    ] {
        let mut headers = std::collections::HashMap::new();
        headers.insert(name.to_string(), value.to_string());
        let error = crate::action::validate_headers(&headers).unwrap_err();
        assert_eq!(error.code(), crate::ErrorCode::InvalidArgument, "{name:?}");
    }
    let mut fine = std::collections::HashMap::new();
    fine.insert("X-Trace_ID".to_string(), String::new());
    crate::action::validate_headers(&fine).unwrap();
}

#[test]
fn a_blank_contains_expectation_is_refused() {
    for expectation in [
        Expectation::url_contains(" "),
        Expectation::text_contains("css:h1", ""),
        Expectation::all([Expectation::url_contains("")]),
    ] {
        let error = crate::action::runner::validate_expectation(&expectation, 0).unwrap_err();
        assert_eq!(error.code(), crate::ErrorCode::InvalidExpectation);
    }
    crate::action::runner::validate_expectation(&Expectation::url(""), 0).unwrap();
}
