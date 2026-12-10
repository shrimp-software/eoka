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
    let host = support::browser_with(|c| {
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
