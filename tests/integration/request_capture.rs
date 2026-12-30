//! Page-scoped request capture against a local HTTP fixture.

use crate::support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eoka::RequestCaptureOptions;
use eoka::ResponseBody;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// A data: icon keeps a stray /favicon.ico request out of the capture.
const PAGE: &str = "<!doctype html><link rel=icon href=data:,><title>capture</title>";

async fn fixture() -> support::HttpFixture {
    support::HttpFixture::start(|request| async move {
        if request.target.starts_with("/api") {
            let mut response = support::Response::html(r#"{"ok":true}"#);
            response.headers = vec![("Content-Type".into(), "application/json".into())];
            response
        } else {
            support::Response::html(PAGE)
        }
    })
    .await
}

const WAIT: Duration = Duration::from_secs(5);

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn captures_requests_with_readable_bodies() {
    let server = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();

    page.eval("fetch('/api/data', {method: 'POST', body: 'payload'})")
        .discard()
        .await
        .unwrap();
    let api = capture
        .wait_for(|r| r.url.ends_with("/api/data") && r.complete, WAIT)
        .await
        .unwrap();
    assert_eq!(api.method, "POST");
    assert_eq!(api.post_data.as_deref(), Some("payload"));
    assert_eq!(api.status, Some(200));
    assert_eq!(api.mime_type.as_deref(), Some("application/json"));
    match capture.response_body(&api.request_id).await.unwrap() {
        ResponseBody::Text(body) => assert_eq!(body, r#"{"ok":true}"#),
        other => panic!("unexpected body {other:?}"),
    }

    page.goto(format!("{}next", server.url)).await.unwrap();
    let document = capture
        .wait_for(|r| r.url.ends_with("/next") && r.complete, WAIT)
        .await
        .unwrap();
    assert_eq!(document.resource_type.as_deref(), Some("Document"));
    let ids: Vec<_> = capture
        .requests()
        .into_iter()
        .map(|r| r.request_id)
        .collect();
    assert_eq!(ids.first(), Some(&api.request_id), "oldest first");

    let drained = capture.drain_completed();
    assert!(drained.iter().any(|r| r.request_id == api.request_id));
    assert!(capture.get(&api.request_id).is_none());
    assert_eq!(capture.stats().lost_events, 0);
    capture.stop().await;
    browser.close().await.unwrap();
}

/// The page's network-idle session keeps no bodies; a capture's own session
/// still does, up to Chrome's per-response limit, and the page reads them all.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn captures_large_and_streamed_bodies() {
    const LARGE: usize = 12 << 20;
    const OVER_CHROME_LIMIT: usize = 40 << 20;
    let server = support::HttpFixture::start(|request| async move {
        let mut response = support::Response::html(PAGE);
        match request.target.as_str() {
            "/large" => response.body = vec![b'a'; LARGE],
            "/evicted" => response.body = vec![b'a'; OVER_CHROME_LIMIT],
            "/streamed" => {
                response
                    .headers
                    .push(("Transfer-Encoding".into(), "chunked".into()));
                response.body = [b"5\r\nfirst\r\n".repeat(1000), b"0\r\n\r\n".to_vec()].concat();
            }
            _ => {}
        }
        response
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    for (path, length, readable) in [
        ("/streamed", 5000, true),
        ("/large", LARGE, true),
        ("/evicted", OVER_CHROME_LIMIT, false),
    ] {
        let read: usize = page
            .eval(&format!(
                "fetch('{path}').then(r => r.text()).then(t => t.length)"
            ))
            .await
            .unwrap();
        assert_eq!(read, length, "{path}");
        let request = capture
            .wait_for(|r| r.url.ends_with(path) && r.complete, WAIT)
            .await
            .unwrap();
        match capture.response_body(&request.request_id).await {
            Ok(ResponseBody::Text(body)) => {
                assert!(readable, "{path}");
                assert_eq!(body.len(), length, "{path}");
            }
            Err(error) => assert!(!readable, "{path}: {error}"),
            other => panic!("unexpected body {other:?}"),
        }
    }
    page.wait_until(eoka::Expectation::network_idle(Duration::from_millis(50)))
        .timeout(WAIT)
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// Another page's traffic shares the transport but must not be recorded.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn capture_ignores_other_pages() {
    let server = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let other = browser.new_page(&server.url).await.unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    let other_capture = other
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();

    other.eval("fetch('/api/other')").discard().await.unwrap();
    other_capture
        .wait_for(|r| r.url.ends_with("/api/other") && r.complete, WAIT)
        .await
        .unwrap();
    page.eval("fetch('/api/mine')").discard().await.unwrap();
    capture
        .wait_for(|r| r.url.ends_with("/api/mine") && r.complete, WAIT)
        .await
        .unwrap();
    assert!(capture
        .requests()
        .iter()
        .all(|r| !r.url.ends_with("/api/other")));
    browser.close().await.unwrap();
}

/// The bound evicts the oldest entry, and completed entries count against it.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn capture_evicts_oldest_requests_first() {
    let server = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default().max_requests(2))
        .await
        .unwrap();
    for i in 0..4 {
        page.eval(&format!("fetch('/api/{i}')"))
            .discard()
            .await
            .unwrap();
        capture
            .wait_for(
                |r| r.url.ends_with(&format!("/api/{i}")) && r.complete,
                WAIT,
            )
            .await
            .unwrap();
    }
    let urls: Vec<_> = capture.requests().into_iter().map(|r| r.url).collect();
    assert_eq!(urls.len(), 2, "{urls:?}");
    assert!(
        urls[0].ends_with("/api/2") && urls[1].ends_with("/api/3"),
        "{urls:?}"
    );
    assert_eq!(capture.stats().evicted, 2);
    browser.close().await.unwrap();
}

/// Stopping or dropping a capture leaves Network enabled: bodies stay
/// readable and another capture keeps receiving events.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn stopping_a_capture_keeps_the_network_domain() {
    let server = fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let first = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    let second = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    page.eval("fetch('/api/once')").discard().await.unwrap();
    let request = first
        .wait_for(|r| r.url.ends_with("/api/once") && r.complete, WAIT)
        .await
        .unwrap();
    let retained = first.stop().await;
    assert!(retained.iter().any(|r| r.request_id == request.request_id));
    assert!(second.response_body(&request.request_id).await.is_ok());

    page.eval("fetch('/api/after')").discard().await.unwrap();
    second
        .wait_for(|r| r.url.ends_with("/api/after") && r.complete, WAIT)
        .await
        .unwrap();
    drop(second);

    // A capture started later reads bodies of requests it never saw.
    let third = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    assert!(third.response_body(&request.request_id).await.is_ok());

    // Explicitly disabling Network is what discards bodies.
    support::set_network_domain(&page, false).await;
    assert!(third.response_body(&request.request_id).await.is_err());
    browser.close().await.unwrap();
}

/// Regression guard: a capture must not send Network.disable, which also
/// drops headers set with `set_extra_headers`.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn stopping_a_capture_keeps_extra_headers() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let server = support::HttpFixture::start(move |request| {
        record
            .lock()
            .unwrap()
            .push(request.headers.get("x-probe").cloned());
        async { support::Response::html(PAGE) }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.set_extra_headers([("X-Probe".to_string(), "1".to_string())].into())
        .await
        .unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    capture.stop().await;
    seen.lock().unwrap().clear();
    page.goto(format!("{}after", server.url)).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().first().cloned().flatten().as_deref(),
        Some("1")
    );

    // Documented: an explicit disable drops them.
    support::set_network_domain(&page, false).await;
    seen.lock().unwrap().clear();
    page.goto(format!("{}again", server.url)).await.unwrap();
    assert_eq!(seen.lock().unwrap().first().cloned().flatten(), None);
    browser.close().await.unwrap();
}

/// Loads `count` bodies of 256 KiB and returns the id of the last request, or
/// `None` if the page's session no longer reports any.
async fn load(page: &eoka::Page, count: usize) -> Option<eoka::RequestId> {
    let mut events = page.session().transport().subscribe();
    load_unseen(page, count).await;
    // Chrome reports a request before the script that waits for it ends.
    let last = format!("/big?{}", count - 1);
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| event.method == "Network.requestWillBeSent")
        .find(|event| {
            let url = event.params["request"]["url"].as_str();
            url.is_some_and(|url| url.ends_with(&last))
        })
        .map(|event| event.params["requestId"].as_str().unwrap().into())
}

async fn kept(page: &eoka::Page, request: &eoka::RequestId) -> bool {
    let session = page.session();
    let params = serde_json::json!({ "requestId": request });
    session
        .send::<_, serde_json::Value>("Network.getResponseBody", &params)
        .await
        .is_ok()
}

async fn big_fixture() -> support::HttpFixture {
    support::HttpFixture::start(|request| async move {
        let probe = request.headers.get("x-probe").cloned().unwrap_or_default();
        match request.target.as_str() {
            "/headers" => support::Response::html(&probe),
            target if target.starts_with("/big") => support::Response::html(&"a".repeat(256 << 10)),
            _ => support::Response::html(PAGE),
        }
    })
    .await
}

const PROBE: &str = "fetch('/headers').then(r => r.text())";

/// Loads until Chrome no longer keeps what the page loads.
async fn bodies_end(page: &eoka::Page) {
    for _ in 0..20 {
        match load(page, 6).await {
            Some(request) if kept(page, &request).await => {}
            _ => return,
        }
    }
    panic!("Chrome still keeps the page's bodies");
}

/// [`load`] without a look at the events: whoever subscribes to them keeps them
/// coming.
async fn load_unseen(page: &eoka::Page, count: usize) {
    let script =
        format!("(async()=>{{for(let i=0;i<{count};i++)try{{await(await fetch('/big?'+i)).text()}}catch(e){{throw Error(`${{i}} of {count}: ${{e}}`)}}}})()");
    page.eval(&script).discard().await.unwrap();
}

/// Regression: Chrome went on keeping every body, up to 200 MB a tab, and
/// reporting every request and socket message, after a capture had ended.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_finished_capture_stops_costing() {
    let server = big_fixture().await;
    let options = RequestCaptureOptions::default;
    for headers in [false, true] {
        let browser = support::browser().await;
        let page = browser.new_page(&server.url).await.unwrap();
        let first = page.capture_requests(options()).await.unwrap();
        let second = page.capture_requests(options()).await.unwrap();
        if headers {
            let probe = [("X-Probe".to_string(), "1".to_string())];
            page.set_extra_headers(probe.into()).await.unwrap();
        }
        first.stop().await;
        // Another capture still reads them.
        load_unseen(&page, 72).await;
        let last = |r: &eoka::CapturedRequest| r.complete && r.url.ends_with("/big?71");
        let request = second.wait_for(last, WAIT).await.unwrap().request_id;
        second.stop().await;

        // So does a later one, a good while after.
        load_unseen(&page, 32).await;
        let third = page.capture_requests(options()).await.unwrap();
        assert!(third.response_body(&request).await.is_ok());
        third.stop().await;

        load_unseen(&page, 72).await;
        // What asked for them to be dropped may still be on its way.
        tokio::time::timeout(WAIT, async {
            while kept(&page, &request).await {
                load_unseen(&page, 1).await;
            }
        })
        .await
        .expect("Chrome still keeps the page's bodies");
        // Only now: what listens to the events keeps them.
        assert_eq!(load(&page, 1).await.is_some(), headers);
        let probe = page.eval::<String>(PROBE).await.unwrap();
        assert_eq!(probe, if headers { "1" } else { "" });

        // A new capture has all of it again.
        let fourth = page.capture_requests(options()).await.unwrap();
        load_unseen(&page, 72).await;
        let request = fourth.wait_for(last, WAIT).await.unwrap().request_id;
        assert!(fourth.response_body(&request).await.is_ok());
        browser.close().await.unwrap();
    }
}

/// Regression: code that listens to all events, and saw the page's requests
/// because a capture had turned them on, stopped seeing them some time after.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_finished_capture_leaves_events_to_who_listens() {
    let server = big_fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let options = RequestCaptureOptions::default();
    let capture = page.capture_requests(options).await.unwrap();
    load(&page, 1).await.unwrap();
    capture.stop().await;
    bodies_end(&page).await;
    let request = load(&page, 1).await.expect("requests are still reported");
    assert!(!kept(&page, &request).await);
    browser.close().await.unwrap();
}

struct Refuse;

impl eoka::DispatchObserver for Refuse {
    fn before_dispatch(&self, _: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        Box::pin(async { Err("refused".into()) })
    }
}

/// What else uses the Network domain keeps it: extra headers, whose bodies
/// nobody reads, and a caller's own `Network.enable`.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_finished_capture_leaves_other_uses_alone() {
    let server = big_fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let headers = || [("X-Probe".to_string(), "1".to_string())].into();
    page.set_extra_headers(headers()).await.unwrap();
    let request = load(&page, 1).await.unwrap();
    assert!(!kept(&page, &request).await, "headers need no bodies");
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    page.set_extra_headers(headers()).await.unwrap();
    let request = load(&page, 1).await.unwrap();
    assert!(capture.response_body(&request).await.is_ok());
    capture.stop().await;
    bodies_end(&page).await;
    assert_eq!(page.eval::<String>(PROBE).await.unwrap(), "1");

    // Regression: after headers that were never sent, the next
    // `Network.enable` counted as eoka's own.
    let mut options = eoka::ActionOptions::default();
    options.observer = Some(Arc::new(Refuse));
    let refused = page.goto(&server.url).headers(headers()).options(options);
    assert!(refused.await.is_err());
    // Unlike eoka's own: the caller wants whole POST bodies.
    let _: serde_json::Value = page
        .session()
        .send("Network.enable", &serde_json::json!({}))
        .await
        .unwrap();
    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    capture.stop().await;
    page.set_extra_headers(headers()).await.unwrap();
    load(&page, 72).await;
    let request = load(&page, 12).await.unwrap();
    assert!(kept(&page, &request).await, "the caller's own bodies");
    browser.close().await.unwrap();
}

/// Relay `DevTools` connections to `chrome`, counting the bytes Chrome sends.
async fn counting_relay(chrome: String) -> (u16, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&received);
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let chrome = tokio::net::TcpStream::connect(&chrome).await.unwrap();
            let (mut from_client, mut to_client) = client.into_split();
            let (mut from_chrome, mut to_chrome) = chrome.into_split();
            tokio::spawn(async move { tokio::io::copy(&mut from_client, &mut to_chrome).await });
            let count = Arc::clone(&count);
            tokio::spawn(async move {
                let mut buffer = vec![0; 65536];
                while let Ok(read @ 1..) = from_chrome.read(&mut buffer).await {
                    count.fetch_add(read, Ordering::Relaxed);
                    if to_client.write_all(&buffer[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (port, received)
}

/// Chrome sends a POST body to every session with Network enabled, up to the
/// limit that session asked for. Nothing eoka turns on may ask for all of it.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn uploads_are_not_sent_back_over_devtools() {
    const SIZE: usize = 1 << 20;
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(&if request.target == "/up" {
            request.body.len().to_string()
        } else {
            format!("{PAGE}<iframe srcdoc=frame></iframe>")
        })
    })
    .await;
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let (port, received) = counting_relay(address.to_owned()).await;
    let browser = eoka::Browser::connect(port).await.unwrap();
    let page = browser.new_page(&server.url).await.unwrap();

    let upload = async |body: &str, window: &str, setup: &str| {
        let before = received.load(Ordering::Relaxed);
        let sent: String = page
            .eval(&format!(
                "{window}.fetch('{}up', {{method: 'POST', body: {body}}}).then(r => r.text())",
                server.url
            ))
            .await
            .unwrap();
        assert_eq!(sent, SIZE.to_string());
        let echoed = received.load(Ordering::Relaxed) - before;
        assert!(echoed < SIZE / 8, "{body}, {setup}: {echoed} bytes");
    };
    let bodies = [
        format!("'a'.repeat({SIZE})"),
        format!("new Uint8Array({SIZE}).fill(200)"),
    ];
    for body in &bodies {
        upload(body, "window", "plain page").await;
    }
    page.set_extra_headers(std::collections::HashMap::from([(
        "X-Test".to_owned(),
        "1".to_owned(),
    )]))
    .await
    .unwrap();
    upload(&bodies[0], "window", "extra headers").await;

    let capture = page
        .capture_requests(RequestCaptureOptions::default())
        .await
        .unwrap();
    for body in &bodies {
        upload(body, "window", "request capture").await;
    }
    upload(&bodies[0], "frames[0]", "iframe").await;

    // The limit that keeps uploads out leaves the capture its small bodies.
    page.eval("fetch('/up', {method: 'POST', body: 'payload'})")
        .discard()
        .await
        .unwrap();
    let small = capture
        .wait_for(|r| r.post_data.is_some() && r.complete, WAIT)
        .await
        .unwrap();
    assert_eq!(small.post_data.as_deref(), Some("payload"));
    capture.stop().await;
    browser.close().await.unwrap();
    owner.close().await.unwrap();
}
