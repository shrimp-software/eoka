//! The CDP proxy against a real Chrome, with eoka itself as the client.

use crate::support;
use eoka::cdp::CdpProxyOptions;
use eoka::{Browser, Page, Viewport};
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
