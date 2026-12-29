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
async fn answering_the_dialog_an_action_opened_lets_the_page_go_on() {
    let (_server, _browser, page) = page().await;

    let receipt = page.locator("#confirm").click().await.unwrap();
    assert_eq!(receipt.dialog, Some(DialogKind::Confirm));
    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    page.wait_until(Expectation::text("#out", "yes"))
        .await
        .unwrap();
    assert_eq!(page.dialog(), None);

    let receipt = page.locator("#prompt").click().await.unwrap();
    assert_eq!(receipt.dialog, Some(DialogKind::Prompt));
    assert_eq!(
        page.dialog().and_then(|d| d.default_prompt).as_deref(),
        Some("anon")
    );
    page.handle_dialog(DialogResponse::Prompt("eoka".into()))
        .await
        .unwrap();
    page.wait_until(Expectation::text("#out", "eoka"))
        .await
        .unwrap();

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
    page.locator("#guard")
        .click()
        .expect(Expectation::text("#out", "guarded"))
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
    let error = page.goto(format!("{}?next", server.url)).await.unwrap_err();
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

    // Accepted, the navigation goes through.
    let error = page.goto(format!("{}?next", server.url)).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::DialogOpen, "{error}");
    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    page.wait_until(Expectation::text("#out", "pending"))
        .await
        .unwrap();
    assert!(page.url().await.unwrap().ends_with("?next"));
}

#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_page_with_unsaved_changes_asks_by_name() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(if request.target == "/next" {
            "<p id=out>next</p>"
        } else {
            "<input oninput='onbeforeunload = (e) => e.preventDefault()'>
             <a href='/next'>Leave</a>
             <button onclick=\"location = '/next'\">Go</button>
             <button onclick=\"setTimeout(() => location = '/next', 1000)\">Later</button>"
        })
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for target in ["role:link:Leave", "role:button:Go"] {
        page.goto(&server.url).await.unwrap();
        page.locator("input").fill("abc").await.unwrap();
        let receipt = page.locator(target).click().await.unwrap();
        assert_eq!(receipt.dialog, Some(DialogKind::BeforeUnload), "{target}");
        page.handle_dialog(DialogResponse::Accept).await.unwrap();
        page.wait_until(Expectation::text("#out", "next"))
            .await
            .unwrap();
    }

    // One that opens later is named by what then waits for the page.
    page.goto(&server.url).await.unwrap();
    page.locator("input").fill("abc").await.unwrap();
    let receipt = page.locator("role:button:Later").click().await.unwrap();
    assert_eq!(receipt.dialog, None);
    let next = || Expectation::text("#out", "next");
    let short = page.wait_until(next()).timeout(Duration::from_secs(3));
    let error = short.await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Timeout, "{error}");
    assert!(error.to_string().contains("beforeunload"), "{error}");
    let error = page.wait_until(next()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::DialogOpen, "{error}");
    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    page.wait_until(next()).await.unwrap();
}

const PRINTS: &str = r#"<script>
got = [document.visibilityState, innerWidth + 'x' + innerHeight];
for (const type of ['mousedown', 'mouseup', 'click', 'resize', 'focus', 'blur'])
    addEventListener(type, (e) => got.push(`${type} ${e.clientX},${e.clientY} at ${Math.round(e.timeStamp)}`), true);
</script>
<button id="print" onclick="window.print(); out.textContent = 'printed'">Print</button>
<button id="next" onclick="out.textContent = 'next'">Next</button>
<p id="out">pending</p>"#;

/// `window.print()` returns, the page goes on, and it can still be saved.
async fn prints(page: &eoka::Page) {
    page.wait_until(Expectation::visible("#out")).await.unwrap();
    for (button, text) in [("#print", "printed"), ("#next", "next")] {
        let click = page.locator(button).click();
        if let Err(error) = click.expect(Expectation::text("#out", text)).await {
            // A page that prints cannot answer; one that missed the click can.
            let got = page.eval::<Vec<String>>("got").await;
            panic!("{button}: {error}; the page got {got:?}");
        }
    }
    let native: String = page.eval("print.toString()").await.unwrap();
    assert_eq!(native, "function print() { [native code] }");
    let pdf: serde_json::Value = page
        .session()
        .send("Page.printToPDF", &serde_json::json!({}))
        .await
        .unwrap();
    // Base64 of `%PDF-`.
    assert!(pdf["data"].as_str().unwrap().starts_with("JVBERi"));
}

async fn a_page_that_prints_goes_on(headless: bool) {
    let server = support::HttpFixture::html(PRINTS).await;
    for mode in [eoka::Mode::default(), eoka::Mode::Plain] {
        let browser = support::launch(|c| {
            c.launch.headless = headless;
            c.mode = mode;
        })
        .await;
        let page = browser.new_page(&server.url).await.unwrap();
        prints(&page).await;
        browser.close().await.unwrap();
    }
}

// Regression: headless, the print never ended, so saving the page as a PDF
// failed with "Page is already being printed".
#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_page_that_prints_goes_on_headless() {
    a_page_that_prints_goes_on(true).await;
}

// Regression: headed, the print preview held the page until somebody answered
// it: the click, or the next command, ran into its deadline.
#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn a_page_that_prints_goes_on_in_a_headed_browser() {
    a_page_that_prints_goes_on(false).await;
}

#[cfg(target_os = "linux")]
const APP_LINKS: &str = r#"<a href="tel:+123">Call</a> <a href="eoka-app://x">Open</a>
<a href="sms:+1" target="_blank">Text</a> <a href="/redirect">Redirect</a>
<button onclick="location = 'eoka-app://x'">Script</button>
<button onclick="const f = document.createElement('iframe'); f.src = 'eoka-app://x'; document.body.append(f)">Frame</button>
<input><button onclick="out.textContent = 'next'">Next</button><p id="out">pending</p>
<script>window.seen = [];
for (const type of ['navigate', 'navigateerror', 'navigatesuccess'])
  navigation.addEventListener(type, (e) => seen.push(type + ' ' + e.defaultPrevented));
addEventListener('click', (e) => seen.push('click ' + e.defaultPrevented));</script>"#;

// Regression: Chrome asks whether to open the app in a dialog nobody can
// answer headless, and the tab lost every later click and key.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome; local dialog fixture"]
async fn a_link_to_an_app_leaves_a_headless_page_usable() {
    let server = support::HttpFixture::start(|request| async move {
        let mut response = support::Response::html(APP_LINKS);
        if request.target == "/redirect" {
            response.status = "302 Found";
            response
                .headers
                .push(("Location".into(), "eoka-app://x".into()));
        }
        response
    })
    .await;
    for mode in [eoka::Mode::default(), eoka::Mode::Plain] {
        let browser = support::launch(|c| c.mode = mode).await;
        for link in [
            "role:link:Call",
            "role:link:Open",
            "role:link:Text",
            "role:link:Redirect",
            "role:button:Script",
            "role:button:Frame",
        ] {
            let page = browser.new_page(&server.url).await.unwrap();
            page.locator(link).click().await.unwrap();
            page.locator("input").fill("abc").await.unwrap();
            page.locator("role:button:Next")
                .click()
                .expect(Expectation::text("#out", "next"))
                .await
                .unwrap();
            // Nothing eoka did shows: no event is cancelled and none is added.
            let seen: Vec<String> = page.eval("window.seen").await.unwrap();
            let extra = seen
                .iter()
                .filter(|event| !["click false", "navigate false"].contains(&event.as_str()));
            assert_eq!(extra.count(), 0, "{link}: {seen:?}");
        }
        browser.close().await.unwrap();
    }
}
