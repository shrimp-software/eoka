//! A page that receives a stream of socket messages in a distant Chrome: they
//! stay off the link, and eoka still sees every request the page makes.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use eoka::{Expectation, Page};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::Message;

use crate::compression::{tunnel, Tunnel};
use crate::support::{self, HttpFixture, Response};

const LONG: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_millis(50);
/// Each of these is random, so that compressing the link does not hide it.
const MESSAGE: usize = 8 * 1024;

fn message() -> String {
    std::iter::repeat_with(fastrand::alphanumeric)
        .take(MESSAGE)
        .collect()
}

/// A WebSocket and an event stream that never stop, on ports of their own.
async fn streams() -> (u16, u16) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let events = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ports = (
        socket.local_addr().unwrap().port(),
        events.local_addr().unwrap().port(),
    );
    tokio::spawn(async move {
        while let Ok((client, _)) = socket.accept().await {
            tokio::spawn(async move {
                let Ok(client) = tokio_tungstenite::accept_async(client).await else {
                    return;
                };
                let (mut sink, mut source) = client.split();
                tokio::spawn(async move { while let Some(Ok(_)) = source.next().await {} });
                while sink.send(Message::Text(message().into())).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
        }
    });
    tokio::spawn(async move {
        while let Ok((mut client, _)) = events.accept().await {
            tokio::spawn(async move {
                let _ = client.read(&mut [0; 4096]).await;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                            Access-Control-Allow-Origin: *\r\n\r\n";
                let _ = client.write_all(head.as_bytes()).await;
                let event = || format!("data: {}\n\n", message());
                while client.write_all(event().as_bytes()).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
        }
    });
    ports
}

/// `/stream` receives both streams; `/slow` answers once per permit.
async fn site(answers: &Arc<Semaphore>) -> HttpFixture {
    let (socket, events) = streams().await;
    let answers = Arc::clone(answers);
    HttpFixture::start(move |request| {
        let answers = Arc::clone(&answers);
        async move {
            if request.target.starts_with("/slow") {
                let mut response = Response::html("done");
                response.body_gate = Some(answers);
                return response;
            }
            if request.target != "/stream" {
                return Response::html("<p>quiet</p>");
            }
            Response::html(&format!(
                "<button onclick=\"fetch('/slow').then(r => r.text())\">Load</button>
                 <iframe src=/frame></iframe><script>
                 let sockets = 0, events = 0;
                 new WebSocket('ws://127.0.0.1:{socket}').onmessage = () => sockets++;
                 new EventSource('http://127.0.0.1:{events}/').onmessage = () => events++;
                 </script>"
            ))
        }
    })
    .await
}

/// Holds answers up, as a link full of messages does, and waits until those
/// reach the page but no longer the link. Holds them up longer each time: how
/// much counts depends on how long Chrome took to answer when connecting, which
/// a busy machine draws out.
async fn until_filtered(page: &Page, link: &Tunnel) {
    let usual = link.one_way.swap(100, Ordering::Relaxed);
    let count = "[sockets, events]";
    let filtered = async {
        loop {
            let before: [usize; 2] = page.eval(count).await.unwrap();
            link.bytes.store(0, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let bytes = link.bytes.load(Ordering::Relaxed);
            let after: [usize; 2] = page.eval(count).await.unwrap();
            let fewest = (after[0] - before[0]).min(after[1] - before[1]);
            if fewest > 4 && bytes < 4 * MESSAGE {
                return;
            }
            link.one_way.fetch_add(100, Ordering::Relaxed);
        }
    };
    tokio::time::timeout(LONG, filtered)
        .await
        .expect("socket messages still fill the link");
    link.one_way.store(usual, Ordering::Relaxed);
}

/// The ids of the hidden pages in `chrome`.
async fn hidden_pages(chrome: &Page) -> Vec<String> {
    let targets: Value = chrome
        .session()
        .transport()
        .send("Target.getTargets", &json!({"filter":[{}]}))
        .await
        .unwrap();
    let targets = targets["targetInfos"].as_array().unwrap();
    targets
        .iter()
        .filter(|target| target["type"] == "other" && target["url"] == "about:blank")
        .map(|target| target["targetId"].as_str().unwrap().to_owned())
        .collect()
}

async fn idle(page: &Page) -> eoka::Result<()> {
    page.wait_until(Expectation::network_idle(IDLE))
        .timeout(LONG)
        .await
        .map(drop)
}

async fn assert_busy_until_answered(page: &Page, answers: &Semaphore) {
    let busy = page
        .wait_until(Expectation::network_idle(IDLE))
        .timeout(Duration::from_millis(700))
        .await;
    assert_eq!(busy.unwrap_err().code(), eoka::ErrorCode::Timeout);
    answers.add_permits(1);
    idle(page).await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_distant_page_keeps_its_socket_messages_and_reports_its_requests() {
    let answers = Arc::new(Semaphore::new(0));
    let site = site(&answers).await;
    let url = format!("{}stream", site.url);
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let chrome = owner.new_page("about:blank").await.unwrap();
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let link = tunnel(address.to_owned()).await;
    let browser = eoka::Browser::connect(link.port).await.unwrap();
    let quiet = browser.new_page(&site.url).await.unwrap();
    let page = browser.new_page(&url).await.unwrap();
    let tabs = browser.tabs().await.unwrap().len();
    until_filtered(&page, &link).await;
    assert_eq!(hidden_pages(&chrome).await.len(), 1);
    assert_eq!(browser.tabs().await.unwrap().len(), tabs);
    idle(&page).await.unwrap();
    idle(&quiet).await.unwrap();

    // The page starts a request by itself, and long before anyone waits.
    page.eval("void setTimeout(() => fetch('/slow').then(r => r.text()), 100)")
        .discard()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    idle(&quiet).await.unwrap();
    assert_busy_until_answered(&page, &answers).await;
    // A click does, and the wait follows at once.
    page.locator("button").click().await.unwrap();
    assert_busy_until_answered(&page, &answers).await;
    // A frame's requests do not count, as ever.
    page.eval("void frames[0].eval(\"fetch('/slow')\")")
        .discard()
        .await
        .unwrap();
    idle(&page).await.unwrap();
    answers.add_permits(1);

    // A capture on the page's own session gets what it asked for.
    let capture = page
        .capture_requests(eoka::RequestCaptureOptions::default())
        .await
        .unwrap();
    page.eval("fetch('/captured').then(r => r.text())")
        .discard()
        .await
        .unwrap();
    let captured = async {
        loop {
            let requests = capture.requests();
            let done = requests
                .iter()
                .find(|r| r.url.ends_with("/captured") && r.complete);
            if let Some(done) = done {
                return capture.response_body(&done.request_id).await.unwrap();
            }
            tokio::time::sleep(IDLE).await;
        }
    };
    tokio::time::timeout(LONG, captured).await.unwrap();
    capture.stop().await;
    idle(&page).await.unwrap();

    // Another document, with a request that is part of its loading.
    page.goto(&site.url).await.unwrap();
    idle(&page).await.unwrap();
    page.eval("void fetch('/slow').then(r => r.text())")
        .discard()
        .await
        .unwrap();
    assert_busy_until_answered(&page, &answers).await;
    page.goto(&url).await.unwrap();
    idle(&page).await.unwrap();

    browser.close_tab(page.target_id()).await.unwrap();
    let closed = async {
        while !hidden_pages(&chrome).await.is_empty() {
            tokio::time::sleep(IDLE).await;
        }
    };
    tokio::time::timeout(LONG, closed).await.unwrap();
    browser.disconnect().await.unwrap();
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_hidden_page_that_dies_or_loses_its_connection_leaves_nothing_wrong_behind() {
    let answers = Arc::new(Semaphore::new(0));
    let site = site(&answers).await;
    let url = format!("{}stream", site.url);
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let chrome = owner.new_page("about:blank").await.unwrap();
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let link = tunnel(address.to_owned()).await;
    let browser = eoka::Browser::connect(link.port)
        .stealth(eoka::Stealth::default(), eoka::Viewport::default())
        .await
        .unwrap();
    let page = browser.new_page(&url).await.unwrap();
    until_filtered(&page, &link).await;

    let hidden = hidden_pages(&chrome).await;
    let _: Value = chrome
        .session()
        .transport()
        .send("Target.closeTarget", &json!({"targetId":hidden[0]}))
        .await
        .unwrap();
    let unknown = async {
        while idle(&page).await.is_ok() {
            tokio::time::sleep(IDLE).await;
        }
    };
    tokio::time::timeout(LONG, unknown).await.unwrap();
    let refused = idle(&page).await.unwrap_err();
    assert_eq!(refused.code(), eoka::ErrorCode::PreconditionFailed);
    page.goto(&site.url).await.unwrap();
    idle(&page).await.unwrap();
    page.eval("void fetch('/slow').then(r => r.text())")
        .discard()
        .await
        .unwrap();
    assert_busy_until_answered(&page, &answers).await;

    // A lost connection takes its hidden page along.
    let page = browser.new_page(&url).await.unwrap();
    until_filtered(&page, &link).await;
    assert_eq!(hidden_pages(&chrome).await.len(), 1);
    browser.disconnect().await.unwrap();
    let closed = async {
        while !hidden_pages(&chrome).await.is_empty() {
            tokio::time::sleep(IDLE).await;
        }
    };
    tokio::time::timeout(LONG, closed).await.unwrap();
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_chrome_nearby_gets_no_hidden_page() {
    let site = site(&Arc::new(Semaphore::new(0))).await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}stream", site.url))
        .await
        .unwrap();
    let received = async {
        while page.eval::<usize>("sockets").await.unwrap() * MESSAGE < 1024 * 1024 {
            tokio::time::sleep(IDLE).await;
        }
    };
    tokio::time::timeout(LONG, received).await.unwrap();
    idle(&page).await.unwrap();
    assert!(hidden_pages(&page).await.is_empty());
    browser.close().await.unwrap();
}
