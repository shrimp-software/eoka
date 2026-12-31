//! What happens between actions: history, new tabs and downloads.

use crate::support;
use eoka::DownloadEvent;
use std::time::Duration;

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
