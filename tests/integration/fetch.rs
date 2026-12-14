//! `Browser::fetch` sends from hidden origin tabs without loading the site;
//! `Page::fetch` runs where page scripts cannot see it.

use crate::support;
use eoka::{FetchRequest, SessionCookie};
use std::sync::{Arc, Mutex};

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
    let browser = support::browser_with(|c| {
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
