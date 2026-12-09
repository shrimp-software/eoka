use std::time::{Duration, Instant};

use crate::support;

use eoka::{
    Action, ActionOutcome, DialogKind, DialogResponse, DispatchState, ErrorCode, Expectation,
};

const PAGE: &str = r#"<button id="alert" onclick="alert('hello')">Alert</button>
<button id="confirm" onclick="out.textContent = confirm('sure?') ? 'yes' : 'no'">Confirm</button>
<button id="prompt" onclick="out.textContent = prompt('name?', 'anon') ?? 'null'">Prompt</button>
<input id="key" onkeydown="alert('key ' + event.key)">
<button id="guard" onclick="onbeforeunload = (e) => { e.preventDefault(); }; out.textContent = 'guarded'">Guard</button>
<p id="out">pending</p>"#;

/// Well under the 5s CDP timeout plus 5s liveness probe a blocked command
/// would wait before failing `unresponsive`.
const QUICK: Duration = Duration::from_secs(3);

async fn page() -> (support::HttpFixture, eoka::Browser, eoka::Page) {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.wait_until(Expectation::visible("#out")).await.unwrap();
    (server, browser, page)
}

#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_click_that_opens_a_dialog_returns_and_leaves_it_open() {
    let (_server, _browser, page) = page().await;

    let started = Instant::now();
    let receipt = page.locator("#alert").click().await.unwrap();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(receipt.dialog, Some(DialogKind::Alert));
    assert_ne!(receipt.dispatch, DispatchState::NotSent);
    let dialog = page.dialog().expect("the alert stays open");
    assert_eq!(
        (dialog.kind, dialog.message.as_str()),
        (DialogKind::Alert, "hello")
    );
    assert!(dialog.url.starts_with("http://"), "{}", dialog.url);
    assert_eq!(dialog.default_prompt, None);

    // While it is open, actions are refused before sending anything.
    let started = Instant::now();
    let error = page.locator("#confirm").click().await.unwrap_err();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(error.code(), ErrorCode::DialogOpen, "{error}");
    let refused = error.receipt().unwrap();
    assert_eq!(refused.dispatch, DispatchState::NotSent);
    assert_eq!(refused.outcome, ActionOutcome::NotDispatched);

    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    page.wait_until(Expectation::visible("#out")).await.unwrap();
    assert_eq!(page.dialog(), None);

    // An expectation cannot be proven behind an open dialog: it fails at
    // once, the dialog stays for the caller to answer, and the page goes on.
    let started = Instant::now();
    let error = page
        .locator("#confirm")
        .click()
        .expect(Expectation::text("#out", "yes"))
        .await
        .unwrap_err();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(error.code(), ErrorCode::DialogOpen, "{error}");
    let receipt = error.receipt().unwrap();
    assert_eq!(receipt.dialog, Some(DialogKind::Confirm));
    assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown);
    assert_eq!(page.dialog().map(|d| d.kind), Some(DialogKind::Confirm));
    page.handle_dialog(DialogResponse::Dismiss).await.unwrap();
    page.wait_until(Expectation::text("#out", "no"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn an_action_answers_the_dialogs_it_opens_when_told_how() {
    let (_server, _browser, page) = page().await;

    let receipt = page
        .locator("#confirm")
        .click()
        .dialog(DialogResponse::Accept)
        .expect(Expectation::text("#out", "yes"))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(receipt.dialog, Some(DialogKind::Confirm));
    assert_eq!(page.dialog(), None);

    let receipt = page
        .locator("#prompt")
        .click()
        .dialog(DialogResponse::Prompt("eoka".into()))
        .expect(Expectation::text("#out", "eoka"))
        .await
        .unwrap();
    assert_eq!(receipt.dialog, Some(DialogKind::Prompt));

    // Answering also works without an expectation, and a plain alert.
    let receipt = page
        .locator("#alert")
        .click()
        .dialog(DialogResponse::Dismiss)
        .await
        .unwrap();
    assert_eq!(receipt.dialog, Some(DialogKind::Alert));
    assert_eq!(page.dialog(), None);

    // A click that opens nothing reports no dialog.
    let receipt = page.locator("#out").click().await.unwrap();
    assert_eq!(receipt.dialog, None);
}

#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_key_press_that_opens_a_dialog_releases_its_key_once_answered() {
    let (_server, _browser, page) = page().await;
    page.locator("#key").focus().await.unwrap();

    let started = Instant::now();
    let receipt = page.act(Action::press_key("a")).await.unwrap();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(receipt.dialog, Some(DialogKind::Alert));
    let dialog = page.dialog().unwrap();
    assert_eq!(dialog.message, "key a");

    // The held key is released after the answer, and the next action runs.
    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    page.locator("#confirm")
        .click()
        .dialog(DialogResponse::Dismiss)
        .expect(Expectation::text("#out", "no"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_navigation_stopped_by_beforeunload_fails_with_the_dialog_open() {
    let (server, _browser, page) = page().await;
    // beforeunload asks only after the user interacted with the page.
    page.locator("#guard")
        .click()
        .expect(Expectation::text("#out", "guarded"))
        .await
        .unwrap();

    let started = Instant::now();
    let error = page
        .goto(&format!("{}?next", server.url))
        .await
        .unwrap_err();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(error.code(), ErrorCode::DialogOpen, "{error}");
    assert_eq!(
        error.receipt().unwrap().dialog,
        Some(DialogKind::BeforeUnload)
    );
    assert_eq!(
        page.dialog().map(|d| d.kind),
        Some(DialogKind::BeforeUnload)
    );
    page.handle_dialog(DialogResponse::Dismiss).await.unwrap();
    assert_eq!(page.dialog(), None);

    // Answered during the action, the navigation goes through.
    page.goto(&format!("{}?next", server.url))
        .dialog(DialogResponse::Accept)
        .await
        .unwrap();
    page.wait_until(Expectation::text("#out", "pending"))
        .await
        .unwrap();
    assert!(page.url().await.unwrap().ends_with("?next"));
}
