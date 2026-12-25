use crate::support;

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_multi_tab() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");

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

    let tabs = browser.tabs().await.expect("Failed to list tabs");
    let tab1_found = tabs.iter().any(|t| t.id == *page1.target_id());
    let tab2_found = tabs.iter().any(|t| t.id == *page2.target_id());
    assert!(tab1_found, "Tab 1 not found in tabs list");
    assert!(tab2_found, "Tab 2 not found in tabs list");

    browser
        .activate_tab(page1.target_id())
        .await
        .expect("Failed to activate tab");

    browser
        .close_tab(page2.target_id())
        .await
        .expect("Failed to close tab");

    support::wait_tab_gone(&browser, page2.target_id()).await;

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

#[tokio::test]
#[ignore = "requires Chrome"]
async fn tab_commands_for_a_closed_tab_are_target_closed() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_page("about:blank").await.unwrap();
    let id = page.target_id().clone();
    browser.close_tab(&id).await.unwrap();
    support::wait_tab_gone(&browser, &id).await;
    let closed = browser.close_tab(&id).await.unwrap_err();
    assert_eq!(closed.code(), eoka::ErrorCode::TargetClosed, "{closed}");
    let activate = browser.activate_tab(&id).await.unwrap_err();
    assert_eq!(activate.code(), eoka::ErrorCode::TargetClosed, "{activate}");
    let Err(attach) = browser.attach_page(&id).await else {
        panic!("a closed tab cannot be attached");
    };
    assert_eq!(attach.code(), eoka::ErrorCode::TargetClosed, "{attach}");
    browser.close().await.unwrap();
}
