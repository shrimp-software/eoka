//! Native MP4 recording in a real Chrome.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::{DialogResponse, NativeRecording, NativeRecordingOptions};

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

async fn video(recording: &NativeRecording) -> Vec<u8> {
    recording.stop().await.unwrap();
    let mut video = Vec::new();
    loop {
        let chunk = recording.read_chunk().await.unwrap();
        video.extend(chunk.data);
        if chunk.eof {
            break;
        }
    }
    recording.close().await.unwrap();
    assert_eq!(video.get(4..8), Some(b"ftyp".as_slice()), "an MP4 file");
    video
}

/// Regression: a tab that crashed lost the video, which Chrome still had.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_crash_loses_no_video() {
    let server = HttpFixture::html("<h1>recorded</h1>").await;
    let browser = support::browser().await;
    for recover in [false, true] {
        let page = browser.new_page(&server.url).await.unwrap();
        let recording = page
            .start_recording(NativeRecordingOptions::default())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(700)).await;
        page.session()
            .send::<_, serde_json::Value>(
                "Page.navigate",
                &serde_json::json!({"url": "chrome://kill"}),
            )
            .await
            .unwrap();
        // Another tab's navigation makes Chrome dispose of the dead renderer.
        let other = browser.new_page(&server.url).await.unwrap();
        if recover {
            page.goto(&server.url).await.unwrap();
        }
        video(&recording).await;
        browser.close_tab(other.target_id()).await.unwrap();
        browser.close_tab(page.target_id()).await.unwrap();
    }
    browser.close().await.unwrap();
}

/// Regression: a start behind an alert waited 10 seconds and failed, though
/// Chrome records such a page.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_page_behind_an_alert_can_be_recorded() {
    let server = HttpFixture::html("<h1>recorded</h1>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let _: i32 = page
        .eval("setTimeout(() => alert('hi'), 0); 1")
        .await
        .unwrap();
    while page.dialog().is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let recording = page
        .start_recording(NativeRecordingOptions::default())
        .await
        .unwrap();
    page.handle_dialog(DialogResponse::Accept).await.unwrap();
    video(&recording).await;
    browser.close().await.unwrap();
}
