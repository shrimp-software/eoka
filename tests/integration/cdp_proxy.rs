//! The CDP proxy against a real Chrome, with eoka itself as the client.

use crate::support;
use eoka::cdp::CdpProxyOptions;
use eoka::{Browser, Mode, Page, SessionId, Stealth, Timezone, Viewport};
use std::time::Duration;

async fn size(page: &Page) -> (u32, u32) {
    page.eval("[innerWidth, innerHeight]").await.unwrap()
}

async fn screenshot_size(page: &Page) -> (u32, u32) {
    let png = page.screenshot().await.unwrap();
    let dimension = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (dimension(16), dimension(20))
}

/// eoka gives an adopted page its own viewport on its own session. A
/// client's viewport must survive the frame host swap of a cross-site
/// navigation, when Chrome re-applies every session's metrics.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn client_viewport_survives_cross_site_navigation() {
    let site = support::HttpFixture::html("<body style=margin:0>site</body>").await;
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
    })
    .await;
    let proxy = host.serve_cdp(CdpProxyOptions::default()).await.unwrap();
    let client = Browser::connect(proxy.ws_url())
        .cdp_timeout(Duration::from_secs(5))
        .await
        .unwrap();
    let page = client.new_page("about:blank").await.unwrap();
    page.set_viewport(Some(Viewport::new(700, 500)))
        .await
        .unwrap();
    let other_site = format!("http://localhost:{}/", site.port());
    for url in [site.url.as_str(), other_site.as_str(), site.url.as_str()] {
        page.goto(url).await.unwrap();
        assert_eq!(size(&page).await, (700, 500), "after {url}");
        assert_eq!(screenshot_size(&page).await, (700, 500), "after {url}");
    }
    // Cleared, the page has eoka's own viewport again.
    let own = Viewport::default();
    page.set_viewport(None).await.unwrap();
    page.goto(other_site.as_str()).await.unwrap();
    assert_eq!(size(&page).await, (own.width, own.height));
    client.disconnect().await.unwrap();
}

/// Chrome adds a client's binding (`exposeFunction` in Playwright and
/// Puppeteer) to later documents only while Runtime is enabled, which the
/// proxy keeps off Chrome: it must add the binding itself.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn client_bindings_survive_navigation() {
    let site = support::HttpFixture::html("<iframe src=/frame></iframe>").await;
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
    })
    .await;
    let proxy = host.serve_cdp(CdpProxyOptions::default()).await.unwrap();
    let client = Browser::connect(proxy.ws_url())
        .cdp_timeout(Duration::from_secs(10))
        .await
        .unwrap();
    let page = client.new_page("about:blank").await.unwrap();
    for (method, params) in [
        ("Runtime.enable", serde_json::json!({})),
        (
            "Runtime.addBinding",
            serde_json::json!({"name": "clientBinding"}),
        ),
    ] {
        page.session()
            .send::<_, serde_json::Value>(method, &params)
            .await
            .unwrap();
    }
    let bound = "new Promise((done) => {
        const until = Date.now() + 5000;
        const look = () => {
            const both = [window, frames[0]].every((w) => typeof w?.clientBinding === 'function');
            if (both || Date.now() > until) done(both); else setTimeout(look, 10);
        };
        look();
    })";
    let other_site = format!("http://localhost:{}/", site.port());
    for url in [site.url.as_str(), other_site.as_str(), site.url.as_str()] {
        page.goto(url).await.unwrap();
        assert!(page.eval::<bool>(bound).await.unwrap(), "after {url}");
    }
    client.disconnect().await.unwrap();
}

async fn start_proxy() -> (Browser, eoka::cdp::CdpProxy, Browser) {
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
    })
    .await;
    let proxy = host.serve_cdp(CdpProxyOptions::default()).await.unwrap();
    let client = Browser::connect(proxy.ws_url())
        .cdp_timeout(Duration::from_secs(10))
        .await
        .unwrap();
    (host, proxy, client)
}

async fn send(page: &Page, method: &str, params: serde_json::Value) -> serde_json::Value {
    page.session().send(method, &params).await.unwrap()
}

/// Chrome lets one session alone set a page's timezone, and eoka's own holds
/// it: a client's (`timezoneId` in Playwright, `emulateTimezone` in Puppeteer)
/// must replace it, in iframes of other sites too.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_sets_the_timezone() {
    let site = support::HttpFixture::html(
        "<body><script>
            if (self === top) {
                const frame = document.createElement('iframe');
                frame.src = `http://localhost:${location.port}/in`;
                document.body.append(frame);
            } else {
                onmessage = (e) => e.source.postMessage(
                    Intl.DateTimeFormat().resolvedOptions().timeZone, '*');
            }
        </script>",
    )
    .await;
    let (_host, _proxy, client) = start_proxy().await;
    let page = client.new_page(&site.url).await.unwrap();
    let zones = "new Promise((done) => {
        const own = Intl.DateTimeFormat().resolvedOptions().timeZone;
        const ask = setInterval(() => frames[0].postMessage(1, '*'), 20);
        onmessage = (e) => { clearInterval(ask); done([own, e.data]); };
    })";
    let own: (String, String) = page.eval(zones).await.unwrap();
    for wanted in ["Asia/Tokyo", "Europe/Berlin"] {
        let params = serde_json::json!({ "timezoneId": wanted });
        send(&page, "Emulation.setTimezoneOverride", params).await;
        for _ in 0..2 {
            let now: (String, String) = page.eval(zones).await.unwrap();
            assert_eq!(now, (wanted.to_owned(), wanted.to_owned()));
            page.goto(site.url.as_str()).await.unwrap();
        }
    }
    let clear = serde_json::json!({ "timezoneId": "" });
    send(&page, "Emulation.setTimezoneOverride", clear).await;
    assert_eq!(page.eval::<(String, String)>(zones).await.unwrap(), own);
    client.disconnect().await.unwrap();
}

/// Chrome reports no load for a page that Back restores complete, nor its
/// iframes: Playwright's `goBack` then waits until it times out. And contexts
/// end before the client hears of a navigation, as without the proxy.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_hears_of_a_restored_page() {
    let site = support::HttpFixture::start(|request| async move {
        support::Response::html(if request.target == "/" {
            "<iframe src=/in></iframe>"
        } else {
            "<p>x</p>"
        })
    })
    .await;
    let (_host, _proxy, client) = start_proxy().await;
    let page = client.new_page("about:blank").await.unwrap();
    send(&page, "Runtime.enable", serde_json::json!({})).await;
    let on = serde_json::json!({ "enabled": true });
    send(&page, "Page.setLifecycleEventsEnabled", on).await;
    // Chrome keeps a page for Back only when it is left at rest.
    for round in 1.. {
        page.goto(site.url.as_str()).await.unwrap();
        let rest = "new Promise((done) => {
            const look = () => document.readyState === 'complete' &&
                frames[0]?.document.readyState === 'complete' ? done(true) : setTimeout(look, 20);
            look();
        })";
        page.eval::<bool>(rest).await.unwrap();
        page.goto(format!("{}next", site.url)).await.unwrap();
        let mut events = page.session().transport().subscribe();
        back(&page).await;
        let seen = restored_page(&mut events).await;
        if let Some(seen) = seen {
            assert_eq!(seen, ["cleared", "restored", "load", "iframe", "load"]);
            break;
        }
        assert!(round < 10, "Chrome never kept the page");
    }
    client.disconnect().await.unwrap();
}

async fn back(page: &Page) {
    let history = send(page, "Page.getNavigationHistory", serde_json::json!({})).await;
    let index = usize::try_from(history["currentIndex"].as_u64().unwrap()).unwrap();
    let entry = serde_json::json!({ "entryId": history["entries"][index - 1]["id"] });
    send(page, "Page.navigateToHistoryEntry", entry).await;
}

/// What a client hears of a page with one iframe that Chrome restores; `None`
/// if Chrome loads it again.
async fn restored_page(
    events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<eoka::cdp::CdpEvent>>,
) -> Option<Vec<&'static str>> {
    let (mut seen, mut contexts) = (Vec::new(), 0);
    let mut main = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while contexts < 2 {
            let event = events.recv().await.unwrap();
            let params = &event.params;
            let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
            match event.method.as_str() {
                "Runtime.executionContextsCleared" => seen.push("cleared"),
                "Page.frameNavigated" if main.is_empty() => {
                    if params["type"] != "BackForwardCacheRestore" {
                        return None;
                    }
                    main = text(&params["frame"]["id"]);
                    seen.push("restored");
                }
                "Page.frameAttached" if params["parentFrameId"] == *main => seen.push("iframe"),
                "Page.lifecycleEvent" if params["name"] == "load" && !main.is_empty() => {
                    seen.push("load");
                }
                "Runtime.executionContextCreated" if !main.is_empty() => contexts += 1,
                _ => {}
            }
        }
        Some(seen)
    })
    .await
    .expect("the restored page, its load and its contexts")
}

/// Regression: a popup without access to its opener, as every `target=_blank`
/// link opens, answers eoka's setup only once the client resumes it, and the
/// client's resume waited for that setup: the popup stood still for 10 s.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_resumes_a_popup_without_an_opener() {
    let site = support::HttpFixture::html("<p>x</p>").await;
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
        let mut stealth = Stealth::default();
        stealth.timezone = Timezone::Fixed("Asia/Tokyo".into());
        c.mode = Mode::Stealth(stealth);
    })
    .await;
    let proxy = host.serve_cdp(CdpProxyOptions::default()).await.unwrap();
    // Half the time the proxy holds a client's commands at most.
    let client = Browser::connect(proxy.ws_url())
        .cdp_timeout(Duration::from_secs(5))
        .await
        .unwrap();
    let context = client.new_context().await.unwrap();
    let page = context.new_page(site.url.as_str()).await.unwrap();
    let transport = page.session().transport();
    let mut events = transport.subscribe();
    let on = serde_json::json!({
        "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
    });
    let _: serde_json::Value = transport.send("Target.setAutoAttach", &on).await.unwrap();
    let open = serde_json::json!({
        "expression": "void window.open('/popup', '_blank', 'noopener')", "userGesture": true,
    });
    send(&page, "Runtime.evaluate", open).await;
    let popup = loop {
        let event = events.recv().await.unwrap();
        let info = &event.params["targetInfo"];
        if event.method == "Target.attachedToTarget"
            && info["openerId"] == *page.target_id().as_str()
        {
            break SessionId::from(event.params["sessionId"].as_str().unwrap().to_owned());
        }
    };
    let none = serde_json::json!({});
    let _: serde_json::Value = transport
        .send_to_session(&popup, "Runtime.runIfWaitingForDebugger", &none)
        .await
        .unwrap();
    let ask = serde_json::json!({
        "expression": "location.pathname + Intl.DateTimeFormat().resolvedOptions().timeZone",
    });
    // No answer while the popup goes from its empty document to the site's.
    let shown = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let answer = transport
                .send_to_session::<_, serde_json::Value>(&popup, "Runtime.evaluate", &ask)
                .await
                .unwrap_or_default();
            match answer["result"]["value"].as_str() {
                Some(value) if value.starts_with("/popup") => return value.to_owned(),
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("the popup's document");
    assert_eq!(shown, "/popupAsia/Tokyo");
    client.disconnect().await.unwrap();
}
