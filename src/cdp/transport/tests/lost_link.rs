//! A connection that goes silent without closing, and may come back. Time is
//! paused once the sockets are connected, so the minutes below pass in a second
//! or two, however slow the machine.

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

/// Whether a call that needs an answer would be refused now.
fn refuses(transport: &Transport) -> bool {
    let link = transport.link.as_ref().unwrap();
    link.check("Runtime.evaluate").is_err()
}

/// Wait until calls are refused.
async fn silence(transport: &Transport) {
    within(60, async {
        while !refuses(transport) {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await;
}

fn methods(commands: &[Value]) -> Vec<&str> {
    commands
        .iter()
        .map(|command| command["method"].as_str().unwrap())
        .filter(|method| *method != "Browser.getVersion")
        .collect()
}

#[tokio::test]
async fn a_silent_browser_fails_later_calls_at_once_and_resumes_where_it_was() {
    // The peer keeps its socket open and reads nothing, as a stopped Chrome or
    // a dead route would.
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let pending = transport.send::<_, Value>("Target.getTargets", &params);
    tokio::pin!(pending);
    let silent = async {
        let page = transport
            .send_to_session_str::<_, Value>("page", "Runtime.evaluate", &params)
            .await
            .unwrap_err();
        // The page's own probe gives up first, and does not blame the page.
        assert_eq!(page.code(), crate::ErrorCode::Unresponsive, "{page}");
        assert!(page.to_string().contains("connection"), "{page}");

        silence(&transport).await;
        let started = tokio::time::Instant::now();
        for method in ["Runtime.evaluate", "Target.getTargets"] {
            for _ in 0..100 {
                let dispatch = CommandDispatch::new();
                let refused = transport
                    .send_to_session_with_dispatch::<_, Value>(
                        &"page".into(),
                        method,
                        &params,
                        &dispatch,
                    )
                    .await
                    .unwrap_err();
                assert_eq!(refused.code(), crate::ErrorCode::Unresponsive, "{refused}");
                assert!(refused.is_retryable());
                assert!(!dispatch.may_have_been_sent());
            }
        }
        assert_eq!(started.elapsed(), Duration::ZERO);
        // Far longer than any outage that TCP itself rides out.
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(!transport.is_closed());
    };
    tokio::select! {
        biased;
        result = &mut pending => panic!("{result:?}"),
        () = silent => {}
    }

    // It resumes: the call that waited all along is answered, a new one works,
    // and none of the refused ones ever arrives.
    let (reply, commands) = tokio::join!(pending, serve(&mut peer, 10, |_| true));
    reply.unwrap();
    assert_eq!(
        methods(&commands),
        ["Target.getTargets", "Runtime.evaluate", "Runtime.evaluate"],
        "the two calls and the page probe"
    );
    let evaluate = transport.send_to_session_str::<_, Value>("page", "Runtime.evaluate", &params);
    let (reply, _) = tokio::join!(evaluate, serve(&mut peer, 1, |_| true));
    reply.unwrap();
}

#[tokio::test]
async fn a_tunnel_that_lost_what_was_sent_is_noticed_when_it_works_again() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let call = transport.send::<_, Value>("Target.getTargets", &params);
    let _ = tokio::time::timeout(Duration::from_secs(3), call).await;
    // Everything sent so far is read and forgotten.
    let lost = serve_silently(&mut peer, 43).await;
    assert!(refuses(&transport));
    assert!(lost > 5, "{lost}");
    // Nobody calls meanwhile: eoka's own next request finds the link working.
    serve(&mut peer, 3, |_| true).await;
    assert!(!refuses(&transport));
    let evaluate = transport.send_to_session_str::<_, Value>("page", "Runtime.evaluate", &params);
    let (reply, _) = tokio::join!(evaluate, serve(&mut peer, 1, |_| true));
    reply.unwrap();
}

/// Read frames for `seconds` without answering any, pings included; returns
/// how many bytes were lost.
async fn serve_silently(peer: &mut WebSocketStream<TcpStream>, seconds: u64) -> usize {
    use tokio::io::AsyncReadExt;
    let mut lost = 0;
    let mut buffer = vec![0; 4096];
    let _ = tokio::time::timeout(Duration::from_secs(seconds), async {
        loop {
            lost += peer.get_mut().read(&mut buffer).await.unwrap();
        }
    })
    .await;
    lost
}

#[test]
fn a_browser_silent_for_hours_is_asked_rarely_until_someone_calls() {
    let link = Link::default();
    link.sending_command(10);
    let asked = |ticks: u32| (0..ticks).filter(|_| link.tick()).count();
    // At 5, 10, 15, 20 and 25; then every second for ten minutes; then once a
    // minute, for as long as it takes.
    assert_eq!(asked(29), 5);
    assert_eq!(asked(570), 570);
    assert_eq!(asked(3605), 61);
    // A caller who is refused has it asked at once.
    assert_eq!(asked(5), 0);
    assert!(link.check("Runtime.evaluate").is_err());
    assert_eq!(asked(5), 1);
}

#[tokio::test]
async fn commands_that_must_take_effect_are_sent_into_the_silence() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let release = json!({"type":"mouseReleased","x":1,"y":1});
    let first = transport.send::<_, Value>("Browser.close", &params);
    let _ = tokio::time::timeout(Duration::from_secs(1), first).await;
    silence(&transport).await;
    for (method, params) in [
        ("Input.dispatchMouseEvent", &release),
        ("Fetch.continueRequest", &params),
        ("Target.closeTarget", &params),
    ] {
        let call = transport.send::<_, Value>(method, params);
        assert!(tokio::time::timeout(Duration::from_secs(2), call)
            .await
            .is_err());
    }
    let commands = serve(&mut peer, 5, |_| true).await;
    assert_eq!(
        methods(&commands),
        [
            "Browser.close",
            "Input.dispatchMouseEvent",
            "Fetch.continueRequest",
            "Target.closeTarget"
        ]
    );
}

#[tokio::test]
async fn a_socket_that_closes_during_the_silence_ends_the_connection() {
    let (transport, peer) = paused_peer().await;
    let params = json!({});
    let pending = transport.send::<_, Value>("Target.getTargets", &params);
    let closes = async {
        silence(&transport).await;
        drop(peer);
    };
    let (error, ()) = tokio::join!(pending, closes);
    assert_eq!(error.unwrap_err().code(), crate::ErrorCode::Transport);
    assert!(transport.is_closed());
    let later = transport.send::<_, Value>("Target.getTargets", &params);
    assert_eq!(later.await.unwrap_err().code(), crate::ErrorCode::Transport);
}

#[tokio::test]
async fn a_machine_that_slept_does_not_take_the_time_for_silence() {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let pending = transport.send::<_, Value>("Target.getTargets", &params);
    let slept = async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        tokio::time::advance(Duration::from_secs(400)).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!refuses(&transport));
        serve(&mut peer, 1, |_| true).await;
    };
    let (reply, ()) = tokio::join!(pending, slept);
    reply.unwrap();
}

#[tokio::test]
async fn callers_that_give_up_early_still_reveal_a_silent_browser() {
    let (transport, _peer) = paused_peer().await;
    let params = json!({});
    for _ in 0..5 {
        let call = transport.send::<_, Value>("Target.getTargets", &params);
        assert!(tokio::time::timeout(Duration::from_secs(3), call)
            .await
            .is_err());
        assert!(!refuses(&transport));
        // Nothing is pending meanwhile.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(refuses(&transport));
}

#[tokio::test]
async fn a_browser_too_busy_for_commands_is_alive_if_it_answers_pings() {
    // So is one whose page is stuck behind a dialog.
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let slow = transport.send::<_, Value>("Target.getTargets", &params);
    tokio::pin!(slow);
    let commands = tokio::select! {
        result = &mut slow => panic!("{result:?}"),
        commands = serve(&mut peer, 120, |_| false) => commands,
    };
    assert!(!refuses(&transport));
    assert_eq!(methods(&commands), ["Target.getTargets"]);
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
    assert!(!refuses(&transport));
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
            assert!(!refuses(&transport));
            socket.write_all(&[byte]).await.unwrap();
        }
    };
    let (reply, ()) = tokio::join!(command, trickle);
    assert_eq!(reply.unwrap()["ok"], true);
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
    tokio::pin!(large);
    // A reply to an earlier command does not show that the large one arrived.
    let reply = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    };
    let waits = async {
        let (earlier, ()) = tokio::join!(earlier, reply);
        earlier.unwrap();
        tokio::time::sleep(Duration::from_secs(50)).await;
        assert!(!refuses(&transport));
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert!(refuses(&transport));
    };
    tokio::select! {
        result = &mut large => panic!("{result:?}"),
        () = waits => {}
    }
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
