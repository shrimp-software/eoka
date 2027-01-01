//! `Browser::fetch` sends from hidden origin tabs without loading the site;
//! `Page::fetch` runs where page scripts cannot see it.

use crate::support;
use eoka::{FetchRequest, SessionCookie};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<support::Request>>>;

const SERVICE_WORKER: &str = "self.addEventListener('install',()=>self.skipWaiting());\
    self.addEventListener('fetch',e=>{if(e.request.url.endsWith('/api'))e.respondWith(new Response('from the worker'))});";
const REGISTER: &str =
    "<!doctype html><link rel=icon href=data:,><p id=state></p><script>navigator.serviceWorker.register('/sw.js')\
    .then(()=>navigator.serviceWorker.ready).then(()=>{state.textContent='ready'},e=>{state.textContent=e.message.split('): ').pop()})</script>";

/// Echoes the request's cookie, sets one on `/set`, allows CORS from
/// `cors_origin` on `/api`, and records every request.
async fn server(seen: Seen) -> support::HttpFixture {
    support::HttpFixture::start(move |request| {
        seen.lock().unwrap().push(request.clone());
        async move {
            let text = |body: String, extra: Vec<(String, String)>| {
                let mut headers = vec![("Content-Type".into(), "text/plain".into())];
                headers.extend(extra);
                support::Response {
                    status: "200 OK",
                    headers,
                    body: body.into_bytes(),
                    body_gate: None,
                }
            };
            let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
            match request.target.as_str() {
                "/set" => text(
                    String::new(),
                    vec![("Set-Cookie".into(), "clearance=ok; Path=/".into())],
                ),
                "/sw.js" => support::Response {
                    headers: vec![("Content-Type".into(), "text/javascript".into())],
                    ..text(SERVICE_WORKER.into(), vec![])
                },
                "/register" => support::Response::html(REGISTER),
                "/cors" => {
                    let origin = request.headers.get("origin").cloned().unwrap_or_default();
                    text(
                        cookie,
                        vec![
                            ("Access-Control-Allow-Origin".into(), origin),
                            ("Access-Control-Allow-Credentials".into(), "true".into()),
                        ],
                    )
                }
                "/public" => text(
                    "public".into(),
                    vec![("Access-Control-Allow-Origin".into(), "*".into())],
                ),
                path if path.starts_with("/api") => text(cookie, vec![]),
                _ => support::Response::html(
                    "<!doctype html><link rel=icon href=data:,><title>site</title>",
                ),
            }
        }
    })
    .await
}

fn requests_to(seen: &Seen, path: &str) -> Vec<support::Request> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|request| request.target == path)
        .cloned()
        .collect()
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn browser_fetch_sends_with_cookies_and_never_loads_the_site() {
    let seen = Seen::default();
    let server = server(seen.clone()).await;
    let browser = support::browser().await;
    let base = server.url.trim_end_matches('/').to_owned();
    let page = browser.new_page(&server.url).await.unwrap();
    page.set_cookies([SessionCookie::new("sid", "abc", "")])
        .await
        .unwrap();
    let tabs = browser.tabs().await.unwrap().len();
    seen.lock().unwrap().clear();

    let response = browser
        .fetch(&FetchRequest::get(format!("{base}/api/items?page=2")))
        .await
        .unwrap();
    assert_eq!((response.status, response.body.as_str()), (200, "sid=abc"));
    let sent = requests_to(&seen, "/api/items?page=2");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].headers["sec-fetch-site"], "same-origin");
    assert_eq!(sent[0].headers["sec-fetch-mode"], "cors");
    assert!(
        seen.lock().unwrap().len() == 1,
        "only the request reaches the site: {seen:?}"
    );

    browser
        .fetch(&FetchRequest::get(format!("{base}/set")))
        .await
        .unwrap();
    let again = browser
        .fetch(&FetchRequest::get(format!("{base}/api")))
        .await
        .unwrap();
    assert_eq!(
        again.body, "sid=abc; clearance=ok",
        "Set-Cookie lands in the jar"
    );
    assert_eq!(
        browser.tabs().await.unwrap().len(),
        tabs,
        "the shell is hidden"
    );

    let context = browser.new_context().await.unwrap();
    let separate = context
        .fetch(&FetchRequest::get(format!("{base}/api")))
        .await
        .unwrap();
    assert_eq!(separate.body, "", "a context has its own cookies");
    assert!(context.tabs().await.unwrap().is_empty());
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn browser_fetch_sends_from_the_referrers_origin() {
    let seen = Seen::default();
    let server = server(seen.clone()).await;
    // A shell's document has no IP address space, so Chrome counts it as
    // public and refuses its cross-origin requests to loopback hosts.
    let browser = support::launch(|c| {
        c.launch
            .extra_args
            .push("--disable-features=LocalNetworkAccessChecks".into());
    })
    .await;
    let port = server.port().to_owned();
    let mut request = FetchRequest::get(format!("http://localhost:{port}/cors"));
    request.referrer = Some(format!("http://127.0.0.1:{port}/app/list?q=1"));
    let response = browser.fetch(&request).await;
    let response = response.unwrap();
    assert_eq!(response.status, 200);
    let sent = requests_to(&seen, "/cors");
    assert_eq!(
        sent[0].headers["origin"],
        format!("http://127.0.0.1:{port}")
    );
    assert_eq!(
        sent[0].headers["referer"],
        format!("http://127.0.0.1:{port}/")
    );
    assert_eq!(sent[0].headers["sec-fetch-site"], "cross-site");

    request.url = format!("http://localhost:{port}/api");
    let refused = browser.fetch(&request).await.unwrap_err();
    assert!(
        refused.to_string().contains("CORS refused the response"),
        "CORS applies across origins: {refused}"
    );

    // A public API allows any origin but not credentials, which are sent
    // across origins by default.
    request.url = format!("http://localhost:{port}/public");
    let refused = browser.fetch(&request).await.unwrap_err();
    assert!(
        refused.to_string().contains("try same-origin credentials"),
        "{refused}"
    );
    request.credentials = eoka::FetchCredentials::SameOrigin;
    assert_eq!(browser.fetch(&request).await.unwrap().body, "public");

    let mut same_origin = FetchRequest::get(format!("http://127.0.0.1:{port}/api"));
    same_origin.referrer = Some(format!("http://127.0.0.1:{port}/app/list?q=1"));
    browser.fetch(&same_origin).await.unwrap();
    assert_eq!(
        requests_to(&seen, "/api").last().unwrap().headers["referer"],
        format!("http://127.0.0.1:{port}/app/list?q=1")
    );
    let relative = browser.fetch(&FetchRequest::get("/api")).await;
    assert_eq!(
        relative.unwrap_err().code(),
        eoka::ErrorCode::InvalidArgument
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn fetch_bypasses_service_workers() {
    let seen = Seen::default();
    let server = server(seen.clone()).await;
    let browser = support::browser().await;
    let base = server.url.trim_end_matches('/').to_owned();
    let page = browser.new_page(&format!("{base}/register")).await.unwrap();
    page.wait_until(eoka::Expectation::text("#state", "ready"))
        .await
        .unwrap();
    page.goto(format!("{base}/register")).await.unwrap();
    let worker: String = page
        .eval("fetch('/api').then(r => r.text())")
        .await
        .unwrap();
    assert_eq!(worker, "from the worker");

    let direct = browser
        .fetch(&FetchRequest::get(format!("{base}/api")))
        .await
        .unwrap();
    assert_eq!(direct.body, "");
    assert_eq!(requests_to(&seen, "/api").len(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn page_fetch_is_out_of_page_scripts_reach() {
    let seen = Seen::default();
    let server = server(seen.clone()).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.eval::<()>("window.fetch = () => { throw new Error('page saw it') }")
        .discard()
        .await
        .unwrap();
    let from_page = page.fetch(&FetchRequest::get("/api")).await.unwrap();
    assert_eq!(from_page.status, 200, "page scripts' fetch is not used");
    assert_eq!(requests_to(&seen, "/api").len(), 1);
    browser.close().await.unwrap();
}

/// The origins of the pages Chrome has open in `context` (the default one
/// for `None`), hidden tabs included.
async fn open_origins(transport: &eoka::cdp::Transport, context: Option<&str>) -> Vec<String> {
    let default: serde_json::Value = transport
        .send("Target.getBrowserContexts", &json!({}))
        .await
        .unwrap();
    let context = context.map_or_else(|| default["defaultBrowserContextId"].clone(), Into::into);
    let targets: serde_json::Value = transport
        .send("Target.getTargets", &json!({}))
        .await
        .unwrap();
    let targets = targets["targetInfos"].as_array().unwrap();
    targets
        .iter()
        .filter(|t| t["type"] == "page" && t["browserContextId"] == context)
        .filter_map(|t| t["url"].as_str()?.strip_prefix("http://"))
        .map(|url| url.trim_end_matches('/').to_owned())
        .collect()
}

/// Waits until `context` has at most `most` pages of a site open.
async fn wait_open(
    transport: &eoka::cdp::Transport,
    context: Option<&str>,
    most: usize,
) -> Vec<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let open = open_origins(transport, context).await;
        if open.len() <= most {
            return open;
        }
        assert!(std::time::Instant::now() < deadline, "still open: {open:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `path` at the `n`th of many sites the fixture on `port` serves.
fn at_site(port: &str, n: usize, path: &str) -> FetchRequest {
    FetchRequest::get(format!("http://s{n}.localhost:{port}{path}"))
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn browser_fetch_closes_idle_tabs_and_keeps_what_their_sites_stored() {
    let seen = Seen::default();
    let server = server(seen.clone()).await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let transport = page.session().transport();
    let context = browser.new_context().await.unwrap();
    let port = server.port();
    browser.fetch(&at_site(port, 0, "/set")).await.unwrap();
    context.fetch(&at_site(port, 0, "/api")).await.unwrap();
    let tabs = browser.tabs().await.unwrap().len();
    for n in 1..=28 {
        browser.fetch(&at_site(port, n, "/api")).await.unwrap();
        assert_eq!(
            browser.tabs().await.unwrap().len(),
            tabs,
            "a tab being closed is still hidden"
        );
    }
    let mut open = wait_open(transport, None, 16).await;
    let mut expected: Vec<String> = (13..=28)
        .map(|n| format!("s{n}.localhost:{port}"))
        .collect();
    open.sort();
    expected.sort();
    assert_eq!(open, expected, "the sites used last keep their tabs");
    assert_eq!(
        open_origins(transport, Some(context.id().as_str())).await,
        [format!("s0.localhost:{port}")],
        "a context's tabs are its own"
    );

    // A used tab moves to the back of the queue. A site returned to gets
    // room for its tab; a new one takes the place of the least recently used.
    browser.fetch(&at_site(port, 13, "/api")).await.unwrap();
    let again = browser.fetch(&at_site(port, 0, "/api")).await.unwrap();
    assert_eq!(again.body, "clearance=ok", "cookies outlive the tab");
    browser.fetch(&at_site(port, 29, "/api")).await.unwrap();
    let open = wait_open(transport, None, 17).await;
    assert!(open.contains(&format!("s13.localhost:{port}")), "{open:?}");
    assert!(!open.contains(&format!("s14.localhost:{port}")), "{open:?}");
    let requests = seen.lock().unwrap().len();
    assert_eq!(requests, 33, "only the requests reach the sites");
    context.close().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn browser_fetch_never_closes_a_tab_with_a_request_running() {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let body_gate = gate.clone();
    let seen = Seen::default();
    let log = seen.clone();
    let server = support::HttpFixture::start(move |request| {
        log.lock().unwrap().push(request.clone());
        // Headers at once, the body when the gate opens.
        let gated = (request.target == "/slow").then(|| body_gate.clone());
        async move {
            support::Response {
                status: "200 OK",
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: b"whole body".to_vec(),
                body_gate: gated,
            }
        }
    })
    .await;
    // The held requests run while 30 more tabs open.
    let browser = support::launch(|c| c.cdp_timeout = Duration::from_secs(60)).await;
    let browser = Arc::new(browser);
    let page = browser.new_blank_page().await.unwrap();
    let transport = page.session().transport();
    let port = server.port().to_owned();
    let slow = |n: usize| {
        let (browser, request) = (browser.clone(), at_site(&port, n, "/slow"));
        tokio::spawn(async move { browser.fetch(&request).await })
    };
    let streaming: Vec<_> = (0..20).map(slow).collect();
    let abandoned = slow(20);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while requests_to(&seen, "/slow").len() < 21 {
        assert!(std::time::Instant::now() < deadline, "{seen:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());

    for n in 30..40 {
        let quick = browser.fetch(&at_site(&port, n, "/api")).await.unwrap();
        assert_eq!(quick.body, "whole body");
    }
    let open = wait_open(transport, None, 21).await;
    for n in 0..21 {
        assert!(open.contains(&format!("s{n}.localhost:{port}")), "{open:?}");
    }

    gate.add_permits(21);
    for response in streaming {
        assert_eq!(response.await.unwrap().unwrap().body, "whole body");
    }
    // The abandoned request's tab stays a while: Chrome may still be sending.
    let open = wait_open(transport, None, 16).await;
    assert!(open.contains(&format!("s20.localhost:{port}")), "{open:?}");
    assert_eq!(requests_to(&seen, "/slow").len(), 21, "nothing sent twice");
    Arc::into_inner(browser).unwrap().close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn many_sites_at_once_get_their_own_answers_while_tabs_close() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(&request.headers["host"])
    })
    .await;
    let host = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let watcher = host.new_blank_page().await.unwrap();
    let transport = watcher.session().transport();
    let browser = eoka::Browser::connect(host.endpoint().unwrap())
        .await
        .unwrap();
    let port = server.port();
    // Sites return just as their idle tabs become the next to close.
    for round in 0..6 {
        let requests: Vec<_> = (0..24)
            .map(|n| at_site(port, (n * (round + 1)) % 31, "/"))
            .collect();
        let answers = futures_util::future::join_all(requests.iter().map(|r| browser.fetch(r)));
        for (request, answer) in requests.iter().zip(answers.await) {
            assert_eq!(request.url, format!("http://{}/", answer.unwrap().body));
        }
    }
    // Disconnecting at once still closes tabs whose closing had only begun.
    browser.disconnect().await.unwrap();
    wait_open(transport, None, 0).await;
    host.close().await.unwrap();
}

/// Target ids of the pages Chrome has open in its default context.
async fn open_ids(transport: &eoka::cdp::Transport) -> std::collections::BTreeSet<String> {
    let targets: serde_json::Value = transport
        .send("Target.getTargets", &json!({}))
        .await
        .unwrap();
    let targets = targets["targetInfos"].as_array().unwrap();
    let pages = targets.iter().filter(|t| t["type"] == "page");
    pages
        .map(|t| t["targetId"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn browser_fetch_going_round_many_sites_stops_reopening_tabs() {
    let server = server(Seen::default()).await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let transport = page.session().transport();
    let round = async || {
        for n in 0..24 {
            let request = at_site(server.port(), n, "/api");
            browser.fetch(&request).await.unwrap();
        }
    };
    round().await;
    wait_open(transport, None, 16).await;
    round().await;
    let kept = open_ids(transport).await;
    round().await;
    round().await;
    assert_eq!(open_ids(transport).await, kept, "every site has its tab");
    assert_eq!(open_origins(transport, None).await.len(), 24);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn requests_given_up_while_tabs_open_leave_one_tab_per_site_and_none_after() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(&request.headers["host"])
    })
    .await;
    let host = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let watcher = host.new_blank_page().await.unwrap();
    let transport = watcher.session().transport();
    let before = open_ids(transport).await;
    let port = server.port();
    for wait in [0, 5, 20, 60, 150] {
        let browser = eoka::Browser::connect(host.endpoint().unwrap())
            .await
            .unwrap();
        let requests: Vec<_> = (0..24).map(|n| at_site(port, n % 12, "/")).collect();
        let give_up = |request| {
            let wait = Duration::from_millis(wait);
            tokio::time::timeout(wait, browser.fetch(request))
        };
        futures_util::future::join_all(requests.iter().map(give_up)).await;
        if wait != 20 {
            let answers = futures_util::future::join_all(requests.iter().map(|r| browser.fetch(r)));
            for (request, answer) in requests.iter().zip(answers.await) {
                assert_eq!(request.url, format!("http://{}/", answer.unwrap().body));
            }
            let mut open = open_origins(transport, None).await;
            open.sort();
            let tabs = open.len();
            open.dedup();
            assert_eq!((tabs, open.len()), (12, 12), "{open:?}");
        }
        browser.disconnect().await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while open_ids(transport).await != before {
            let late = std::time::Instant::now() > deadline;
            assert!(!late, "a tab is left after giving up at {wait}ms");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    host.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_read_nobody_waits_for_frees_its_connection_and_a_post_still_goes_out() {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let body_gate = gate.clone();
    let seen = Seen::default();
    let log = seen.clone();
    let server = support::HttpFixture::start(move |request| {
        log.lock().unwrap().push(request.clone());
        let gated = (request.target == "/hold").then(|| body_gate.clone());
        async move {
            support::Response {
                body_gate: gated,
                ..support::Response::html("<!doctype html><link rel=icon href=data:,>answer")
            }
        }
    })
    .await;
    let browser = support::browser().await;
    let page = Arc::new(browser.new_page(&server.url).await.unwrap());
    let capture = page
        .capture_requests(eoka::RequestCaptureOptions::default())
        .await
        .unwrap();
    let send = |path: &str, method: &str| {
        let page = page.clone();
        let mut request = FetchRequest::get(format!("{}{path}", server.url));
        request.method = method.into();
        tokio::spawn(async move { page.fetch(&request).await })
    };
    // Chrome opens six connections to a site; these take them all.
    let held: Vec<_> = (0..6).map(|_| send("hold", "GET")).collect();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while requests_to(&seen, "/hold").len() < 6 {
        assert!(std::time::Instant::now() < deadline, "{seen:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let post = send("post", "POST");
    capture
        .wait_for(|r| r.url.ends_with("/post"), Duration::from_secs(20))
        .await
        .unwrap();
    assert!(requests_to(&seen, "/post").is_empty(), "no connection yet");
    post.abort();
    for request in held {
        request.abort();
    }

    // Left alone, each would hold its connection for 25s.
    let wait = Duration::from_secs(15);
    let answer = tokio::time::timeout(wait, send("next", "GET")).await;
    let answer = answer.expect("a connection is free").unwrap().unwrap();
    assert!(answer.body.ends_with("answer"));
    capture
        .wait_for(|r| r.url.ends_with("/post") && r.complete, wait)
        .await
        .unwrap();
    assert_eq!(requests_to(&seen, "/post").len(), 1);
    browser.close().await.unwrap();
}
