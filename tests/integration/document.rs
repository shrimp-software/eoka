use crate::support;
use std::time::Duration;

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_page_navigation() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto("data:text/html,<h1>Hello</h1>")
        .await
        .expect("Failed to navigate");

    let content = page.content().await.expect("Failed to get content");
    assert!(content.contains("Hello"));
    let jpeg = page.screenshot().jpeg(80).await.unwrap();
    assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]));

    browser.close().await.expect("Failed to close browser");
}

/// Serves a page whose `go()` navigates it to `/dest` after a delay, so the
/// navigation starts in the page rather than through Eoka.
async fn self_navigating_fixture() -> support::HttpFixture {
    support::HttpFixture::start(|request| async move {
        if request.target == "/dest" {
            support::Response::html("<a href='#'>Destination link</a><p>Destination text</p>")
        } else {
            support::Response::html(
                "<p>Origin</p><script>window.go = () => setTimeout(() => location = '/dest', 300)</script>",
            )
        }
    })
    .await
}

/// Load the origin, find text on it (so eoka's isolated world for it is
/// cached), then start the page's own navigation.
async fn load_origin(page: &eoka::Page, fixture: &support::HttpFixture) {
    page.goto(&fixture.url).await.expect("Failed to navigate");
    page.locator(eoka::LocatorSpec::text("Origin"))
        .element()
        .await
        .expect("origin text");
    page.eval("go()").discard().await.expect("start navigation");
}

/// Wait until the page has navigated itself to the loaded destination, without
/// resolving anything through eoka's isolated world.
async fn wait_for_destination(page: &eoka::Page) {
    for _ in 0..100 {
        let loaded = page
            .eval::<bool>("location.pathname === '/dest' && document.readyState === 'complete'")
            .await
            .unwrap_or(false);
        if loaded {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("page did not navigate itself to /dest");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_text_lookup_after_page_initiated_navigation() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let fixture = self_navigating_fixture().await;

    load_origin(&page, &fixture).await;
    page.wait_until(eoka::Expectation::visible("text:Destination link"))
        .timeout(Duration::from_secs(5))
        .await
        .expect("wait_until across a page-initiated navigation");
    let link = page
        .locator("text:Destination link")
        .element()
        .await
        .unwrap();
    assert!(link
        .outer_html()
        .await
        .unwrap()
        .contains("Destination link"));

    load_origin(&page, &fixture).await;
    wait_for_destination(&page).await;
    let link = page
        .locator(eoka::LocatorSpec::text("Destination link"))
        .element()
        .await
        .expect("find_by_text after a page-initiated navigation");
    assert!(link
        .outer_html()
        .await
        .unwrap()
        .contains("Destination link"));

    load_origin(&page, &fixture).await;
    wait_for_destination(&page).await;
    let matches = page
        .locator("a")
        .all()
        .await
        .expect("locator().all() after a page-initiated navigation");
    assert!(!matches.is_empty(), "locator().all() returned no elements");

    browser.close().await.expect("Failed to close browser");
}

#[derive(serde::Serialize)]
struct GetDomCounters {}

#[derive(serde::Deserialize)]
struct DomCounters {
    nodes: usize,
}

impl eoka::cdp::Command for GetDomCounters {
    const METHOD: &'static str = "Memory.getDOMCounters";
    type Response = DomCounters;
}

#[derive(serde::Serialize)]
struct CollectGarbage {}

impl eoka::cdp::Command for CollectGarbage {
    const METHOD: &'static str = "HeapProfiler.collectGarbage";
    type Response = serde_json::Value;
}

// Regression: Chrome kept every object a script threw until the page went.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_failed_eval_leaves_nothing_behind() {
    const THROW: &str = "(() => { const list = document.createElement('ul'); \
        for (let i = 0; i < 100; i++) list.append(document.createElement('li')); \
        throw Object.assign(new Error('no'), {list}); })()";
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    for _ in 0..200 {
        page.eval(THROW).discard().await.unwrap_err();
    }
    let mut nodes = usize::MAX;
    for _ in 0..50 {
        page.session().execute(&CollectGarbage {}).await.unwrap();
        nodes = page
            .session()
            .execute(&GetDomCounters {})
            .await
            .unwrap()
            .nodes;
        if nodes < 1_000 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(nodes < 1_000, "{nodes} nodes left of 20,000");
    browser.close().await.unwrap();
}

/// An SVG document has no body, but its text is on the screen.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn reads_the_text_of_an_svg_document() {
    let browser = support::browser().await;
    let svg = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'>\
               <title>Name</title><style>text{fill:red}</style>\
               <text y='20'>One <tspan>two</tspan></text><g><text y='40'>Three</text></g>\
               <foreignObject width='90' height='20'><p xmlns='http://www.w3.org/1999/xhtml'>Four</p></foreignObject></svg>";
    let page = browser.new_page(svg).await.unwrap();
    assert_eq!(page.text().await.unwrap(), "One two\nThree\nFour");
    browser.close().await.unwrap();
}
