//! Native MP4 recording in a real Chrome.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::NativeRecordingOptions;

/// Regression: `new_page` returns once the DOM is ready, and a recording
/// started then failed with "document must be complete" while an image was
/// still loading. The start now waits for the load.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn start_waits_for_a_page_that_is_still_loading() {
    let server = HttpFixture::start(|request| async move {
        if request.target == "/slow.png" {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            return Response::html("");
        }
        Response::html("<!doctype html><title>t</title><img src=\"/slow.png\">")
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let state: String = page.eval("document.readyState").await.unwrap();
    assert_ne!(state, "complete", "the fixture must still be loading");
    let recording = page
        .start_recording(NativeRecordingOptions::default())
        .await
        .unwrap();
    recording.stop().await.unwrap();
    recording.close().await.unwrap();
    browser.close().await.unwrap();
}
