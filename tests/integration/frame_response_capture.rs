use crate::support::{self, HttpFixture, Response};
use eoka::{Browser, Frame, FrameId, FrameResponseCaptureOptions, Page};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, Semaphore};

const PAYLOAD: &[u8] = b"{\"cookie\":\"private-fixture-cookie\",\"success\":true}";
const BINARY: &[u8] = &[0, 255, 1, 13, 10, 128, 192];

struct Fixture {
    server: HttpFixture,
    slow_started: Arc<Notify>,
    release: Arc<Semaphore>,
}

impl Fixture {
    async fn start(isolated: bool) -> Self {
        let slow_started = Arc::new(Notify::new());
        let release = Arc::new(Semaphore::new(0));
        let (started, gate) = (slow_started.clone(), release.clone());
        let mut server = HttpFixture::start(move |request| {
            let (started, gate) = (started.clone(), gate.clone());
            async move {
                let path = request.target.as_str();
                if path.starts_with("/data") || path == "/slow" {
                    let (content_type, payload) = if path.starts_with("/data-binary") {
                        ("application/octet-stream", BINARY)
                    } else {
                        ("application/json", PAYLOAD)
                    };
                    let slow = path == "/slow";
                    if slow {
                        started.notify_one();
                    }
                    return Response {
                        status: "200 OK",
                        headers: vec![
                            ("Content-Type".into(), content_type.into()),
                            ("Set-Cookie".into(), "hidden=header-secret".into()),
                        ],
                        body: payload.to_vec(),
                        body_gate: slow.then_some(gate),
                    };
                }
                let port = request.headers["host"].rsplit(':').next().unwrap();
                if path.starts_with("/inner") || path == "/sibling" {
                    Response::html(
                        r#"<button onclick="fetch(this.dataset.path || '/data?token=query-secret').then(r=>r.arrayBuffer()).then(b=>parent.postMessage({bytes:Array.from(new Uint8Array(b)),remove:!document.body.hasAttribute('keep')},'*'))">fetch</button>"#,
                    )
                } else if path == "/outer" {
                    let host = if isolated { "child.test" } else { "app.test" };
                    Response::html(&format!(
                        r#"<iframe src="http://{host}:{port}/inner"></iframe><iframe src="http://{host}:{port}/sibling"></iframe><script>onmessage=e=>parent.postMessage(e.data,'*')</script>"#
                    ))
                } else {
                    let host = if isolated { "auth.test" } else { "app.test" };
                    Response::html(&format!(
                        r#"<iframe src="http://{host}:{port}/outer"></iframe><script>onmessage=e=>{{document.body.dataset.bytes=JSON.stringify(e.data.bytes);if(e.data.remove)document.querySelector('iframe').remove()}}</script>"#
                    ))
                }
            }
        })
        .await;
        server.url = format!("http://app.test:{}/", server.port());
        Self {
            server,
            slow_started,
            release,
        }
    }
}

async fn open(fixture: &Fixture) -> (Browser, Page, FrameId) {
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&fixture.server.url).await.unwrap();
    let id = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(frame) = page
                .frames()
                .await
                .unwrap()
                .into_iter()
                .find(|f| f.info.url.ends_with("/inner"))
            {
                // The frame is listed at commit, before its button is parsed.
                let ready = page
                    .eval::<bool>("!!document.querySelector('button')")
                    .frame(Frame::Id(frame.info.id.clone()))
                    .await;
                if matches!(ready, Ok(true)) {
                    break frame.info.id;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    (browser, page, id)
}

async fn received(page: &Page) {
    received_bytes(page, PAYLOAD).await;
}

async fn received_bytes(page: &Page, expected: &[u8]) {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let value: String = page
                .eval("document.body.dataset.bytes || ''")
                .no_await()
                .await
                .unwrap();
            if !value.is_empty() {
                let bytes: Vec<u8> = serde_json::from_str(&value).unwrap();
                assert_eq!(
                    bytes, expected,
                    "capture must not change the delivered response"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("request must not remain paused");
}

fn options() -> FrameResponseCaptureOptions {
    let mut options = FrameResponseCaptureOptions::default();
    options.capture_bodies = true;
    options.url_patterns = vec!["*/data*".into(), "*/slow".into()];
    options
}

#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn response_survives_immediate_nested_frame_removal() {
    for (isolated, binary) in [(false, false), (false, true), (true, false), (true, true)] {
        let fixture = Fixture::start(isolated).await;
        let (browser, page, id) = open(&fixture).await;
        let capture = page.capture_frame_responses(&id, options()).await.unwrap();
        if binary {
            page.eval::<bool>(
                "(document.querySelector('button').dataset.path='/data-binary',true)",
            )
            .frame(Frame::Id(id.clone()))
            .await
            .unwrap();
        }
        page.eval::<bool>("(document.querySelector('button').click(),true)")
            .frame(Frame::Id(id.clone()))
            .await
            .unwrap();
        let expected = if binary { BINARY } else { PAYLOAD };
        received_bytes(&page, expected).await;
        let report = capture.stop().await;
        assert_eq!(report.responses.len(), 1, "{report:?}");
        assert_eq!(report.responses[0].body.as_deref(), Some(expected));
        assert_eq!(report.responses[0].status, Some(200));
        assert_eq!(report.dropped_events + report.dropped_responses, 0);
        let debug = format!("{report:?}");
        for secret in ["private-fixture-cookie", "header-secret", "query-secret"] {
            assert!(!debug.contains(secret));
        }
        assert!(!page.frames().await.unwrap().iter().any(|f| f.info.id == id));
        assert!(page.capture_frame_responses(&id, options()).await.is_err());
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn limits_scope_and_metadata_only_are_explicit() {
    let fixture = Fixture::start(false).await;
    let (browser, page, id) = open(&fixture).await;
    let other = browser.new_page("about:blank").await.unwrap();
    let other_id = other.frames().await.unwrap()[0].info.id.clone();
    assert!(page
        .capture_frame_responses(&other_id, options())
        .await
        .is_err());
    for body_limit in [None, Some(4), Some(PAYLOAD.len())] {
        let mut opts = options();
        opts.capture_bodies = body_limit.is_some();
        opts.max_body_bytes = body_limit.unwrap_or_default();
        opts.max_total_body_bytes = body_limit.unwrap_or_default();
        opts.max_responses = 2;
        let capture = page.capture_frame_responses(&id, opts).await.unwrap();
        let sibling = page
            .frames()
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.info.url.ends_with("/sibling"))
            .unwrap();
        page.eval::<bool>(
            "(document.body.setAttribute('keep',''),document.querySelector('button').click(),true)",
        )
        .frame(Frame::Id(sibling.info.id.clone()))
        .await
        .unwrap();
        received(&page).await;
        for _ in 0..3 {
            page.eval("delete document.body.dataset.bytes")
                .no_await()
                .discard()
                .await
                .unwrap();
            page.eval::<bool>("(document.body.setAttribute('keep',''),document.querySelector('button').click(),true)").frame(Frame::Id(id.clone())).await.unwrap();
            received(&page).await;
        }
        let report = capture.stop().await;
        assert_eq!(report.responses.len(), 2, "{report:?}");
        assert_eq!(report.dropped_responses, 1);
        assert_eq!(report.dropped_events, 0);
        assert_eq!(report.responses[0].body_truncated, body_limit == Some(4));
        if body_limit == Some(PAYLOAD.len()) {
            assert_eq!(report.responses[0].body.as_deref(), Some(PAYLOAD));
            assert!(report.responses[1].body_truncated);
        } else {
            assert!(report.responses.iter().all(|r| r.body.is_none()));
        }
        page.eval("delete document.body.dataset.bytes")
            .no_await()
            .discard()
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

// Bodies were read one at a time, so an endless one held up every response
// after it for five seconds.
#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn an_endless_body_does_not_hold_up_other_responses() {
    let fixture = Fixture::start(false).await;
    let (browser, page, id) = open(&fixture).await;
    let mut opts = options();
    opts.max_responses = 3;
    opts.max_total_body_bytes = PAYLOAD.len() + 4;
    let capture = page.capture_frame_responses(&id, opts).await.unwrap();
    let in_frame = |script: &'static str| page.eval::<Value>(script).frame(Frame::Id(id.clone()));
    in_frame("(window.slow=fetch('/slow').then(r=>r.text()),null)")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while capture.snapshot().in_flight == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    in_frame(
        "(async()=>{for(let i=0;i<3;i++)await (await fetch('/data?'+i)).text();return null})()",
    )
    .await
    .unwrap();
    let report = capture.snapshot();
    assert_eq!(report.in_flight, 1, "{report:?}");
    // The endless response counts towards the three records.
    assert_eq!(report.responses.len(), 2, "{report:?}");
    assert_eq!(report.dropped_responses, 1);
    assert_eq!(report.responses[0].body.as_deref(), Some(PAYLOAD));
    fixture.release.add_permits(1);
    let slow = in_frame("slow").await.unwrap();
    assert_eq!(slow.as_str().unwrap().as_bytes(), PAYLOAD);
    let report = capture.stop().await;
    assert_eq!(report.responses.len(), 3, "{report:?}");
    let kept = |response: &eoka::CapturedFrameResponse| response.body.as_ref().map_or(0, Vec::len);
    assert_eq!(
        report.responses.iter().map(kept).sum::<usize>(),
        PAYLOAD.len() + 4,
        "the total limit holds across bodies read together"
    );
    assert_eq!(report.continuation_errors, 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn cancellation_releases_paused_responses_and_sessions() {
    let fixture = Fixture::start(true).await;
    let (browser, page, id) = open(&fixture).await;
    let capture = page.capture_frame_responses(&id, options()).await.unwrap();
    page.eval::<bool>("(document.querySelector('button').dataset.path='/slow',document.querySelector('button').click(),true)").frame(Frame::Id(id.clone())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), fixture.slow_started.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while capture.snapshot().in_flight == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut events = page.session().transport().subscribe();
    drop(capture);
    fixture.release.add_permits(1);
    received(&page).await;
    let mut detached = false;
    while let Ok(event) = events.try_recv() {
        let eoka::cdp::CdpEvent { method, .. } = &*event;
        if method == "Target.detachedFromTarget" {
            detached = true;
        }
    }
    assert!(detached, "capture teardown must detach its session");
    let _: Value = page.eval("1").no_await().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn allowlisted_headers_are_captured_without_debug_leakage() {
    let fixture = Fixture::start(false).await;
    let (browser, page, id) = open(&fixture).await;
    page.eval("document.cookie='datadome=request-secret; path=/'")
        .no_await()
        .discard()
        .await
        .unwrap();
    let mut opts = options();
    opts.request_headers = vec!["Cookie".into(), "User-Agent".into()];
    opts.response_headers = vec!["Set-Cookie".into(), "Content-Type".into()];
    let capture = page.capture_frame_responses(&id, opts).await.unwrap();
    page.eval::<bool>("(document.querySelector('button').click(),true)")
        .frame(Frame::Id(id.clone()))
        .await
        .unwrap();
    received(&page).await;
    let report = capture.stop().await;
    let response = &report.responses[0];
    assert_eq!(response.method, "GET");
    assert!(response
        .request_headers
        .iter()
        .any(|(name, value)| name == "cookie" && value.contains("datadome=request-secret")));
    assert!(response
        .response_headers
        .iter()
        .any(|(name, value)| name == "content-type" && value == "application/json"));
    assert!(response
        .response_headers
        .iter()
        .filter(|(name, _)| name == "set-cookie")
        .all(|(_, value)| value == "hidden=header-secret"));
    assert!(page
        .cookies()
        .await
        .unwrap()
        .iter()
        .any(|c| c.name == "hidden" && c.value == "header-secret"));
    assert!(!response.headers_truncated);
    assert!(!format!("{report:?}").contains("secret"));
    browser.close().await.unwrap();
}
