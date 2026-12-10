use crate::support;
use eoka::Browser;

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_browser_launch() {
    let browser = Browser::launch().await.expect("Failed to launch browser");
    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_cookies() {
    let browser = Browser::launch().await.expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    let fixture = support::HttpFixture::html("cookie fixture").await;
    page.goto(&fixture.url).await.expect("Failed to navigate");

    // Set a cookie
    page.set_cookies([eoka::SessionCookie::new("test_cookie", "test_value", "")])
        .await
        .expect("Failed to set cookie");

    // Get cookies
    let cookies = page.cookies().await.expect("Failed to get cookies");
    let test_cookie = cookies.iter().find(|c| c.name == "test_cookie");
    assert!(test_cookie.is_some());
    assert_eq!(test_cookie.unwrap().value, "test_value");

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_multi_tab() {
    let browser = Browser::launch().await.expect("Failed to launch browser");

    // Create two tabs
    let page1 = browser
        .new_page("data:text/html,<title>Tab1</title>")
        .await
        .expect("Failed to create page 1");
    let page2 = browser
        .new_page("data:text/html,<title>Tab2</title>")
        .await
        .expect("Failed to create page 2");

    // Verify target IDs are different
    assert_ne!(page1.target_id(), page2.target_id());

    // List tabs - should have at least 2
    let tabs = browser.tabs().await.expect("Failed to list tabs");
    assert!(tabs.len() >= 2);

    // Find our tabs
    let tab1_found = tabs.iter().any(|t| t.id == *page1.target_id());
    let tab2_found = tabs.iter().any(|t| t.id == *page2.target_id());
    assert!(tab1_found, "Tab 1 not found in tabs list");
    assert!(tab2_found, "Tab 2 not found in tabs list");

    // Activate tab 1
    browser
        .activate_tab(page1.target_id())
        .await
        .expect("Failed to activate tab");

    // Close tab 2
    browser
        .close_tab(page2.target_id())
        .await
        .expect("Failed to close tab");

    // CDP acknowledges the close request before target destruction completes.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let tabs = browser.tabs().await.expect("Failed to list tabs");
            if !tabs.iter().any(|t| t.id == *page2.target_id()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Tab 2 should be closed");

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_failed_new_page_closes_its_tab() {
    let browser = support::browser().await;
    let before = browser.tabs().await.unwrap().len();
    // Port 1 refuses connections, so navigation fails after the tab exists.
    let error = browser.new_page("http://127.0.0.1:1/").await;
    assert!(error.is_err(), "navigation to a closed port must fail");
    let mut after = browser.tabs().await.unwrap().len();
    for _ in 0..20 {
        if after == before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        after = browser.tabs().await.unwrap().len();
    }
    assert_eq!(after, before, "failed new_page left its tab open");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_new_page_waits_for_navigation() {
    let fixture = support::HttpFixture::html("<title>ready</title>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // No sleep: the URL is committed when new_page returns.
    assert!(page.url().await.unwrap().starts_with(&fixture.url));
    browser.close().await.unwrap();
}

// Chrome keeps up to six pages per tab in its back/forward cache, each with
// its own renderer process, so a tab that browsed eight sites held ~1 GiB.
// eoka keeps one: Back to the previous page is still restored from the cache,
// and a page two steps back loads afresh.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn back_forward_cache_keeps_one_page() {
    const PAGE: &str = "<script>window.__restored = null;\
        addEventListener('pageshow', e => { window.__restored = e.persisted; });</script>page";
    let browser = support::browser().await;
    let fixture = support::HttpFixture::html(PAGE).await;
    let page = browser
        .new_page(&format!("{}a", fixture.url))
        .await
        .unwrap();
    for path in ["b", "c"] {
        page.goto(format!("{}{path}", fixture.url)).await.unwrap();
    }
    let restored = |page: &eoka::Page| {
        let page = page.clone();
        async move { page.eval("window.__restored").await.unwrap() }
    };

    page.act(eoka::Action::back()).await.unwrap();
    assert!(page.url().await.unwrap().ends_with("/b"));
    let restored_b: Option<bool> = restored(&page).await;
    assert_eq!(restored_b, Some(true), "one step back comes from the cache");

    page.act(eoka::Action::back()).await.unwrap();
    assert!(page.url().await.unwrap().ends_with("/a"));
    let restored_a: Option<bool> = restored(&page).await;
    assert_eq!(restored_a, Some(false), "two steps back loads afresh");
    browser.close().await.unwrap();
}

/// Frames a second the page's `requestAnimationFrame` sees over 1.5 s,
/// after half a second for the first frames to settle.
async fn animation_frame_rate(energy_saver: bool) -> f64 {
    let browser = support::launch(|config| config.launch.energy_saver = energy_saver).await;
    let page = browser
        .new_page("data:text/html,<title>frames</title>")
        .await
        .unwrap();
    let rate: f64 = page
        .eval(
            "new Promise(done => { let frames = 0, start = null; const begin = performance.now();
              const tick = now => {
                if (start === null) { if (now - begin >= 500) start = now; }
                else { frames++; if (now - start >= 1500) return done(frames * 1000 / (now - start)); }
                requestAnimationFrame(tick);
              };
              requestAnimationFrame(tick); })",
        )
        .json(64)
        .await
        .unwrap();
    browser.close().await.unwrap();
    rate
}

// Energy Saver caps rendering at 30 fps, and only when asked for. Slow
// runners render fewer frames either way, so only the cap is asserted.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn energy_saver_caps_the_frame_rate_only_when_enabled() {
    let saver = animation_frame_rate(true).await;
    assert!(saver <= 33.0, "energy saver ran at {saver} fps");
    let normal = animation_frame_rate(false).await;
    assert!(normal >= 40.0, "a default launch ran at {normal} fps");
}
