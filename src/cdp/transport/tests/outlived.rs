//! A silent connection whose browser can, or cannot, be reached anew. Time is
//! paused as in `lost_link`.

use std::sync::atomic::AtomicUsize;

use super::super::outlived::BrowserAddress;
use super::lost_link::{pause_time, serve, silence, within};
use super::*;

const ID: &str = "1a65aa96-763b-40ff-bbdf-925f53bc4a66";

/// A browser at `path` with one connection, whose peer is returned. It answers
/// the nth new connection, counted from 0, with the id from `answer`, and
/// counts them.
async fn browser(
    path: &str,
    answer: impl Fn(usize) -> Option<&'static str> + Send + 'static,
) -> (Transport, WebSocketStream<TcpStream>, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}{path}", listener.local_addr().unwrap());
    let accepted = async {
        let (socket, _) = listener.accept().await.unwrap();
        tokio_tungstenite::accept_async(socket).await.unwrap()
    };
    let connect = Transport::connect(&url, Duration::from_secs(600), CommandFilter::AllowAll);
    let (transport, peer) = tokio::join!(connect, accepted);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    tokio::spawn(async move {
        let mut open = Vec::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 1024];
            let read = socket.read(&mut request).await.unwrap();
            assert!(request[..read].starts_with(b"GET /json/version HTTP/1.1\r\n"));
            if let Some(id) = answer(count.fetch_add(1, Ordering::Relaxed)) {
                let body = format!(r#"{{"webSocketDebuggerUrl":"ws://h/devtools/browser/{id}"}}"#);
                let length = body.len();
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Length:{length}\r\n\r\n{body}");
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            // Chrome does not close it either.
            open.push(socket);
        }
    });
    // These wait for minutes and send little, so larger steps will do.
    pause_time(50);
    (transport.unwrap(), peer, asked)
}

fn chrome() -> String {
    format!("/devtools/browser/{ID}")
}

/// Leave a command unanswered, and give up waiting for it.
async fn call(transport: &Transport, params: &Value) {
    let call = transport.send::<_, Value>("Target.getTargets", params);
    let _ = tokio::time::timeout(Duration::from_secs(1), call).await;
}

/// Long enough for any verdict in these tests.
const SECONDS: u64 = 250;

#[tokio::test]
async fn a_connection_the_browser_outlived_is_reported_as_lost() {
    let (transport, _peer, asked) = browser(&chrome(), |_| Some(ID)).await;
    let started = tokio::time::Instant::now();
    let params = json!({});
    let pending = transport.send::<_, Value>("Target.getTargets", &params);
    let error = within(SECONDS, pending).await.unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::Transport, "{error}");
    assert!(error.to_string().contains("new connections"), "{error}");
    assert!(transport.is_closed());
    let after = started.elapsed().as_secs();
    assert!(after >= 70, "{after}");
    assert!(asked.load(Ordering::Relaxed) >= 2);
}

#[tokio::test]
async fn a_connection_that_comes_back_after_the_browser_is_kept() {
    let (transport, mut peer, asked) = browser(&chrome(), |_| Some(ID)).await;
    call(&transport, &json!({})).await;
    silence(&transport).await;
    // TCP's next retry after an outage of 30s is up to 30s away.
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(!transport.is_closed());
    let before = asked.load(Ordering::Relaxed);
    assert!(before > 0);
    serve(&mut peer, 200, |_| true).await;
    assert!(!transport.is_closed());
    // Nor is the browser asked any more, but for a question on its way.
    assert!(asked.load(Ordering::Relaxed) <= before + 1);
    let params = json!({});
    let call = transport.send::<_, Value>("Target.getTargets", &params);
    let (reply, _) = tokio::join!(call, serve(&mut peer, 1, |_| true));
    reply.unwrap();
}

#[tokio::test]
async fn a_browser_that_answers_only_now_and_then_keeps_its_connection() {
    let (transport, _peer, asked) = browser(&chrome(), |nth| (nth % 4 != 3).then_some(ID)).await;
    call(&transport, &json!({})).await;
    tokio::time::sleep(Duration::from_secs(SECONDS)).await;
    assert!(!transport.is_closed());
    assert!(asked.load(Ordering::Relaxed) > 4);
}

#[tokio::test]
async fn after_a_long_outage_the_connection_gets_as_long_to_come_back() {
    // Out of reach for 100s or more.
    let (transport, _peer, asked) = browser(&chrome(), |nth| (nth >= 8).then_some(ID)).await;
    let started = tokio::time::Instant::now();
    call(&transport, &json!({})).await;
    within(SECONDS, async {
        while asked.load(Ordering::Relaxed) < 8 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await;
    let outage = started.elapsed().as_secs();
    within(SECONDS, async {
        while !transport.is_closed() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await;
    let lost = started.elapsed().as_secs();
    assert!(lost >= outage + outage.min(120), "{outage} {lost}");
}

#[tokio::test]
async fn another_browser_at_the_address_is_asked_once_and_proves_nothing() {
    const OTHER: &str = "00000000-763b-40ff-bbdf-925f53bc4a66";
    let (transport, _peer, asked) = browser(&chrome(), |_| Some(OTHER)).await;
    call(&transport, &json!({})).await;
    tokio::time::sleep(Duration::from_secs(SECONDS)).await;
    assert!(!transport.is_closed());
    assert_eq!(asked.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_service_that_may_start_a_browser_is_never_asked() {
    let (transport, peer) = pending_test_peer().await;
    let known = |url: &str| BrowserAddress::new(url, peer.get_ref()).is_some();
    assert!(known(&format!("ws://host:9222/devtools/browser/{ID}")));
    for other in [
        "ws://host:9222/".to_owned(),
        "ws://host:9222/devtools/browser/my-session-token".to_owned(),
        format!("ws://host:9222/devtools/page/{ID}"),
        format!("ws://host:9222/devtools/browser/{ID}?token=secret"),
        format!("ws://user:secret@host:9222/devtools/browser/{ID}"),
    ] {
        assert!(!known(&other), "{other}");
    }
    drop(transport);
}

#[tokio::test]
async fn a_browser_that_answers_pings_is_not_asked_elsewhere() {
    let (transport, mut peer, asked) = browser(&chrome(), |_| Some(ID)).await;
    call(&transport, &json!({})).await;
    serve(&mut peer, 200, |_| false).await;
    assert!(!transport.is_closed());
    assert_eq!(asked.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_large_upload_on_its_way_is_not_taken_for_a_lost_connection() {
    let (transport, _peer, asked) = browser(&chrome(), |_| Some(ID)).await;
    call(&transport, &json!({"html":"x".repeat(1024 * 1024)})).await;
    tokio::time::sleep(Duration::from_secs(SECONDS)).await;
    assert!(!transport.is_closed());
    assert_eq!(asked.load(Ordering::Relaxed), 0);
}
