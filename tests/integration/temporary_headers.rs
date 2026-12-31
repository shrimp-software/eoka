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

/// A page with an iframe of another site. Both start a worker, and answer
/// `ask(path)` with what the document's and the worker's requests for `path`
/// carried: the extra header, a space and the user agent.
async fn family() -> HttpFixture {
    HttpFixture::start(|request| async move {
        const SCRIPT: &str = "<script>const worker = new Worker('/worker.js');\
            const ask = async path => [await (await fetch(path)).text(), await new Promise(done => {\
            worker.onmessage = e => done(e.data); worker.postMessage(path); })]</script>";
        let header = request.headers.get("x-extra").map_or("absent", |v| v);
        let host = &request.headers["host"];
        let echo = format!("{header} {}", request.headers["user-agent"]);
        let frame = format!(
            "<iframe src='http://b.test:{}/frame'></iframe>",
            host.rsplit(':').next().unwrap()
        );
        match request.target.as_str() {
            "/page" => Response::html(&format!("<p>{echo}</p>{SCRIPT}{frame}")),
            "/frame" => Response::html(&format!("<p>{echo}</p>{SCRIPT}")),
            "/worker.js" => {
                let mut script = Response::html(
                    "onmessage = async e => postMessage(await (await fetch(e.data)).text())",
                );
                script.headers = vec![("Content-Type".into(), "text/javascript".into())];
                script
            }
            _ => Response::html(&echo),
        }
    })
    .await
}

/// Waits for the iframe, which a navigation does not wait for.
async fn frame_loaded(page: &eoka::Page) {
    let loaded = "document.readyState == 'complete' && !!document.querySelector('p')";
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let frame = || eoka::Frame::element("iframe");
    while !matches!(page.eval::<bool>(loaded).frame(frame()).await, Ok(true)) {
        assert!(std::time::Instant::now() < deadline, "no iframe");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Evaluates among the iframe's own scripts, where `Eval::frame` does not run.
async fn in_iframe(page: &eoka::Page, expression: &str) -> serde_json::Value {
    let frames = page.frames().await.unwrap();
    let frame = frames.iter().find(|frame| frame.is_out_of_process());
    let evaluate = serde_json::json!({
        "expression": expression, "awaitPromise": true, "returnByValue": true,
    });
    let answer: serde_json::Value = frame
        .unwrap()
        .session()
        .send("Runtime.evaluate", &evaluate)
        .await
        .unwrap();
    answer["result"]["value"].clone()
}

/// What the page, its worker, its iframe and that one's worker send.
async fn sent(page: &eoka::Page) -> Vec<String> {
    frame_loaded(page).await;
    let mut sent: Vec<String> = page.eval("ask('/ask')").await.unwrap();
    let inner = in_iframe(page, "ask('/ask')").await;
    let inner: Vec<String> = serde_json::from_value(inner).unwrap();
    sent.extend(inner);
    sent
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn headers_and_user_agent_reach_iframes_of_other_sites_and_workers() {
    let fixture = family().await;
    let url = format!("http://a.test:{}/page", fixture.port());
    for browser in support::site_isolated_modes() {
        let browser = browser.await.unwrap();
        // Set before there is an iframe or a worker, and after.
        for early in [true, false] {
            let page = browser.new_blank_page().await.unwrap();
            let set = async |value: &str| {
                let headers = [("X-Extra".into(), value.into())].into();
                page.set_extra_headers(headers).await.unwrap();
                let agent = format!("Agent/{value}");
                page.set_user_agent(&agent).await.unwrap();
            };
            if early {
                set("first").await;
            }
            page.goto(&url).await.unwrap();
            if early {
                assert_eq!(sent(&page).await, ["first Agent/first"; 4]);
            } else {
                sent(&page).await;
            }
            set("second").await;
            assert_eq!(sent(&page).await, ["second Agent/second"; 4]);
            page.goto(&url).await.unwrap();
            assert_eq!(sent(&page).await, ["second Agent/second"; 4]);
            page.set_extra_headers([].into()).await.unwrap();
            assert_eq!(sent(&page).await, ["absent Agent/second"; 4]);
        }
        browser.close().await.unwrap();
    }
}

/// A navigation's own headers may hold a secret for its site. They end the
/// page's earlier ones, also for its iframes and workers.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn headers_of_one_navigation_stay_with_the_page() {
    let fixture = family().await;
    let url = format!("http://a.test:{}/page", fixture.port());
    for browser in support::site_isolated_modes() {
        let browser = browser.await.unwrap();
        let page = browser.new_page(&url).await.unwrap();
        let lasting = [("X-Extra".into(), "lasting".into())].into();
        page.set_extra_headers(lasting).await.unwrap();
        page.goto(&url)
            .headers([("X-Extra", "secret")])
            .await
            .unwrap();
        assert!(page.text().await.unwrap().starts_with("secret "));
        for request in sent(&page).await {
            assert!(request.starts_with("absent "), "{request}");
        }
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn scripts_are_off_in_iframes_of_other_sites_too() {
    let fixture = family().await;
    let url = format!("http://a.test:{}/page", fixture.port());
    for browser in support::site_isolated_modes() {
        let browser = browser.await.unwrap();
        let page = browser.new_blank_page().await.unwrap();
        page.set_javascript_enabled(false).await.unwrap();
        page.goto(&url).await.unwrap();
        frame_loaded(&page).await;
        let on: bool = page.eval("typeof ask == 'function'").await.unwrap();
        let below = in_iframe(&page, "typeof ask == 'function'").await;
        assert!(!on && below == false, "{on} {below}");
        page.set_javascript_enabled(true).await.unwrap();
        page.goto(&url).await.unwrap();
        assert_eq!(sent(&page).await.len(), 4);
        browser.close().await.unwrap();
    }
}

/// Once Chrome attaches to iframes and workers, it holds each new one until eoka
/// lets it go. A caller that gives up halfway must not leave them held.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn workers_run_after_set_extra_headers_was_given_up() {
    let fixture = family().await;
    let url = format!("http://a.test:{}/frame", fixture.port());
    let [_, plain] = support::site_isolated_modes();
    let browser = plain.await.unwrap();
    for polls in 1.. {
        let page = browser.new_page("about:blank").await.unwrap();
        let headers = [("X-Extra".into(), "given up".into())].into();
        let mut set = Box::pin(page.set_extra_headers(headers));
        let mut left = polls;
        let finished = std::future::poll_fn(|context| {
            left -= 1;
            match std::future::Future::poll(set.as_mut(), context) {
                std::task::Poll::Pending if left > 0 => std::task::Poll::Pending,
                poll => std::task::Poll::Ready(poll.is_ready()),
            }
        })
        .await;
        drop(set);
        page.goto(&url).await.unwrap();
        let answers = page.eval::<Vec<String>>("ask('/ask')");
        let answers = tokio::time::timeout(Duration::from_secs(10), answers).await;
        assert!(answers.is_ok(), "given up after {polls} polls: {answers:?}");
        browser.close_tab(page.target_id()).await.unwrap();
        if finished {
            break;
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_iframe_that_hangs_holds_up_one_setting_only() {
    let fixture = family().await;
    let url = format!("http://a.test:{}/page", fixture.port());
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&url).await.unwrap();
    sent(&page).await;
    let hang = "setTimeout(() => { const end = Date.now() + 20000; while (Date.now() < end); }); 1";
    in_iframe(&page, hang).await;
    let started = std::time::Instant::now();
    for round in 0..8 {
        let headers = [("X-Extra".into(), round.to_string())].into();
        page.set_extra_headers(headers).await.unwrap();
    }
    // The iframe is waited for once, 2 s; eight times would be 16.
    let took = started.elapsed();
    assert!(took < Duration::from_secs(10), "{took:?}");
    let answers: Vec<String> = page.eval("ask('/ask')").await.unwrap();
    assert!(answers.iter().all(|a| a.starts_with("7 ")), "{answers:?}");
    browser.close().await.unwrap();
}
