//! A page whose response breaks off, on a raw local server.

use crate::support;
use eoka::{Action, ActionOutcome, DispatchState, ErrorCode, Expectation};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};

const HTML: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Type: text/html\r\n";
const PAGE: &str = "<!doctype html><title>part</title><h1 id=top>Top</h1>\
    <button id=b onclick=\"this.textContent='clicked'\">B</button>";

/// A reply that declares more than it sends.
fn short(body: &str) -> Vec<u8> {
    format!("{HTML}Content-Length: 5000\r\n\r\n{body}").into_bytes()
}

fn whole(body: &str) -> Vec<u8> {
    format!("{HTML}Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// Tells the server that the page so far is in: Chrome drops what it has not
/// parsed when the response breaks off.
const SHOWN: &str = "<script>fetch('/shown')</script>";

fn reply(path: &str) -> Vec<u8> {
    let page = |rest: &str| format!("{PAGE}{rest}");
    match path {
        "/length" => short(&page(SHOWN)),
        "/chunk" => {
            let body = page(SHOWN);
            format!(
                "{HTML}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
                body.len()
            )
            .into_bytes()
        }
        "/gzip" => {
            let garbage = b"\x1f\x8b\x08\x00garbagegarbage";
            let head = format!(
                "{HTML}Content-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                garbage.len()
            );
            [head.as_bytes(), garbage].concat()
        }
        "/image" => short(&page(&format!("<img src=/never>{SHOWN}"))),
        "/script" => short(&page(&format!("{SHOWN}<script src=/never></script>"))),
        "/to-length" => whole(&page("<script>location = '/length'</script>")),
        // Cut off too, but something on the page still finishes it.
        "/redirects" => short(&page("<script>location = '/target'</script>")),
        "/redirects-slowly" => short(&page("<script>location = '/slow-target'</script>")),
        // Written on an answer that comes after the break, not on a timer: a
        // busy machine runs those later than a cut-off page is waited for.
        "/writes" => short(&page(
            "<script>fetch('/shown').then(() => fetch('/ok')).then(() => { document.open(); document.write('<h1 id=done>Done</h1>'); document.close(); })</script>",
        )),
        "/stops" => short(&page("<p id=done>x</p><script>window.stop()</script>")),
        // Whole, with something on it cut off.
        "/frame" => whole(&page("<iframe src=/length></iframe><p id=done>x</p>")),
        "/asset" => whole(&page("<script src=/half.js></script><p id=done>x</p>")),
        "/half.js" => short("window.x = 1"),
        _ => whole("<h1 id=done>Done</h1>"),
    }
}

async fn server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // A response breaks off once the server hears of its page.
    let shown = Arc::new(Notify::new());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let shown = shown.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    head.push(byte);
                }
                let head = String::from_utf8(head).unwrap();
                let path = head.split(' ').nth(1).unwrap();
                match path {
                    "/never" => std::future::pending().await,
                    "/shown" | "/target" => shown.notify_one(),
                    "/slow-target" => {
                        shown.notify_one();
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    _ => {}
                }
                // The browser may have given the request up.
                let _ = socket.write_all(&reply(path)).await;
                match path {
                    "/length" | "/chunk" | "/image" | "/script" | "/writes" | "/redirects"
                    | "/redirects-slowly" => shown.notified().await,
                    "/stops" => std::future::pending().await,
                    _ => {}
                }
            });
        }
    });
    url
}

#[tokio::test]
#[ignore = "requires Chrome; local cut-off response fixtures"]
async fn a_navigation_ends_when_the_response_broke_off() {
    let url = server().await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (path, network_error) in [
        ("/length", "net::ERR_CONTENT_LENGTH_MISMATCH"),
        ("/chunk", "net::ERR_INCOMPLETE_CHUNKED_ENCODING"),
        ("/gzip", "net::ERR_CONTENT_DECODING_FAILED"),
        ("/image", "net::ERR_CONTENT_LENGTH_MISMATCH"),
        ("/script", "net::ERR_CONTENT_LENGTH_MISMATCH"),
        ("/to-length", "net::ERR_CONTENT_LENGTH_MISMATCH"),
    ] {
        let error = page.goto(format!("{url}{path}")).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::NavigationFailed, "{path}: {error}");
        assert!(error.message().contains(network_error), "{path}: {error}");
        let receipt = error.receipt().unwrap();
        assert_eq!(receipt.dispatch, DispatchState::Acknowledged, "{path}");
        assert_eq!(receipt.outcome, ActionOutcome::OutcomeUnknown, "{path}");
        assert_eq!(receipt.verification, None, "{path}");
    }
    // The tab stays on what arrived, and that works.
    page.locator("#b")
        .click()
        .expect(Expectation::text("#b", "clicked"))
        .await
        .unwrap();
    let error = page.act(Action::reload()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::NavigationFailed, "{error}");
    // The next document starts afresh.
    page.goto(format!("{url}/ok")).await.unwrap();
    assert!(page.locator("#done").exists().await.unwrap());
    let error = page.act(Action::back()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::NavigationFailed, "{error}");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local cut-off response fixtures"]
async fn a_page_that_still_finishes_is_not_cut_off() {
    let url = server().await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for path in [
        "/redirects",
        "/redirects-slowly",
        "/writes",
        "/stops",
        "/frame",
        "/asset",
    ] {
        page.goto(format!("{url}{path}"))
            .await
            .unwrap_or_else(|error| panic!("{path}: {error}"));
        page.wait_until(Expectation::visible("#done"))
            .await
            .unwrap_or_else(|error| panic!("{path}: {error}"));
    }
    browser.close().await.unwrap();
}
