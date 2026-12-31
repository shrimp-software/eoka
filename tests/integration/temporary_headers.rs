use crate::support;

use std::{sync::Arc, time::Duration};
use support::{HttpFixture, Request, Response};
use tokio::sync::{mpsc, Semaphore};

/// Echoes the `x-fixture-secret` header. A `/slow` request is reported and
/// then held for a permit of the semaphore.
async fn fixture() -> (HttpFixture, mpsc::Receiver<Request>, Arc<Semaphore>) {
    let (started, requests) = mpsc::channel(32);
    let gate = Arc::new(Semaphore::new(0));
    let held = gate.clone();
    let fixture = HttpFixture::start(move |request| {
        let (started, held) = (started.clone(), held.clone());
        async move {
            if request.target.starts_with("/slow") {
                started.send(request.clone()).await.unwrap();
                held.acquire().await.unwrap().forget();
            }
            Response::html(
                request
                    .headers
                    .get("x-fixture-secret")
                    .map_or("absent", String::as_str),
            )
        }
    })
    .await;
    (fixture, requests, gate)
}

#[tokio::test]
#[ignore = "requires Chrome; local header fixture"]
async fn headers_clear_after_success_error_timeout_and_task_abort() {
    let (fixture, mut requests, gate) = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let headers = || [("X-Fixture-Secret", "fixture-only")];
    page.goto(&fixture.url).headers(headers()).await.unwrap();
    assert!(page.text().await.unwrap().contains("fixture-only"));
    assert_eq!(
        page.eval::<String>("fetch('/check').then(r=>r.text())")
            .await
            .unwrap(),
        "absent"
    );
    assert!(page
        .goto("invalid-protocol://failure")
        .headers(headers())
        .await
        .is_err());
    page.goto(&fixture.url).await.unwrap();
    assert_eq!(page.text().await.unwrap().trim(), "absent");

    for abort in [false, true] {
        let task_page = page.clone();
        let url = format!("{}slow-{abort}", fixture.url);
        let task_headers = headers();
        let task = tokio::spawn(async move {
            if abort {
                task_page.goto(&url).headers(task_headers).await.unwrap();
            } else {
                assert!(tokio::time::timeout(
                    Duration::from_millis(200),
                    task_page.goto(&url).headers(task_headers)
                )
                .await
                .is_err());
            }
        });
        let request = tokio::time::timeout(Duration::from_secs(5), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request.headers.get("x-fixture-secret").unwrap(),
            "fixture-only"
        );
        if abort {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            task.await.unwrap();
        }
        gate.add_permits(1);
        // No extra cleanup API or delay: the first command must fence restoration.
        page.goto(&fixture.url).await.unwrap();
        assert_eq!(page.text().await.unwrap().trim(), "absent");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local concurrent header fixture"]
async fn duplicate_attachments_serialize_navigation_and_header_changes() {
    let (fixture, mut requests, gate) = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let duplicate = browser.attach_page(page.target_id()).await.unwrap();
    let first = tokio::spawn({
        let page = page.clone();
        let url = format!("{}slow", fixture.url);
        async move {
            page.goto(&url)
                .headers([("X-Fixture-Secret", "temporary")])
                .await
        }
    });
    requests.recv().await.unwrap();
    let mut second = tokio::spawn({
        let url = fixture.url.clone();
        async move { duplicate.goto(&url).await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut second)
            .await
            .is_err()
    );
    gate.add_permits(1);
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(page.text().await.unwrap().trim(), "absent");
    browser.close().await.unwrap();
}

/// Chrome clears a navigation's headers only once that navigation is over, so
/// one given up on must be stopped first, however long its server stays silent.
#[tokio::test]
#[ignore = "requires Chrome; local header fixture"]
async fn a_silent_server_does_not_lock_the_tab() {
    let (fixture, _requests, _gate) = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let error = page
        .goto(format!("{}slow", fixture.url))
        .headers([("X-Fixture-Secret", "fixture-only")])
        .timeout(Duration::from_millis(500))
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout);
    for _ in 0..3 {
        page.goto(&fixture.url).await.unwrap();
        assert_eq!(page.text().await.unwrap().trim(), "absent");
    }
    browser.close().await.unwrap();
}
