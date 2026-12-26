//! A connection that goes silent without closing. Time is paused once the
//! sockets are connected, so the minutes below pass in a second or two.

use super::*;

const LONG: Duration = Duration::from_secs(600);

async fn paused_peer() -> (Transport, WebSocketStream<TcpStream>) {
    let connected = test_peer::connect(None, LONG, false).await;
    tokio::time::pause();
    // Paused time jumps to the next timer without waiting for a frame on its
    // way. Pace it, so a second takes 10ms and the sockets keep up.
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::thread::sleep(Duration::from_micros(200));
        }
    });
    connected
}

async fn within<T>(seconds: u64, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(seconds), future)
        .await
        .expect("took too long")
}

/// Answer pings, and the commands `answer` picks, for `seconds`; returns
/// every command.
async fn serve(
    peer: &mut WebSocketStream<TcpStream>,
    seconds: u64,
    answer: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut commands = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
        while let Some(Ok(message)) = peer.next().await {
            // Sends the pong that reading the ping queued.
            peer.flush().await.unwrap();
            if let Message::Text(text) = message {
                let command: Value = serde_json::from_str(&text).unwrap();
                if answer(&command) {
                    send_json(peer, json!({"id":command["id"],"result":{}})).await;
                }
                commands.push(command);
            }
        }
    })
    .await;
    commands
}

#[tokio::test]
async fn a_silent_connection_is_lost_and_later_calls_fail_at_once() {
    // The peer keeps its socket open and reads nothing, as a dead route would.
    let (transport, _peer) = paused_peer().await;
    let params = json!({});
    let (browser, page) = within(35, async {
        tokio::join!(
            transport.send::<_, Value>("Target.getTargets", &params),
            transport.send_to_session_str::<_, Value>("page", "Runtime.evaluate", &params),
        )
    })
    .await;
    let browser = browser.unwrap_err();
    assert_eq!(browser.code(), crate::ErrorCode::Transport, "{browser}");
    assert!(browser.to_string().contains("sent nothing"), "{browser}");
    // The page's own probe gives up first, and does not blame the page.
    let page = page.unwrap_err();
    assert_eq!(page.code(), crate::ErrorCode::Unresponsive, "{page}");
    assert!(page.to_string().contains("connection"), "{page}");

    assert!(transport.is_closed());
    let started = tokio::time::Instant::now();
    let later = transport
        .send::<_, Value>("Target.getTargets", &params)
        .await
        .unwrap_err();
    assert_eq!(later.code(), crate::ErrorCode::Transport);
    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn callers_that_give_up_early_still_reveal_a_lost_connection() {
    let (transport, _peer) = paused_peer().await;
    let params = json!({});
    for _ in 0..6 {
        let call = transport.send::<_, Value>("Target.getTargets", &params);
        assert!(tokio::time::timeout(Duration::from_secs(3), call)
            .await
            .is_err());
        assert!(!transport.is_closed());
        // Nothing is pending meanwhile.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(transport.is_closed());
}

#[tokio::test]
async fn a_browser_too_busy_for_commands_is_alive_if_it_answers_pings() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let slow = transport.send::<_, Value>("Target.getTargets", &params);
    tokio::pin!(slow);
    let commands = tokio::select! {
        result = &mut slow => panic!("{result:?}"),
        commands = serve(&mut peer, 120, |_| false) => commands,
    };
    assert_eq!(commands[0]["method"], "Target.getTargets");
    assert!(commands[1..]
        .iter()
        .all(|command| command["method"] == "Browser.getVersion"));
    send_json(&mut peer, json!({"id":commands[0]["id"],"result":{}})).await;
    slow.await.unwrap();
}

#[tokio::test]
async fn a_proxy_that_ignores_pings_is_alive_if_it_answers_commands() {
    let (transport, peer) = paused_peer().await;
    let mut socket = peer.into_inner();
    let params = json!({});
    let slow = transport.send::<_, Value>("Target.getTargets", &params);
    tokio::pin!(slow);
    // Unmasked text frames written by hand, so nothing sends a pong.
    let proxy = async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buffer = vec![0; 64 * 1024];
        loop {
            assert!(socket.read(&mut buffer).await.unwrap() > 0);
            tokio::time::sleep(Duration::from_secs(1)).await;
            let reply = format!(r#"{{"id":{AUTO_ID_MAX},"result":{{}}}}"#);
            let mut frame = vec![0x81, u8::try_from(reply.len()).unwrap()];
            frame.extend_from_slice(reply.as_bytes());
            socket.write_all(&frame).await.unwrap();
        }
    };
    tokio::select! {
        result = &mut slow => panic!("{result:?}"),
        () = proxy => unreachable!(),
        () = tokio::time::sleep(Duration::from_secs(120)) => {}
    }
    assert!(!transport.is_closed());
}

#[tokio::test]
async fn a_large_reply_trickling_in_is_not_silence() {
    let (transport, peer) = paused_peer().await;
    let mut socket = peer.into_inner();
    let params = json!({});
    let command = transport.send::<_, Value>("Target.getTargets", &params);
    let trickle = async {
        use tokio::io::AsyncWriteExt;
        let reply = r#"{"id":1,"result":{"ok":true}}"#;
        let mut frame = vec![0x81, u8::try_from(reply.len()).unwrap()];
        frame.extend_from_slice(reply.as_bytes());
        for byte in frame {
            tokio::time::sleep(Duration::from_secs(10)).await;
            socket.write_all(&[byte]).await.unwrap();
        }
    };
    let (reply, ()) = tokio::join!(command, trickle);
    assert_eq!(reply.unwrap()["ok"], true);
}

#[tokio::test]
async fn a_browser_stopped_for_a_while_answers_after_it_resumes() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let call = transport.send::<_, Value>("Target.getTargets", &params);
    let peer_side = async {
        tokio::time::sleep(Duration::from_secs(28)).await;
        serve(&mut peer, 1, |_| true).await;
    };
    let (reply, ()) = tokio::join!(call, peer_side);
    reply.unwrap();
    assert!(!transport.is_closed());
}

#[tokio::test]
async fn a_large_upload_gets_time_to_reach_the_browser() {
    let (transport, mut peer) = paused_peer().await;
    let small = json!({});
    let earlier = transport.send::<_, Value>("Target.getTargets", &small);
    tokio::pin!(earlier);
    let command = tokio::select! {
        result = &mut earlier => panic!("{result:?}"),
        command = next_command(&mut peer) => command,
    };
    let params = json!({"html":"x".repeat(1024 * 1024)});
    let large = transport.send::<_, Value>("Target.getTargets", &params);
    let started = tokio::time::Instant::now();
    // A reply to an earlier command does not show that the large one arrived.
    let reply = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    };
    let (earlier, large, ()) = tokio::join!(earlier, large, reply);
    earlier.unwrap();
    let error = large.unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::Transport, "{error}");
    let elapsed = started.elapsed().as_secs();
    assert!((62..70).contains(&elapsed), "{elapsed}s");
}

#[tokio::test]
async fn an_idle_connection_is_left_alone() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let (reply, _) = tokio::join!(
        transport.send::<_, Value>("Target.getTargets", &params),
        serve(&mut peer, 1, |_| true)
    );
    reply.unwrap();
    // A proxy's own ping gets its pong, and starts no probe of ours.
    peer.send(Message::Ping(Vec::new().into())).await.unwrap();
    let mut frames = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(120), async {
        while let Some(Ok(frame)) = peer.next().await {
            frames.push(frame);
        }
    })
    .await;
    assert!(
        !frames.is_empty() && frames.iter().all(Message::is_pong),
        "{frames:?}"
    );
    assert!(!transport.is_closed());
}
