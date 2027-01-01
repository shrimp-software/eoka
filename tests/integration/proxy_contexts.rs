//! Per-context proxies and geo identities: each context's traffic goes
//! through its own proxy with its own credentials, and its pages, iframes
//! and workers all report the context's timezone, locale and languages.

use crate::support::{self, HttpFixture, Request, Response};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::future::IntoFuture;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a document or worker reports: timezone, `Intl` locale,
/// `navigator.languages` and the January UTC offset in minutes.
const PROBE: &str = "const probe = () => JSON.stringify([\
    Intl.DateTimeFormat().resolvedOptions().timeZone,\
    Intl.DateTimeFormat().resolvedOptions().locale,\
    navigator.languages.join(','),\
    new Date(Date.UTC(2026, 0, 15)).getTimezoneOffset()]);";

/// One request a fixture saw: which fixture, the URL, `Accept-Language`
/// and `Proxy-Authorization`.
#[derive(Debug, Clone)]
struct Seen {
    fixture: &'static str,
    target: String,
    accept_language: Option<String>,
    authorization: Option<String>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// The browser-wide WebRTC policy a launch without `config.proxy` needs
/// before any context gets its own proxy.
fn keep_webrtc_behind_proxies(config: &mut eoka::BrowserConfig) {
    config
        .launch
        .extra_args
        .push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
}

fn basic(user: &str, pass: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
    )
}

/// A fixture that serves the probe site, acting as a proxy (absolute-URI
/// requests) or as the origin. With `credentials`, requests without them get
/// a 407 challenge.
async fn site(name: &'static str, credentials: Option<(&str, &str)>, log: Log) -> HttpFixture {
    let expected = credentials.map(|(user, pass)| basic(user, pass));
    HttpFixture::start(move |request: Request| {
        let log = Arc::clone(&log);
        let expected = expected.clone();
        async move {
            let authorization = request.headers.get("proxy-authorization").cloned();
            if expected.is_some() && authorization != expected {
                let mut response = Response::html("authenticate");
                response.status = "407 Proxy Authentication Required";
                response.headers.push((
                    "Proxy-Authenticate".into(),
                    "Basic realm=\"fixture\"".into(),
                ));
                return response;
            }
            log.lock().unwrap().push(Seen {
                fixture: name,
                target: request.target.clone(),
                accept_language: request.headers.get("accept-language").cloned(),
                authorization,
            });
            let path = request.target.rsplit('/').next().unwrap_or_default();
            let mut response = match path {
                "worker.js" => {
                    Response::html(&format!("{PROBE} onmessage = () => postMessage(probe());"))
                }
                "shared.js" => Response::html(&format!(
                    "{PROBE} onconnect = (event) => event.ports[0].postMessage(probe());"
                )),
                "service.js" => Response::html(&format!(
                    "{PROBE} onmessage = (event) => event.source.postMessage(probe());"
                )),
                "frame" => Response::html(&format!(
                    "<script>{PROBE} parent.postMessage(probe(), '*');</script>"
                )),
                _ => Response::html(&format!("<title>{name}</title><script>{PROBE}</script>")),
            };
            if path.ends_with(".js") {
                response.headers = vec![("Content-Type".into(), "text/javascript".into())];
            }
            response
        }
    })
    .await
}

fn proxy_server(fixture: &HttpFixture) -> String {
    fixture.url.trim_end_matches('/').to_owned()
}

/// What the page, a cross-site iframe, a dedicated worker and a shared
/// worker report, in that order. `frame_origin` serves the iframe.
async fn report(page: &eoka::Page, frame_origin: &str) -> Vec<String> {
    let script = format!(
        "(async () => {{
            const frame = new Promise((resolve) => addEventListener('message', (e) => resolve(e.data), {{ once: true }}));
            const iframe = document.createElement('iframe');
            iframe.src = {frame:?};
            document.body.append(iframe);
            const worker = new Worker('worker.js');
            const dedicated = new Promise((resolve) => {{ worker.onmessage = (e) => resolve(e.data); }});
            worker.postMessage(0);
            const shared = new SharedWorker('shared.js');
            const sharedReport = new Promise((resolve) => {{ shared.port.onmessage = (e) => resolve(e.data); }});
            return [probe(), await frame, await dedicated, await sharedReport];
        }})()",
        frame = format!("{frame_origin}frame"),
    );
    page.eval(&script).await.unwrap()
}

fn expected(timezone: &str, locale: &str, languages: &str, offset: i32) -> String {
    serde_json::to_string(&(timezone, locale, languages, offset)).unwrap()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GrantPermissions<'a> {
    permissions: [&'a str; 1],
    browser_context_id: &'a str,
}

#[derive(Deserialize)]
struct Empty {}

impl eoka::cdp::Command for GrantPermissions<'_> {
    const METHOD: &'static str = "Browser.grantPermissions";
    type Response = Empty;
}

#[tokio::test]
#[ignore = "requires Chrome; local proxies only"]
async fn contexts_use_their_own_proxy_credentials_and_identity() {
    let log: Log = Arc::default();
    let origin = site("origin", None, Arc::clone(&log)).await;
    let berlin_proxy = site(
        "berlin",
        Some(("berlin-user", "berlin-pass")),
        Arc::clone(&log),
    )
    .await;
    let tokyo_proxy = site("tokyo", None, Arc::clone(&log)).await;
    let browser = support::launch(|c| {
        keep_webrtc_behind_proxies(c);
        c.stealth_mut().unwrap().timezone = eoka::Timezone::Fixed("America/New_York".into());
    })
    .await;

    let berlin = browser
        .new_context()
        .proxy(
            eoka::Proxy::new(proxy_server(&berlin_proxy))
                .with_credentials("berlin-user", "berlin-pass")
                .with_country("DE"),
        )
        .await
        .unwrap();
    assert_eq!(berlin.timezone(), Some("Europe/Berlin"));
    assert_eq!(berlin.languages(), ["de-DE", "de"]);
    let tokyo = browser
        .new_context()
        .proxy(eoka::Proxy::new(proxy_server(&tokyo_proxy)))
        .timezone("Asia/Tokyo")
        .languages(["ja-JP", "ja"])
        .geolocation(eoka::Geolocation::new(35.68, 139.69))
        .await
        .unwrap();
    let home = browser.new_context().await.unwrap();
    assert_eq!(home.timezone(), Some("America/New_York"));

    let berlin_page = berlin.new_page("http://berlin.invalid/").await.unwrap();
    let tokyo_page = tokyo.new_page("http://tokyo.invalid/").await.unwrap();
    let home_page = home.new_page(&origin.url).await.unwrap();
    assert_eq!(berlin_page.title().await.unwrap(), "berlin");
    assert_eq!(tokyo_page.title().await.unwrap(), "tokyo");

    // Each context reports one identity everywhere: document, cross-site
    // (out-of-process) iframe, dedicated worker and shared worker. The
    // iframe's site goes through the context's proxy too.
    let berlin_report = report(&berlin_page, "http://frames-berlin.invalid/").await;
    let tokyo_report = report(&tokyo_page, "http://frames-tokyo.invalid/").await;
    let home_report = report(&home_page, &origin.url.replace("127.0.0.1", "localhost")).await;
    for (report, want) in [
        (
            &berlin_report,
            expected("Europe/Berlin", "de-DE", "de-DE,de", -60),
        ),
        (
            &tokyo_report,
            expected("Asia/Tokyo", "ja-JP", "ja-JP,ja", -540),
        ),
        (
            &home_report,
            expected("America/New_York", "en-US", "en-US,en", 300),
        ),
    ] {
        for (place, seen) in ["page", "iframe", "worker", "shared worker"]
            .iter()
            .zip(report)
        {
            assert_eq!(seen, &want, "{place}: {report:?}");
        }
    }

    // Requests went only through their context's proxy, with its
    // credentials and its Accept-Language. (Chrome's own background
    // requests, such as a CONNECT to www.google.com, are not the page's.)
    let seen: Vec<Seen> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.fixture == "origin" || request.target.contains(".invalid/"))
        .cloned()
        .collect();
    for request in &seen {
        let (fixture, language, authorization) = match request.fixture {
            "berlin" => (
                "berlin",
                "de-DE,de;q=0.9",
                Some(basic("berlin-user", "berlin-pass")),
            ),
            "tokyo" => ("tokyo", "ja-JP,ja;q=0.9", None),
            _ => ("origin", "en-US,en;q=0.9", None),
        };
        assert!(
            request.target.contains(fixture) || fixture == "origin",
            "{request:?}"
        );
        assert_eq!(request.authorization, authorization, "{request:?}");
        if !request.target.ends_with(".js") {
            assert_eq!(
                request.accept_language.as_deref(),
                Some(language),
                "{request:?}"
            );
        }
    }
    assert!(seen
        .iter()
        .any(|request| request.target == "http://frames-berlin.invalid/frame"));

    // Geolocation follows the context once the page may read it (only in a
    // secure context: loopback skips the proxy and counts as secure).
    for (context, (latitude, longitude)) in [(&berlin, (52.52, 13.40)), (&tokyo, (35.68, 139.69))] {
        let page = context.new_page(&origin.url).await.unwrap();
        // A service worker (secure contexts only) reports the context too.
        let service: String = page
            .eval(
                "(async () => {
                    const registration = await navigator.serviceWorker.register('service.js');
                    const worker = registration.installing || registration.waiting || registration.active;
                    const answer = new Promise((resolve) => navigator.serviceWorker.onmessage = (e) => resolve(e.data));
                    worker.postMessage(0);
                    return answer;
                })()",
            )
            .await
            .unwrap();
        assert_eq!(
            service,
            if latitude > 50.0 {
                expected("Europe/Berlin", "de-DE", "de-DE,de", -60)
            } else {
                expected("Asia/Tokyo", "ja-JP", "ja-JP,ja", -540)
            }
        );
        browser
            .execute(&GrantPermissions {
                permissions: ["geolocation"],
                browser_context_id: context.id().as_str(),
            })
            .await
            .unwrap();
        let position: (f64, f64) = page
            .eval(
                "new Promise((resolve, reject) => navigator.geolocation.getCurrentPosition(\
                 (p) => resolve([p.coords.latitude, p.coords.longitude]), reject))",
            )
            .await
            .unwrap();
        assert_eq!(position, (latitude, longitude));
    }

    berlin.close().await.unwrap();
    tokyo.close().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_proxy_that_cannot_be_located_fails_with_proxy_unavailable() {
    let dead = HttpFixture::start(|_| async {
        let mut response = Response::html("bad gateway");
        response.status = "502 Bad Gateway";
        response
    })
    .await;
    let browser = support::launch(keep_webrtc_behind_proxies).await;
    let error = browser
        .new_context()
        .proxy(eoka::Proxy::new(proxy_server(&dead)))
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ProxyUnavailable, "{error}");
    // Without the lookup the context opens, keeping the browser's identity.
    let context = browser
        .new_context()
        .proxy(eoka::Proxy::new(proxy_server(&dead)))
        .lookup_geo(false)
        .await
        .unwrap();
    let main = browser.new_context().await.unwrap();
    assert_eq!(context.timezone(), main.timezone());

    let error = browser.new_context().country("ZZ").await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument);
    browser.close().await.unwrap();
}

/// Regression: behind a proxy that takes connections and never answers, each
/// geo service in turn took a time limit of its own.
#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_silent_proxy_fails_both_geo_services_within_one_limit() {
    // The system takes the connections; nobody answers them.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", silent.local_addr().unwrap());
    let browser = support::launch(|config| {
        keep_webrtc_behind_proxies(config);
        config.cdp_timeout = Duration::from_secs(9);
    })
    .await;
    let opening = browser.new_context().proxy(eoka::Proxy::new(proxy)).await;
    let error = opening.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ProxyUnavailable, "{error}");
    let shared = "No geo service answered within 9s";
    assert!(error.message().contains(shared), "{error}");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local proxies only"]
async fn a_pool_rotates_a_blocked_session_onto_another_proxy() {
    let log: Log = Arc::default();
    let first = site("first", None, Arc::clone(&log)).await;
    let second = site("second", None, Arc::clone(&log)).await;
    let pool = eoka::ProxyPool::parse(&format!(
        "{} US\n{} GB",
        proxy_server(&first),
        proxy_server(&second)
    ))
    .unwrap();
    let browser = support::launch(keep_webrtc_behind_proxies).await;
    let context = browser
        .new_context()
        .proxy(pool.sticky("alice").unwrap())
        .await
        .unwrap();
    let page = context.new_page("http://shop.invalid/").await.unwrap();
    assert_eq!(page.title().await.unwrap(), "first");
    assert_eq!(context.timezone(), Some("America/New_York"));
    drop(page);
    context.close().await.unwrap();

    let context = browser
        .new_context()
        .proxy(pool.rotate("alice").unwrap())
        .await
        .unwrap();
    let page = context.new_page("http://shop.invalid/").await.unwrap();
    assert_eq!(page.title().await.unwrap(), "second");
    assert_eq!(context.timezone(), Some("Europe/London"));
    assert_eq!(pool.available(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_browser_proxy_with_a_country_sets_the_browser_identity() {
    let log: Log = Arc::default();
    let proxy = site("paris", None, Arc::clone(&log)).await;
    let browser = support::launch(|c| {
        c.proxy = Some(eoka::Proxy::new(proxy_server(&proxy)).with_country("FR"));
    })
    .await;
    let page = browser.new_page("http://paris.invalid/").await.unwrap();
    let reported: String = page.eval("probe()").await.unwrap();
    assert_eq!(reported, expected("Europe/Paris", "fr-FR", "fr-FR,fr", -60));
    browser.close().await.unwrap();
}

/// Popups get no setup from eoka's own page path: Chrome opens them. Each
/// must still report its opener's context identity, whether it keeps the
/// opener (`window.open`) or not (`target=_blank`, a new renderer), and
/// attaching to one keeps that identity.
#[tokio::test]
#[ignore = "requires Chrome; local fixture only"]
async fn popups_report_their_contexts_identity() {
    let opener = format!(
        "<script>{PROBE} const report = () => JSON.stringify([probe(), navigator.hardwareConcurrency]);</script>\
         <a id=blank target=_blank href=popup>new tab</a>\
         <button id=open onclick=\"window.open('popup')\">window</button>"
    );
    let popup = format!(
        "<title>popup</title><script>{PROBE} const report = JSON.stringify([probe(), navigator.hardwareConcurrency]);\
         if (opener) opener.popupReport = report; else localStorage.setItem('blankReport', report);</script>"
    );
    let origin = HttpFixture::start(move |request: Request| {
        let body = if request.target.ends_with("/popup") {
            popup.clone()
        } else {
            opener.clone()
        };
        async move { Response::html(&body) }
    })
    .await;
    let browser = support::launch(|c| {
        c.stealth_mut().unwrap().timezone = eoka::Timezone::Fixed("America/New_York".into());
    })
    .await;
    let berlin = browser.new_context().country("DE").await.unwrap();
    let wait_for = |expression: &'static str| {
        format!(
            "new Promise((resolve) => {{ const check = () => {{ const value = {expression}; \
             value ? resolve(value) : setTimeout(check, 20); }}; check(); }})"
        )
    };

    for (page, timezone) in [
        (berlin.new_page(&origin.url).await.unwrap(), "Europe/Berlin"),
        (
            browser.new_page(&origin.url).await.unwrap(),
            "America/New_York",
        ),
    ] {
        let own: String = page.eval("report()").await.unwrap();
        assert!(own.contains(timezone), "{own}");
        // A second handle on the page keeps its context identity too.
        let again = browser.attach_page(page.target_id()).await.unwrap();
        assert_eq!(again.eval::<String>("report()").await.unwrap(), own);
        drop(again);

        page.locator("#blank").click().await.unwrap();
        let blank: String = page
            .eval(&wait_for("localStorage.getItem('blankReport')"))
            .await
            .unwrap();
        assert_eq!(blank, own, "target=_blank popup");
        // The new tab hides its opener; the next click shows it again.

        page.locator("#open").click().await.unwrap();
        let opened: String = page.eval(&wait_for("window.popupReport")).await.unwrap();
        assert_eq!(opened, own, "window.open popup");

        // Attaching keeps the popup's context identity.
        let popups: Vec<eoka::TabInfo> = browser
            .tabs()
            .await
            .unwrap()
            .into_iter()
            .filter(|tab| tab.url.ends_with("/popup"))
            .collect();
        assert_eq!(popups.len(), 2, "{popups:?}");
        for tab in popups {
            let attached = browser.attach_page(&tab.id).await.unwrap();
            let reported: String = attached.eval("report").await.unwrap();
            assert_eq!(reported, own, "attached popup");
            drop(attached);
            browser.close_tab(&tab.id).await.unwrap();
        }
    }
    berlin.close().await.unwrap();
    browser.close().await.unwrap();
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserContexts {
    browser_context_ids: Vec<String>,
}

#[derive(Serialize)]
struct GetBrowserContexts {}

impl eoka::cdp::Command for GetBrowserContexts {
    const METHOD: &'static str = "Target.getBrowserContexts";
    type Response = BrowserContexts;
}

/// A caller that gives up on a context still locating its proxy leaves no
/// context behind in Chrome.
#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn an_abandoned_context_is_disposed() {
    let silent = HttpFixture::start(|_| std::future::pending()).await;
    let browser = support::launch(keep_webrtc_behind_proxies).await;
    let creating = browser
        .new_context()
        .proxy(eoka::Proxy::new(proxy_server(&silent)));
    let gave_up = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        creating.into_future(),
    );
    assert!(gave_up.await.is_err(), "the lookup should still be waiting");
    let mut left = usize::MAX;
    for _ in 0..100 {
        left = browser
            .execute(&GetBrowserContexts {})
            .await
            .unwrap()
            .browser_context_ids
            .len();
        if left == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(left, 0, "the abandoned context is still open");
    browser.close().await.unwrap();
}

/// A context proxy on a launch that lets WebRTC send UDP from the host is
/// refused before Chrome sees it: STUN would reveal the host's IP.
#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_context_proxy_needs_webrtc_kept_behind_proxies() {
    let browser = support::browser().await;
    let Err(error) = browser
        .new_context()
        .proxy(eoka::Proxy::new("127.0.0.1:9"))
        .await
    else {
        panic!("a context proxy without the WebRTC policy is refused");
    };
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument);
    assert!(
        error.to_string().contains("webrtc-ip-handling-policy"),
        "{error}"
    );
    browser.close().await.unwrap();
}
