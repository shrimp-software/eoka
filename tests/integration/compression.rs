//! WebSocket compression to a Chrome behind a slow link, as through an SSH
//! tunnel: the near end accepts at once, every byte takes a while.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use crate::support::{self, HttpFixture};

/// A link to a distant Chrome.
pub(crate) struct Tunnel {
    pub(crate) port: u16,
    /// Bytes passed so far, in both directions.
    pub(crate) bytes: Arc<AtomicUsize>,
    /// Times the client sent something after it had heard from Chrome.
    pub(crate) trips: Arc<AtomicUsize>,
    /// Milliseconds each byte takes, one way.
    pub(crate) one_way: Arc<AtomicU64>,
}

/// Relay a local port to `chrome`, delaying what passes and counting the bytes.
pub(crate) async fn tunnel(chrome: String) -> Tunnel {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let bytes = Arc::new(AtomicUsize::new(0));
    let one_way = Arc::new(AtomicU64::new(40));
    let trips = Arc::new(AtomicUsize::new(0));
    let turns = Arc::clone(&trips);
    let (counted, delay) = (Arc::clone(&bytes), Arc::clone(&one_way));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let chrome = TcpStream::connect(&chrome).await.unwrap();
            let (client, chrome) = (client.into_split(), chrome.into_split());
            let heard = Arc::new(AtomicBool::new(false));
            let ways = [(client.0, chrome.1, true), (chrome.0, client.1, false)];
            for (mut from, mut to, sends) in ways {
                let (heard, trips) = (Arc::clone(&heard), Arc::clone(&turns));
                let hears = Arc::clone(&heard);
                let (sender, mut queue) = tokio::sync::mpsc::unbounded_channel();
                let (bytes, delay) = (Arc::clone(&counted), Arc::clone(&delay));
                tokio::spawn(async move {
                    let mut buffer = vec![0; 64 * 1024];
                    while let Ok(count @ 1..) = from.read(&mut buffer).await {
                        bytes.fetch_add(count, Ordering::Relaxed);
                        if sends && heard.swap(false, Ordering::Relaxed) {
                            trips.fetch_add(1, Ordering::Relaxed);
                        }
                        let delay = Duration::from_millis(delay.load(Ordering::Relaxed));
                        let due = Instant::now() + delay;
                        if sender.send((due, buffer[..count].to_vec())).is_err() {
                            break;
                        }
                    }
                });
                tokio::spawn(async move {
                    while let Some((due, piece)) = queue.recv().await {
                        tokio::time::sleep_until(due).await;
                        if !sends {
                            hears.store(true, Ordering::Relaxed);
                        }
                        if to.write_all(&piece).await.is_err() {
                            break;
                        }
                    }
                });
            }
        }
    });
    Tunnel {
        port,
        bytes,
        trips,
        one_way,
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_distant_chrome_sends_and_takes_far_fewer_bytes() {
    let fixture = HttpFixture::html(
        "<meta charset=utf-8><table id=rows></table><script>for (let row = 0; row < 5000; row++)
            rows.insertRow().innerHTML = `<td class=\"name\">Zeile ${row} ✓</td>`;</script>",
    )
    .await;
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let Tunnel { port, bytes, .. } = tunnel(address.to_owned()).await;
    let browser = eoka::Browser::connect(port).await.unwrap();
    let page = browser.new_page(&fixture.url).await.unwrap();

    bytes.store(0, Ordering::Relaxed);
    let html: String = page.eval("rows.innerHTML").await.unwrap();
    assert!(html.contains("Zeile 4999 ✓</td>"), "{}", html.len());
    let received = bytes.swap(0, Ordering::Relaxed);
    assert!(received * 5 < html.len(), "{received} of {}", html.len());

    // Chrome reads what eoka compresses, and pictures pass unharmed.
    let echo = format!("({}).length", serde_json::json!(html));
    let length: usize = page.eval(echo.as_str()).await.unwrap();
    assert_eq!(length, html.encode_utf16().count());
    let sent = bytes.load(Ordering::Relaxed);
    assert!(sent * 5 < html.len(), "{sent} of {}", html.len());
    let picture = page.screenshot().await.unwrap();
    assert!(picture.starts_with(b"\x89PNG") && picture.ends_with(b"IEND\xaeB`\x82"));
    browser.disconnect().await.unwrap();
    owner.close().await.unwrap();
}

/// The search script reaches a distant Chrome whole once: for later pages the
/// compression refers back to it, which it can do for 32 KB.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_search_on_the_next_page_sends_little() {
    let fixture = HttpFixture::html("<p id=name>Ada</p>").await;
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let Tunnel { port, bytes, .. } = tunnel(address.to_owned()).await;
    let browser = eoka::Browser::connect(port).await.unwrap();
    let page = browser.new_page(&fixture.url).await.unwrap();
    let mut sent = Vec::new();
    for spec in ["css:#name", "css:#name", "text:Ada", "text:Ada"] {
        page.goto(&fixture.url).await.unwrap();
        bytes.store(0, Ordering::Relaxed);
        assert!(page.locator(spec).exists().await.unwrap());
        sent.push(bytes.load(Ordering::Relaxed));
    }
    assert!(sent[1] < 4000 && sent[3] < 4000, "{sent:?}");
    browser.disconnect().await.unwrap();
    owner.close().await.unwrap();
}

/// New rows push the end of an endless list away before a distant eoka could
/// ask whether it is in view.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn the_end_of_an_endless_list_scrolls_into_view_from_afar() {
    let fixture = HttpFixture::html(
        "<div id=rows></div><p id=end>End</p><script>
            const more = () => { for (let i = 0; i < 40; i++)
                rows.append(Object.assign(document.createElement('p'), {textContent: 'Row'})); };
            more();
            new IntersectionObserver(([end]) => { if (end.isIntersecting) more(); }).observe(end);
        </script>",
    )
    .await;
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let tunnel = tunnel(address.to_owned()).await;
    tunnel.one_way.store(150, Ordering::Relaxed);
    let browser = eoka::Browser::connect(tunnel.port).await.unwrap();
    let page = browser.new_page(&fixture.url).await.unwrap();
    let receipt = page.locator("#end").scroll_into_view().await.unwrap();
    assert_eq!(receipt.verification, Some(eoka::Evidence::InViewport));
    browser.close().await.unwrap();
    owner.close().await.unwrap();
}
