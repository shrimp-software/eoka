use crate::support;

use eoka::{ActionOutcome, Expectation, LocatorSpec};

const PAGE: &str = r#"<a id="away" href="/next">Next page</a>
<button id="add" onclick="document.body.append(Object.assign(document.createElement('p'),{textContent:'added'}))">Add</button>
<button id="noop">Nothing</button>
<input id="box" type="checkbox">
<button id="push" onclick="history.pushState({}, '', '#pushed')">Push</button>
<a id="anchor" href='#out'>To the output</a>
<button id="open" onclick="window.open('/next')">Open</button>
<form action="/next"><input name="q" value="x"><button id="send">Send</button></form>
<p id="out">pending</p>"#;

async fn effect(page: &eoka::Page, selector: &str) -> (String, ActionOutcome, u64) {
    // Native: the receipt's elapsed time measures the click and its short
    // watch, not a human pointer path.
    let receipt = page
        .act(eoka::Action::Click {
            target: selector.into(),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .await
        .unwrap();
    (
        receipt.effect.map(|e| e.to_string()).unwrap_or_default(),
        receipt.outcome,
        u64::try_from(receipt.elapsed.as_millis()).unwrap(),
    )
}

async fn landed(page: &eoka::Page, path: &str) {
    page.wait_until(Expectation::url_contains(path))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn plain_clicks_report_what_they_visibly_did() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    // Resolve once first, so the timed click measures the click and its
    // short watch, not the first lookup's setup on a slow host.
    page.wait_until(Expectation::visible("#noop"))
        .await
        .unwrap();
    // A page's first input waits for its first paint, which can be late too.
    page.eval("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))")
        .discard()
        .await
        .unwrap();

    let (kind, outcome, elapsed) = effect(&page, "#noop").await;
    assert_eq!(
        (kind.as_str(), outcome),
        ("none", ActionOutcome::OutcomeUnknown)
    );
    assert!(
        elapsed < 1500,
        "a click with no effect waits briefly, took {elapsed}ms"
    );
    assert_eq!(effect(&page, "#add").await.0, "dom_change");
    assert_eq!(effect(&page, "#box").await.0, "value_change");
    assert_eq!(effect(&page, "#push").await.0, "same_document_navigation");
    // A fragment link requests a navigation that never leaves the document.
    let (kind, _, elapsed) = effect(&page, "#anchor").await;
    assert_eq!(kind, "same_document_navigation");
    assert!(
        elapsed < 1500,
        "a fragment link settles early, took {elapsed}ms"
    );
    let (kind, outcome, _) = effect(&page, "#away").await;
    assert_eq!(
        (kind.as_str(), outcome),
        ("navigation", ActionOutcome::OutcomeUnknown)
    );
    // The click reports a navigation once it starts; a goto sent before it
    // commits would race it (and lose as `navigation_aborted`).
    landed(&page, "/next").await;

    page.goto(&server.url).await.unwrap();
    let kind = effect(&page, "#send").await.0;
    assert!(kind == "form_submit" || kind == "navigation", "{kind}");
    landed(&page, "/next?q=x").await;

    // Last: the popup takes the foreground, and a background tab renders no frames.
    page.goto(&server.url).await.unwrap();
    assert_eq!(effect(&page, "#open").await.0, "new_tab");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn a_busy_page_does_not_credit_its_own_churn_to_a_click() {
    let server = support::HttpFixture::html(
        r#"<button id="noop">Nothing</button><p id="tick">0</p>
<script>setInterval(()=>{document.querySelector('#tick').textContent=String(Date.now())},5)</script>"#,
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    assert_eq!(effect(&page, "#noop").await.0, "none");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn an_expected_click_keeps_its_verification() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let receipt = page
        .locator("#add")
        .click()
        .expect(Expectation::visible(LocatorSpec::text("added")))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(receipt.verification, Some(eoka::Evidence::Visible));
    assert_eq!(receipt.effect, None, "an expectation is the proof");
    browser.close().await.unwrap();
}

/// A tab a popup hid renders no frames; a pointer action on it switches back
/// to it, as a user would, instead of waiting out the deadline.
#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn a_click_on_a_tab_a_popup_hid_shows_it_and_lands() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    assert_eq!(effect(&page, "#open").await.0, "new_tab");
    let hidden: String = page.eval("document.visibilityState").await.unwrap();
    assert_eq!(hidden, "hidden");
    let started = std::time::Instant::now();
    page.locator("#add")
        .click()
        .expect(Expectation::visible(LocatorSpec::text("added")))
        .await
        .unwrap();
    assert!(started.elapsed().as_secs() < 3, "{:?}", started.elapsed());
    let shown: String = page.eval("document.visibilityState").await.unwrap();
    assert_eq!(shown, "visible");
    browser.close().await.unwrap();
}

/// Tabs opened without stealth share a window, where showing one hides the
/// rest. Acting at once they used to hide one another until every action
/// timed out; now each click lands, once.
#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn tabs_sharing_a_window_can_all_act_at_once() {
    let server = support::HttpFixture::html(
        "<button onclick='out.textContent=++n'>Go</button><p id=out>0</p><script>n=0</script>",
    )
    .await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let tabs = (0..5).map(|_| async {
        let page = browser.new_page(&server.url).await?;
        for n in 1..=5 {
            page.locator("button")
                .click()
                .expect(Expectation::text(LocatorSpec::css("#out"), n.to_string()))
                .await?;
        }
        eoka::Result::Ok(())
    });
    for tab in futures_util::future::join_all(tabs).await {
        tab.unwrap();
    }
    browser.close().await.unwrap();
}

/// A Chrome, and a plain connection to it, whose pages are tabs of one window.
async fn connected() -> (eoka::Browser, eoka::Browser) {
    let owner = support::launch(|c| {
        c.launch
            .extra_args
            .push("--remote-debugging-port=0".to_owned());
    })
    .await;
    let endpoint = owner.endpoint().unwrap().to_owned();
    let browser = eoka::Browser::connect(endpoint).await.unwrap();
    (owner, browser)
}

/// Hovers over two elements of `page` in turn, and returns the longest hover.
async fn slowest_hover(page: &eoka::Page) -> std::time::Duration {
    let mut slowest = std::time::Duration::ZERO;
    for id in ["#a", "#b"].repeat(10) {
        let started = std::time::Instant::now();
        page.locator(id).hover().await.unwrap();
        slowest = slowest.max(started.elapsed());
    }
    let entered: u32 = page.eval("n").await.unwrap();
    assert_eq!(entered, 20, "every hover reached the page");
    slowest
}

const HOVERS: &str = "<button id=a onmouseenter=n++>A</button>\
    <button id=b onmouseenter=n++>B</button><script>n=0</script>";

/// A tab opens in front. One that was hidden with a pointer move on its way
/// had that move held by Chrome for 5s, and its window's other tabs with it.
#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn a_tab_that_opens_does_not_hold_up_the_tab_that_acts() {
    let server = support::HttpFixture::html(HOVERS).await;
    let (owner, browser) = connected().await;
    let mut acting = Vec::new();
    for _ in 0..4 {
        acting.push(browser.new_page(&server.url).await.unwrap());
    }
    let opening = (0..4).map(|_| async {
        for _ in 0..8 {
            let other = browser.new_page(&server.url).await.unwrap();
            browser.close_tab(other.target_id()).await.unwrap();
        }
    });
    let (slowest, _) = futures_util::future::join(
        futures_util::future::join_all(acting.iter().map(slowest_hover)),
        futures_util::future::join_all(opening),
    )
    .await;
    let slowest = slowest.into_iter().max().unwrap();
    assert!(slowest.as_secs() < 4, "a hover took {slowest:?}");
    browser.disconnect().await.unwrap();
    owner.close().await.unwrap();
}

const FIELDS: &str = r#"<p id="out"></p>
<input id="plain"><input id="combo" role="combobox"><button id="dead">Nothing</button>
<input id="timer"><input id="frame"><input id="message"><input id="fetch"><input id="module">
<input id="late" type="checkbox"><input id="box" type="checkbox">
<script>
const show=()=>{document.querySelector('#out').append('shown')};
const on=(id,type,run)=>document.getElementById(id).addEventListener(type,run);
on('timer','click',()=>setTimeout(show,60));
on('frame','click',()=>{let n=4;const step=()=>--n?requestAnimationFrame(step):show();requestAnimationFrame(step)});
on('message','click',()=>{const {port1,port2}=new MessageChannel();let n=0;const start=performance.now();
  port1.onmessage=()=>{const now=performance.now();if(now>start+60)return show();
    port2.postMessage(n++);while(performance.now()<now+5);};port2.postMessage(n)});
on('fetch','click',()=>fetch('/data').then(r=>r.text()).then(show));
on('module','click',()=>import('/late.js').then(show,show));
on('late','change',()=>{const from=performance.now();
  setTimeout(()=>{history.pushState({},'','#late');window.lateBy=performance.now()-from},30)});
</script>"#;

/// A click into a text field shows no effect. The watch ends early for one,
/// but not while the page still works on an answer to it.
/// Work split into messages has the next one waiting during each part: in a gap
/// with nothing waiting, Chrome tells the watch that the page is idle.
#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn a_click_into_a_field_waits_only_while_the_page_works_on_it() {
    let server = support::HttpFixture::start(|request| async move {
        if request.target != "/" {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }
        support::Response::html(FIELDS)
    })
    .await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    let mut shown = String::new();
    for id in ["timer", "frame", "message", "fetch", "module"].repeat(3) {
        let (kind, _, elapsed) = effect(&page, &format!("#{id}")).await;
        // On a slow host the answer may come after the watch, but the watch
        // must have waited for it.
        assert!(
            kind == "dom_change" || elapsed >= 250,
            "{id}: {kind} after {elapsed}ms"
        );
        // An answer after its watch must not land in the next one, which
        // would take the page for one that changes by itself.
        shown.push_str("shown");
        page.wait_until(Expectation::text("#out", shown.as_str()))
            .await
            .unwrap();
    }
    let (kind, _, _) = effect(&page, "#late").await;
    page.wait_until(Expectation::url_contains("#late"))
        .await
        .unwrap();
    // The watch looks on for 60 ms after a changed value, and a busy host
    // can run a 30 ms timer later than that.
    let late_by: f64 = page.eval("window.lateBy").await.unwrap();
    assert!(
        kind == "same_document_navigation" || (kind == "value_change" && late_by > 45.0),
        "{kind}, though the page moved on after {late_by}ms"
    );
    browser.close().await.unwrap();
}

/// Runs alone: it compares times.
#[tokio::test]
#[ignore = "requires Chrome; local click fixture"]
async fn a_click_that_left_nothing_to_wait_for_returns_early() {
    let server = support::HttpFixture::html(FIELDS).await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    effect(&page, "#dead").await;
    // The best of a few, as a slow host delays any one of them.
    let mut fastest = [u64::MAX; 4];
    for _ in 0..5 {
        for (n, (id, expected)) in [
            ("plain", "none"),
            ("box", "value_change"),
            ("dead", "none"),
            ("combo", "none"),
        ]
        .into_iter()
        .enumerate()
        {
            let (kind, _, elapsed) = effect(&page, &format!("#{id}")).await;
            assert_eq!(kind, expected, "{id}");
            fastest[n] = fastest[n].min(elapsed);
        }
    }
    let [plain, checkbox, dead, combo] = fastest;
    assert!(plain < 200 && checkbox < 200, "{fastest:?}");
    assert!(dead >= 250 && combo >= 250, "{fastest:?}");
    browser.close().await.unwrap();
}
