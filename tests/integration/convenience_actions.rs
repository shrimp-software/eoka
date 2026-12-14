//! Shorthand input methods work without configuration and report what is known.

use crate::support;
use std::time::Duration;

use eoka::{
    Action, ActionOptions, ActionOutcome, DispatchState, ErrorCode, Expectation, LocatorSpec,
};
use std::future::IntoFuture;

const FIXTURE: &str = "<!doctype html><body><script>window.hits=0</script>\
<button id=go onclick=\"window.hits++;document.getElementById('result').textContent='done'\">Go</button>\
<button id=noop onclick=\"window.hits++\">Noop</button>\
<button id=hidden style=display:none onclick=\"window.hits++\">Hidden</button>\
<button id=covered onclick=\"window.hits++\" style=\"position:fixed;left:0;top:300px\">Covered</button>\
<div id=banner class=\"consent modal\" style=\"position:fixed;left:0;top:290px;width:400px;height:80px;z-index:9;background:#000\"></div>\
<p id=result>pending</p>";

fn done() -> Expectation {
    Expectation::Text {
        target: LocatorSpec::css("#result"),
        value: "done".into(),
        matching: eoka::TextMatch::Exact,
    }
}

async fn open() -> (support::HttpFixture, eoka::Browser, eoka::Page) {
    let server = support::HttpFixture::html(FIXTURE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.wait_until(eoka::Expectation::visible("#result"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    (server, browser, page)
}

async fn hits(page: &eoka::Page) -> u32 {
    page.eval("window.hits").await.unwrap()
}

/// Click without waiting for the target to become actionable.
async fn click_now(
    page: &eoka::Page,
    selector: &str,
    expect: Option<Expectation>,
) -> eoka::Result<eoka::ActionReceipt> {
    page.act(Action::Click {
        target: LocatorSpec::css(selector),
        pace: Some(eoka::Pace::Native),
        count: eoka::ClickCount::Single,
    })
    .options(page.action_options().fail_fast().with_expect(expect))
    .await
}

/// The target was skipped for the reasons the removed `try_click` reported as
/// `Ok(false)`, and no input was sent.
fn assert_not_sent(result: eoka::Result<eoka::ActionReceipt>, what: &str) {
    let error = match result {
        Err(error) if error.receipt().is_some() => error,
        other => panic!("{what}: expected an undispatched action error, got {other:?}"),
    };
    let receipt = error.receipt().unwrap();
    assert_eq!(receipt.dispatch, DispatchState::NotSent, "{what}");
    assert_eq!(receipt.outcome, ActionOutcome::NotDispatched, "{what}");
    let source = error.cause().expect("action errors carry their cause");
    assert!(
        matches!(
            source.code(),
            ErrorCode::ElementNotFound
                | ErrorCode::ElementNotVisible
                | ErrorCode::ActionabilityChanged
                | ErrorCode::TargetStale
        ),
        "{what}: unexpected source {source:?}"
    );
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn plain_click_dispatches_and_reports_an_unknown_outcome() {
    let (_server, browser, page) = open().await;
    let receipt = page.locator("#go").click().await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
    assert_eq!(receipt.verification, None);
    assert_eq!(hits(&page).await, 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn expecting_proves_completion_for_page_and_element_calls() {
    let (_server, browser, page) = open().await;
    let receipt = page.locator("#go").click().expect(done()).await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(receipt.verification, Some(eoka::Evidence::Text));

    let element = page.locator("#noop").element().await.unwrap();
    let receipt = element.click().await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(hits(&page).await, 2);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn an_unmet_expectation_fails_without_replaying_the_click() {
    let (_server, browser, page) = open().await;
    // Long enough to dispatch on a slow host (400ms expired before dispatch
    // on macOS CI), short enough to keep the test quick.
    let error = page
        .locator("#noop")
        .click()
        .expect(done())
        .timeout(Duration::from_secs(2))
        .await
        .unwrap_err();
    let Some(receipt) = error.receipt() else {
        panic!("expected an action error");
    };
    assert_eq!(error.code(), "action_timeout");
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(hits(&page).await, 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn skipping_the_wait_reports_whether_anything_was_dispatched() {
    let (_server, browser, page) = open().await;
    for selector in ["#missing", "#hidden", "#covered"] {
        assert_not_sent(click_now(&page, selector, None).await, selector);
    }
    assert_eq!(hits(&page).await, 0);
    let receipt = click_now(&page, "#noop", None).await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(hits(&page).await, 1);
    let receipt = click_now(&page, "#go", Some(done())).await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(hits(&page).await, 2);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn unavailable_targets_are_errors_and_receive_no_input() {
    let (_server, browser, page) = open().await;
    for selector in ["#missing", "#hidden", "#covered"] {
        let error = page
            .locator(selector)
            .click()
            .timeout(Duration::from_millis(300))
            .await
            .unwrap_err();
        let Some(receipt) = error.receipt() else {
            panic!("expected an action error for {selector}");
        };
        assert_eq!(error.code(), "action_timeout", "{selector}");
        assert_eq!(receipt.outcome, ActionOutcome::NotDispatched, "{selector}");
        if selector == "#covered" {
            assert!(
                error
                    .to_string()
                    .contains("target covered by div#banner.consent.modal (css:#covered)"),
                "{error}"
            );
        }
    }
    assert_eq!(hits(&page).await, 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn explicit_option_apis_stay_strict() {
    let (_server, browser, page) = open().await;
    let click = Action::Click {
        target: LocatorSpec::css("#go"),
        pace: Some(eoka::Pace::Native),
        count: eoka::ClickCount::Single,
    };
    for error in [
        page.act(click)
            .options(ActionOptions::default())
            .strict()
            .await
            .unwrap_err(),
        page.locator("#go").click().strict().await.unwrap_err(),
    ] {
        assert!(error.receipt().is_some() && error.code() == "expectation_required");
    }
    assert_eq!(hits(&page).await, 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn replaced_elements_are_not_retargeted() {
    let (_server, browser, page) = open().await;
    let original = page.locator("#go").element().await.unwrap();
    page.eval("document.getElementById('go').outerHTML=`<button id=go onclick=\"window.hits++\">Go</button>`").discard()
        .await
        .unwrap();
    assert!(original.click().await.is_err());
    assert_eq!(hits(&page).await, 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn calls_can_move_to_another_task_and_do_nothing_until_awaited() {
    let (_server, browser, page) = open().await;
    let unused = page.locator("#go").click();
    drop(unused);
    assert_eq!(hits(&page).await, 0);

    let call = page.locator("#noop").click();
    tokio::spawn(call.into_future()).await.unwrap().unwrap();
    assert_eq!(hits(&page).await, 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn handle_defaults_apply_to_shorthand_and_found_elements() {
    let (_server, browser, page) = open().await;
    let quick = page.with_action_defaults(
        // Room for the human pointer path a stealth page's click takes.
        eoka::ActionDefaults::default().with_timeout(Duration::from_secs(2)),
    );
    let started = std::time::Instant::now();
    assert!(quick.locator("#missing").click().await.is_err());
    assert!(quick.locator("#missing").fill("x").await.is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(8));

    let element = quick.locator("#noop").element().await.unwrap();
    let receipt = element.click().await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(hits(&page).await, 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn type_text_requires_an_editable_focus() {
    let server = support::HttpFixture::html(
        "<!doctype html><input id=field><input id=locked readonly><button id=go>Go</button>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.wait_until(eoka::Expectation::visible("#go"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();

    for focus in [
        "document.activeElement.blur()",
        "document.getElementById('locked').focus()",
        "document.getElementById('go').focus()",
    ] {
        page.eval(focus).discard().await.unwrap();
        let error = page
            .act(eoka::Action::insert_text("lost"))
            .await
            .unwrap_err();
        assert!(
            matches!(error.receipt(), Some(receipt)
                if error.code() == "input_state" && receipt.outcome == ActionOutcome::NotDispatched),
            "{focus}: {error}"
        );
    }

    page.eval("document.getElementById('field').focus()")
        .discard()
        .await
        .unwrap();
    let receipt = page.act(eoka::Action::insert_text("kept")).await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    let value: String = page
        .eval("document.getElementById('field').value")
        .await
        .unwrap();
    assert_eq!(value, "kept");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn skipping_the_wait_on_a_covered_target_sends_no_input_but_may_scroll() {
    let server = support::HttpFixture::start(|_| async {
        support::Response::html(
            "<!doctype html><body style=\"height:6000px\">\
             <button id=go style=\"position:absolute;top:3000px;left:10px\" onclick=\"window.hits=1\">Go</button>\
             <div style=\"position:absolute;top:2990px;left:0;width:500px;height:80px;z-index:9;background:black\"></div>",
        )
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.wait_until(eoka::Expectation::visible("#go"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    assert_not_sent(click_now(&page, "#go", None).await, "#go");
    assert_eq!(
        page.eval::<Option<u8>>("window.hits ?? null")
            .await
            .unwrap(),
        None
    );
    assert!(page.eval::<f64>("scrollY").await.unwrap() > 0.0);
    browser.close().await.unwrap();
}
