//! Browser contexts and the warm browser pool.

use crate::support;
use std::time::{Duration, Instant};

const PAGE: &str = "<!doctype html><title>t</title>";

fn pool_config() -> eoka::BrowserConfig {
    let mut c = eoka::BrowserConfig::default();
    c.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
    c.cdp_timeout = Duration::from_secs(5);
    c
}

async fn identity(page: &eoka::Page) -> String {
    page.eval(
        "JSON.stringify([navigator.userAgent, navigator.languages, navigator.hardwareConcurrency, \
         Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.webdriver])",
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_context_isolates_storage_and_keeps_the_identity() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let main = browser.new_page(&server.url).await.unwrap();
    main.set_cookies([eoka::SessionCookie::new("main", "1", "")])
        .await
        .unwrap();
    let _: bool = main
        .eval("localStorage.setItem('owner', 'main'), true")
        .await
        .unwrap();

    let context = browser.new_context().await.unwrap();
    let isolated = context.new_page(&server.url).await.unwrap();
    assert!(isolated.cookies().await.unwrap().is_empty());
    let stored: Option<String> = isolated
        .eval("localStorage.getItem('owner')")
        .await
        .unwrap();
    assert_eq!(stored, None);
    assert_eq!(identity(&isolated).await, identity(&main).await);

    isolated
        .set_cookies([eoka::SessionCookie::new("isolated", "1", "")])
        .await
        .unwrap();
    let names: Vec<String> = main
        .cookies()
        .await
        .unwrap()
        .into_iter()
        .map(|cookie| cookie.name)
        .collect();
    assert_eq!(names, ["main"]);

    let target = isolated.target_id().to_owned();
    context.close().await.unwrap();
    let tabs = browser.tabs().await.unwrap();
    assert!(tabs.iter().all(|tab| tab.id != target), "{tabs:?}");
    assert!(tabs.iter().any(|tab| tab.id == *main.target_id()));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_dropped_context_is_disposed() {
    let browser = support::browser().await;
    let context = browser.new_context().await.unwrap();
    let page = context.new_blank_page().await.unwrap();
    let target = page.target_id().to_owned();
    drop(context);
    let deadline = Instant::now() + Duration::from_secs(5);
    while browser
        .tabs()
        .await
        .unwrap()
        .iter()
        .any(|tab| tab.id == target)
    {
        assert!(
            Instant::now() < deadline,
            "dropped context's page stayed open"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_pool_hands_over_ready_browsers_and_refills() {
    let pool = eoka::BrowserPool::new(pool_config(), 2).await.unwrap();
    assert_eq!(pool.idle(), 2);

    let started = Instant::now();
    let browser = pool.acquire().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "{:?}",
        started.elapsed()
    );
    let page = browser.new_blank_page().await.unwrap();
    assert_eq!(page.eval::<i64>("1 + 1").await.unwrap(), 2);

    let deadline = Instant::now() + Duration::from_secs(30);
    while pool.idle() < 2 {
        assert!(Instant::now() < deadline, "pool did not refill: {pool:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    browser.close().await.unwrap();
    pool.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_empty_pool_launches_on_demand() {
    let pool = eoka::BrowserPool::new(pool_config(), 0).await.unwrap();
    let browser = pool.acquire().await.unwrap();
    assert_eq!(pool.idle(), 0);
    browser.close().await.unwrap();
}

#[tokio::test]
async fn a_pool_refuses_a_durable_profile() {
    let config = {
        let mut c = eoka::BrowserConfig::default();
        c.launch.profile = eoka::Profile::durable("/tmp/eoka-durable");
        c
    };
    let error = eoka::BrowserPool::new(config, 1).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument);
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn pages_of_one_browser_are_all_visible_and_act_side_by_side() {
    let server = support::HttpFixture::html(
        "<!doctype html><button id=go onclick=\"this.textContent='done'\">Go</button>",
    )
    .await;
    let browser = support::browser().await;
    let first = browser.new_page(&server.url).await.unwrap();
    let second = browser.new_page(&server.url).await.unwrap();
    for page in [&first, &second] {
        assert!(!page.eval::<bool>("document.hidden").await.unwrap());
    }
    let done = || eoka::Expectation::Text {
        target: eoka::LocatorSpec::css("#go"),
        value: "done".into(),
        matching: eoka::TextMatch::Exact,
    };
    let (a, b) = tokio::join!(
        first
            .locator("#go")
            .click()
            .expect(done())
            .timeout(Duration::from_secs(5)),
        second
            .locator("#go")
            .click()
            .expect(done())
            .timeout(Duration::from_secs(5)),
    );
    a.unwrap();
    b.unwrap();
    browser.close().await.unwrap();
}
