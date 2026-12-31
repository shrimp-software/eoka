//! What happens between actions: history, new tabs and downloads.

use crate::support;
use eoka::{Action, DownloadEvent, Expectation, Page};
use std::time::Duration;

async fn who(page: &Page) -> String {
    let who = page.locator("#who").element().await.unwrap();
    who.text().await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_download_watch_that_stops_leaves_the_others_their_events() {
    let fixture = support::HttpFixture::start(|request| async move {
        let mut response = support::Response::html("<a id=file href=/file>File</a>");
        if request.target == "/file" {
            response.headers = vec![
                ("Content-Type".into(), "application/octet-stream".into()),
                ("Content-Disposition".into(), "attachment".into()),
            ];
        }
        response
    })
    .await;
    let browser = support::browser().await;
    let staging = support::Directory::new();
    let first = browser.new_context().await.unwrap();
    let second = browser.new_context().await.unwrap();
    let stopped = first.watch_downloads(&staging.0).await.unwrap();
    let dropped = browser.watch_downloads(&staging.0).await.unwrap();
    let mut watch = second.watch_downloads(&staging.0).await.unwrap();
    let page = second.new_page(&fixture.url).await.unwrap();
    stopped.stop().await.unwrap();
    drop(dropped);
    // The drop is done once the browser takes another watch.
    let again = async {
        loop {
            match browser.watch_downloads(&staging.0).await {
                Ok(again) => return again.stop().await,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), again)
        .await
        .unwrap()
        .unwrap();
    page.locator("#file").click().await.unwrap();
    let event = watch
        .next_event_timeout(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(matches!(event, Some(DownloadEvent::Beginning(_))));
    watch.stop().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn back_and_forward_through_what_an_iframe_visited() {
    let fixture = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/outer" => "<p id=who>outer</p><iframe src=/one></iframe>",
            "/one" => "<a id=next href=/two>Next</a>",
            "/two" => "<p id=two>two</p>",
            _ => "<p id=who>start</p>",
        })
    })
    .await;
    for other_site in [false, true] {
        let browser = support::browser().await;
        let page = browser.new_page(&fixture.url).await.unwrap();
        let mut outer = format!("{}outer", fixture.url);
        if other_site {
            outer = outer.replace("127.0.0.1", "localhost");
        }
        page.goto(&outer).await.unwrap();
        page.locator("#next")
            .click()
            .expect(Expectation::visible("#two"))
            .await
            .unwrap();
        let quick = Duration::from_secs(10);
        // The iframe goes back, the page stays.
        page.act(Action::back()).timeout(quick).await.unwrap();
        page.wait_until(Expectation::visible("#next"))
            .await
            .unwrap();
        assert_eq!(who(&page).await, "outer");
        page.act(Action::forward()).timeout(quick).await.unwrap();
        page.wait_until(Expectation::visible("#two")).await.unwrap();
        page.act(Action::back()).timeout(quick).await.unwrap();
        page.act(Action::back()).timeout(quick).await.unwrap();
        assert_eq!(who(&page).await, "start");
        browser.close().await.unwrap();
    }
}
