use super::*;
use crate::cdp::test_peer::{self, next_command, send_json};

mod malformed_frames;
mod queue_and_lifecycle;
mod reader_writes;
mod stream_shutdown;

async fn pending_test_peer() -> (Transport, WebSocketStream<TcpStream>) {
    test_peer::connect(None, Duration::from_secs(30), false).await
}

async fn test_peer_with_proxy_credentials() -> (Transport, WebSocketStream<TcpStream>) {
    let credentials = ("fixture-user".into(), "fixture-password".into());
    test_peer::connect(Some(credentials), Duration::from_secs(2), false).await
}

#[tokio::test]
async fn proxy_credentials_only_answer_explicit_proxy_challenges() {
    let (transport, mut peer) = test_peer_with_proxy_credentials().await;
    for source in [Some("Server"), None, Some("Unknown"), Some("Proxy")] {
        let mut challenge =
            json!({"origin":"http://fixture.invalid", "scheme":"basic", "realm":"fixture"});
        if let Some(source) = source {
            challenge["source"] = json!(source);
        }
        peer.send(Message::Text(
            json!({
                "method":"Fetch.authRequired", "sessionId":"challenged-session",
                "params":{"requestId":"challenged-request", "authChallenge":challenge}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), peer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(reply["sessionId"], "challenged-session");
        assert_eq!(reply["method"], "Fetch.continueWithAuth");
        assert_eq!(reply["params"]["requestId"], "challenged-request");
        let expected = if source == Some("Proxy") {
            json!({"response":"ProvideCredentials", "username":"fixture-user", "password":"fixture-password"})
        } else {
            json!({"response":"CancelAuth"})
        };
        assert_eq!(reply["params"]["authChallengeResponse"], expected);
    }
    transport.close().await.unwrap();
}

/// Send a `Proxy` challenge for `session` and return the credentials the
/// transport answered with (`None` when it forwarded the event).
async fn answer_to_proxy_challenge(
    transport: &Transport,
    peer: &mut WebSocketStream<TcpStream>,
    session: &str,
) -> Option<Value> {
    let mut events = transport.subscribe();
    send_json(
        peer,
        json!({
            "method":"Fetch.authRequired", "sessionId":session,
            "params":{"requestId":"request", "authChallenge":{"source":"Proxy"}}
        }),
    )
    .await;
    tokio::select! {
        reply = peer.next() => {
            let reply: Value = serde_json::from_str(reply.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(reply["sessionId"], session);
            Some(reply["params"]["authChallengeResponse"].clone())
        }
        event = events.recv() => {
            assert_eq!(event.unwrap().method, "Fetch.authRequired");
            None
        }
        () = tokio::time::sleep(Duration::from_secs(2)) => panic!("no answer for {session}"),
    }
}

#[tokio::test]
async fn sessions_with_their_own_proxy_answer_with_its_credentials() {
    let (transport, mut peer) = test_peer_with_proxy_credentials().await;
    transport.set_session_proxy_auth("own", Some(("context-user".into(), "context-pass".into())));
    transport.set_session_proxy_auth("open", None);
    assert_eq!(
        answer_to_proxy_challenge(&transport, &mut peer, "own").await,
        Some(
            json!({"response":"ProvideCredentials", "username":"context-user", "password":"context-pass"})
        )
    );
    assert_eq!(
        answer_to_proxy_challenge(&transport, &mut peer, "browser").await,
        Some(
            json!({"response":"ProvideCredentials", "username":"fixture-user", "password":"fixture-password"})
        )
    );
    // A context proxy without credentials never gets the browser's.
    assert_eq!(
        answer_to_proxy_challenge(&transport, &mut peer, "open").await,
        None
    );
    assert!(transport.answers_auth("own"));
    assert!(!transport.answers_auth("open"));
    assert!(transport.answers_auth("browser"));

    // Detaching forgets the session's own credentials.
    send_json(
        &mut peer,
        json!({"method":"Target.detachedFromTarget", "params":{"sessionId":"own"}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while transport.session_auth.lock_unpoisoned().contains_key("own") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    transport.close().await.unwrap();
}

#[tokio::test]
async fn auth_without_proxy_credentials_is_left_to_the_caller() {
    let (transport, mut peer) = pending_test_peer().await;
    let mut events = transport.subscribe();
    peer.send(Message::Text(
        json!({
            "method":"Fetch.authRequired", "sessionId":"caller",
            "params":{"requestId":"request", "authChallenge":{"source":"Server"}}
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&*event, CdpEvent { method, .. } if method == "Fetch.authRequired"));
    transport.close().await.unwrap();
}

async fn assert_peer_terminated(peer: &mut WebSocketStream<TcpStream>) {
    // Shutdown preserves bytes already accepted by the OS. Drain buffered
    // frames, then require termination within one deadline without logging data.
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(message)) = peer.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
        }
    })
    .await
    .expect("peer must observe socket termination while Transport is retained");
}

#[tokio::test]
async fn owned_request_pauses_resolve_once_and_fall_back_to_auto_continue() {
    async fn pause(peer: &mut WebSocketStream<TcpStream>, id: &str) {
        send_json(peer, json!({
            "method":"Fetch.requestPaused", "sessionId":"owned",
            "params":{"requestId":id,"request":{"headers":{"X-Client-Data":"remove","Other":"keep"}}},
        })).await;
    }
    async fn continuation(peer: &mut WebSocketStream<TcpStream>, id: &str) -> Value {
        let command = next_command(peer).await;
        assert_eq!(command["method"], "Fetch.continueRequest");
        assert_eq!(command["sessionId"], "owned");
        assert_eq!(command["params"], json!({"requestId":id}));
        command
    }
    let (transport, mut peer) = pending_test_peer().await;
    let (sender, mut receiver) = mpsc::channel(1);
    let dropped = Arc::new(AtomicU64::new(0));
    transport
        .install_request_route_str("owned", sender.clone(), dropped.clone())
        .unwrap();
    assert!(transport
        .install_request_route_str("owned", sender, dropped.clone())
        .is_err());
    pause(&mut peer, "queued").await;
    pause(&mut peer, "overflow").await;
    continuation(&mut peer, "overflow").await;
    assert_eq!(dropped.load(Ordering::Relaxed), 1);
    let delivered = receiver.recv().await.unwrap();
    assert_eq!(delivered.params["requestId"], "queued");
    transport.remove_request_route_str("owned");
    let dispatch = CommandDispatch::new();
    let reply = async {
        let command = continuation(&mut peer, "queued").await;
        send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    };
    let (result, ()) = tokio::join!(
        delivered.continue_request_with_dispatch(&transport, &dispatch),
        reply
    );
    result.unwrap();
    assert!(dispatch.may_have_been_sent());
    pause(&mut peer, "unowned").await;
    continuation(&mut peer, "unowned").await;
    assert_eq!(dropped.load(Ordering::Relaxed), 1);
    let (sender, receiver) = mpsc::channel(1);
    drop(receiver);
    transport
        .install_request_route_str("owned", sender, dropped.clone())
        .unwrap();
    pause(&mut peer, "closed").await;
    continuation(&mut peer, "closed").await;
    assert_eq!(dropped.load(Ordering::Relaxed), 2);
    assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
        .await
        .is_err());
}

mod unicode_post_data {
    use super::*;

    const CASES: &[(&str, &str)] = &[
        (r"\uD800", "\u{fffd}"),
        (r"\uDC00", "\u{fffd}"),
        (r"\u", "\u{fffd}"),
        (r"\u0", "\u{fffd}"),
        (r"\u00", "\u{fffd}"),
        (r"\u123", "\u{fffd}"),
        (r"\uD83D\uDE80", "🚀"),
        (r"\\uD800 \\u00", r"\uD800 \u00"),
        (
            r#"雪 \"requestId\":\"decoy\" \\uD800 \uD83D\uDE80 \uD800"#,
            "雪 \"requestId\":\"decoy\" \\uD800 🚀 \u{fffd}",
        ),
    ];

    async fn pause(
        peer: &mut WebSocketStream<TcpStream>,
        session: &str,
        id: &str,
        post_data: &str,
        response: bool,
    ) {
        let session = json!(session);
        let id = json!(id);
        let response = if response {
            r#","responseStatusCode":200"#
        } else {
            ""
        };
        peer.send(Message::Text(
            format!(
                r#"{{"method":"Fetch.requestPaused","sessionId":{session},"params":{{"request":{{"method":"POST","headers":{{"X-Client-Data":"remove","Other":"keep"}},"postData":"{post_data}"}},"requestId":{id}{response}}}}}"#
            )
            .into(),
        ))
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn repaired_unowned_pauses_preserve_session() {
        let (transport, mut peer) = pending_test_peer().await;
        for (index, (raw, _)) in CASES.iter().enumerate() {
            let id = format!("binary-{index}-\"quoted\"");
            pause(&mut peer, "unowned-binary", &id, raw, false).await;
            let reply = next_command(&mut peer).await;
            assert_eq!(reply["method"], "Fetch.continueRequest");
            assert_eq!(reply["sessionId"], "unowned-binary");
            assert_eq!(reply["params"], json!({"requestId":id}));
        }
        transport.close().await.unwrap();
    }

    #[tokio::test]
    async fn repaired_request_pauses_remain_owned_and_deliver_repaired_post_data() {
        let (transport, mut peer) = pending_test_peer().await;
        let (sender, mut receiver) = mpsc::channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        transport
            .install_request_route_str("owned-binary", sender, dropped.clone())
            .unwrap();
        for (index, (raw, expected)) in CASES.iter().enumerate() {
            let id = format!("owned-{index}");
            pause(&mut peer, "owned-binary", &id, raw, false).await;
            let delivered = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(delivered.session_id, "owned-binary");
            assert_eq!(delivered.params["requestId"], id);
            assert_eq!(delivered.params["request"]["postData"], *expected);
            assert_eq!(
                delivered.params["request"]["headers"],
                json!({"X-Client-Data":"remove","Other":"keep"})
            );
            assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
                .await
                .is_err());
            let reply = async {
                let continuation = next_command(&mut peer).await;
                assert_eq!(continuation["method"], "Fetch.continueRequest");
                assert_eq!(continuation["sessionId"], "owned-binary");
                assert_eq!(continuation["params"], json!({"requestId":id}));
                peer.send(Message::Text(
                    json!({"id":continuation["id"],"result":{}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            };
            let (result, ()) = tokio::join!(delivered.continue_request(&transport), reply);
            result.unwrap();
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        transport.close().await.unwrap();
    }

    #[tokio::test]
    async fn repaired_response_pauses_keep_response_route_ownership() {
        let (transport, mut peer) = pending_test_peer().await;
        let (response_sender, mut responses) = mpsc::channel(1);
        let (request_sender, mut requests) = mpsc::channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        transport.install_response_route("response-binary", response_sender, dropped.clone());
        transport
            .install_request_route_str("response-binary", request_sender, dropped.clone())
            .unwrap();
        pause(
            &mut peer,
            "response-binary",
            "owned-response",
            r"\uDC00",
            true,
        )
        .await;
        let delivered = tokio::time::timeout(Duration::from_secs(2), responses.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(delivered["requestId"], "owned-response");
        assert_eq!(delivered["request"]["postData"], "\u{fffd}");
        assert_eq!(delivered["responseStatusCode"], 200);
        assert!(matches!(
            requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
            .await
            .is_err());
        transport.remove_response_route("response-binary");
        pause(
            &mut peer,
            "response-binary",
            "unowned-response",
            r"\u00",
            true,
        )
        .await;
        let continuation = next_command(&mut peer).await;
        assert_eq!(continuation["method"], "Fetch.continueRequest");
        assert_eq!(continuation["sessionId"], "response-binary");
        assert_eq!(
            continuation["params"],
            json!({"requestId":"unowned-response"})
        );
        assert!(matches!(
            requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        transport.close().await.unwrap();
    }
}

mod repaired_adjacent_messages {
    use super::*;

    fn frame(binary: bool, text: String) -> Message {
        if binary {
            Message::Binary(text.into_bytes().into())
        } else {
            Message::Text(text.into())
        }
    }

    #[tokio::test]
    async fn repaired_success_and_error_replies_complete_text_and_binary_commands() {
        let (transport, mut peer) = pending_test_peer().await;
        for binary in [false, true] {
            for surrogate in [r"\uD800", r"\uDC00"] {
                for error in [false, true] {
                    let reply = async {
                        let sent = next_command(&mut peer).await;
                        assert_eq!(sent["method"], "Fixture.repaired");
                        assert_eq!(sent["sessionId"], "reply-session");
                        let id = &sent["id"];
                        let text = if error {
                            format!(
                                r#"{{"id":{id},"error":{{"code":-32000,"message":"failed {surrogate}"}}}}"#
                            )
                        } else {
                            format!(
                                r#"{{"id":{id},"result":{{"value":"{surrogate}","literal":"\\uD800","valid":"\uD83D\uDE80","count":7}}}}"#
                            )
                        };
                        peer.send(frame(binary, text)).await.unwrap();
                    };
                    let params = json!({});
                    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
                        tokio::join!(
                            transport.send_to_session_str::<_, Value>(
                                "reply-session",
                                "Fixture.repaired",
                                &params
                            ),
                            reply
                        )
                    })
                    .await
                    .expect("repaired replies must complete before the command deadline");
                    if error {
                        let error = result.unwrap_err();
                        // Retry policy keys on the method; replies omit it.
                        assert_eq!(
                            error.cdp_context(),
                            Some((Some("Fixture.repaired"), Some(-32000))),
                            "expected the repaired CDP error, got {error:?}"
                        );
                        assert_eq!(error.message(), "failed \u{fffd}");
                    } else {
                        assert_eq!(
                            result.unwrap(),
                            json!({"value":"\u{fffd}","literal":r"\uD800","valid":"🚀","count":7})
                        );
                    }
                }
            }
        }
        transport.close().await.unwrap();
    }

    #[tokio::test]
    async fn repaired_auth_metadata_preserves_proxy_credentials_and_challenge_routing() {
        let (transport, mut peer) = test_peer_with_proxy_credentials().await;
        for binary in [false, true] {
            for (index, source) in [Some("Proxy"), Some("Server"), None, Some("Unknown")]
                .into_iter()
                .enumerate()
            {
                let session = format!("challenged-session-{binary}-{index}-\"quoted\"");
                let request = format!("challenged-request-{binary}-{index}-\"quoted\"");
                let mut challenge =
                    json!({"origin":"http://fixture.invalid","scheme":"basic","realm":"fixture"});
                if let Some(source) = source {
                    challenge["source"] = json!(source);
                }
                let text = format!(
                    r#"{{"method":"Fetch.authRequired","sessionId":{},"params":{{"requestId":{},"authChallenge":{challenge},"request":{{"url":"http://fixture.invalid/\uDC00","postData":"\uD800 \"requestId\":\"decoy\", \"sessionId\":\"decoy\", \"source\":\"Proxy\""}}}}}}"#,
                    json!(session),
                    json!(request)
                );
                peer.send(frame(binary, text)).await.unwrap();
                let reply = next_command(&mut peer).await;
                assert_eq!(reply["method"], "Fetch.continueWithAuth");
                assert_eq!(reply["sessionId"], session);
                let expected = if source == Some("Proxy") {
                    json!({"response":"ProvideCredentials","username":"fixture-user","password":"fixture-password"})
                } else {
                    json!({"response":"CancelAuth"})
                };
                assert_eq!(
                    reply["params"],
                    json!({"requestId":request,"authChallengeResponse":expected})
                );
            }
        }
        transport.close().await.unwrap();
    }
}

#[tokio::test]
async fn pending_registration_cleans_cancelled_writer_and_reply_waits() {
    let (transport, mut peer) = pending_test_peer().await;
    let writer = transport.writer.lock().await;
    let (unrelated, _receiver) = oneshot::channel();
    transport.pending.lock_unpoisoned().insert(
        9999,
        PendingRequest {
            sender: unrelated,
            session: None,
            survives_crash: false,
        },
    );
    for _ in 0..8 {
        assert!(tokio::time::timeout(
            Duration::from_millis(10),
            transport.send::<_, Value>("Fixture.wait", &json!({}))
        )
        .await
        .is_err());
        assert_eq!(transport.pending.lock_unpoisoned().len(), 1);
        assert!(transport.pending.lock_unpoisoned().contains_key(&9999));
    }
    drop(writer);
    for _ in 0..8 {
        assert!(tokio::time::timeout(
            Duration::from_millis(10),
            transport.send::<_, Value>("Fixture.wait", &json!({}))
        )
        .await
        .is_err());
        assert_eq!(transport.pending.lock_unpoisoned().len(), 1);
        assert!(peer.next().await.unwrap().is_ok());
    }
    assert!(!transport.reader_handle.is_finished());
    let reply = async {
        let message = peer.next().await.unwrap().unwrap();
        let command: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        peer.send(Message::Text(
            json!({"id":command["id"], "result":{"ok":true}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    };
    let params = json!({});
    let (response, ()) = tokio::join!(transport.send::<_, Value>("Fixture.normal", &params), reply);
    assert_eq!(response.unwrap()["ok"], true);
    assert_eq!(transport.pending.lock_unpoisoned().len(), 1);
}

#[tokio::test]
async fn pending_registration_cleans_internal_timeout_and_write_failure() {
    let (mut transport, _peer) = pending_test_peer().await;
    transport.cmd_timeout = Duration::from_millis(10);
    assert!(transport
        .send::<_, Value>("Fixture.wait", &json!({}))
        .await
        .is_err());
    assert!(transport.pending.lock_unpoisoned().is_empty());
    transport.writer.lock().await.close().await.unwrap();
    assert!(transport
        .send::<_, Value>("Fixture.write", &json!({}))
        .await
        .is_err());
    assert!(transport.pending.lock_unpoisoned().is_empty());
}

#[tokio::test]
async fn command_dispatch_is_one_shot_and_distinguishes_cancelled_writer_wait() {
    let (transport, mut peer) = pending_test_peer().await;
    let writer = transport.writer.lock().await;
    let dispatch = CommandDispatch::new();
    let params = json!({"requestId":"pause"});
    {
        let send = transport.send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.fulfillRequest",
            &params,
            &dispatch,
        );
        tokio::pin!(send);
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut send)
            .await
            .is_err());
        assert!(!dispatch.may_have_been_sent());
        let error = transport
            .send_to_session_with_dispatch_str::<_, Value>(
                "session",
                "Fetch.continueRequest",
                &params,
                &dispatch,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already used"));
    }
    assert!(transport.pending.lock_unpoisoned().is_empty());
    assert!(!dispatch.may_have_been_sent());
    drop(writer);
    let fallback = CommandDispatch::new();
    let response = async {
        let text = peer.next().await.unwrap().unwrap();
        let command: Value = serde_json::from_str(text.to_text().unwrap()).unwrap();
        assert_eq!(command["method"], "Fetch.continueRequest");
        send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    };
    let (result, ()) = tokio::join!(
        transport.send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.continueRequest",
            &params,
            &fallback
        ),
        response
    );
    result.unwrap();
    assert!(fallback.may_have_been_sent());
    assert!(transport
        .send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.fulfillRequest",
            &params,
            &fallback
        )
        .await
        .is_err());
    assert!(tokio::time::timeout(Duration::from_millis(10), peer.next())
        .await
        .is_err());
}

#[tokio::test]
async fn command_dispatch_stays_ambiguous_after_lost_reply_error_and_timeout() {
    let (mut transport, mut peer) = pending_test_peer().await;
    let params = json!({"requestId":"pause"});
    let cancelled = CommandDispatch::new();
    {
        let send = transport.send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.fulfillRequest",
            &params,
            &cancelled,
        );
        tokio::pin!(send);
        tokio::select! {
            _ = &mut send => panic!("reply was withheld"),
            message = peer.next() => { assert!(message.unwrap().is_ok()); }
        }
    }
    assert!(cancelled.may_have_been_sent());
    assert!(transport.pending.lock_unpoisoned().is_empty());
    transport.cmd_timeout = Duration::from_millis(10);
    let timed_out = CommandDispatch::new();
    assert!(transport
        .send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.fulfillRequest",
            &params,
            &timed_out
        )
        .await
        .is_err());
    assert!(timed_out.may_have_been_sent());
    peer.next().await.unwrap().unwrap();
    let failed = CommandDispatch::new();
    let response = async {
        let message = peer.next().await.unwrap().unwrap();
        let command: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        peer.send(Message::Text(
            json!({"id":command["id"],"error":{"code":-32000,"message":"unknown result"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    };
    let (result, ()) = tokio::join!(
        transport.send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.fulfillRequest",
            &params,
            &failed
        ),
        response
    );
    assert!(result.is_err());
    assert!(failed.may_have_been_sent());
    assert!(transport.pending.lock_unpoisoned().is_empty());
    transport.writer.lock().await.close().await.unwrap();
    let write_failure = CommandDispatch::new();
    assert!(transport
        .send_to_session_with_dispatch_str::<_, Value>(
            "session",
            "Fetch.continueRequest",
            &params,
            &write_failure
        )
        .await
        .is_err());
    assert!(transport.pending.lock_unpoisoned().is_empty());
}

#[tokio::test]
async fn completion_receipt_preserves_late_reply_after_caller_deadline() {
    let (transport, mut peer) = pending_test_peer().await;
    let session: Arc<str> = "capture-session".into();
    let dispatch = CommandDispatch::new();
    let (written, response) = transport
        .send_to_session_for_completion(&session, "Page.captureScreenshot", &json!({}), &dispatch)
        .await
        .unwrap();
    written.unwrap();
    assert!(dispatch.may_have_been_sent());
    let command = peer.next().await.unwrap().unwrap();
    let command: Value = serde_json::from_str(command.to_text().unwrap()).unwrap();
    let id = command["id"].as_u64().unwrap();
    let mut owner = tokio::spawn(response.wait());
    assert!(tokio::time::timeout(Duration::from_millis(10), &mut owner)
        .await
        .is_err());
    assert!(transport.pending.lock_unpoisoned().contains_key(&id));
    assert_eq!(
        transport
            .completion_routes
            .lock_unpoisoned()
            .get(session.as_ref()),
        Some(&id)
    );
    peer.send(Message::Text(
        json!({"id":id,"result":{"data":"native-completion"}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(
        parse_reply::<Value>(&owner.await.unwrap().unwrap()).unwrap(),
        json!({"data":"native-completion"})
    );
    assert!(transport.pending.lock_unpoisoned().is_empty());
    assert!(transport.completion_routes.lock_unpoisoned().is_empty());
    transport.close().await.unwrap();
}

#[tokio::test]
async fn completion_receipt_is_released_by_target_session_detachment() {
    let (transport, mut peer) = pending_test_peer().await;
    let session: Arc<str> = "detached-capture-session".into();
    let dispatch = CommandDispatch::new();
    let (written, response) = transport
        .send_to_session_for_completion(&session, "Page.captureScreenshot", &json!({}), &dispatch)
        .await
        .unwrap();
    written.unwrap();
    peer.next().await.unwrap().unwrap();
    peer.send(Message::Text(
        json!({
            "method":"Target.detachedFromTarget",
            "params":{"sessionId":session.as_ref(),"targetId":"closed-tab"}
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), response.wait())
        .await
        .unwrap();
    assert!(
        matches!(&result, Err(error) if matches!(error.cdp_context(), Some((_, Some(-32001))))),
        "{result:?}"
    );
    assert!(transport.pending.lock_unpoisoned().is_empty());
    assert!(transport.completion_routes.lock_unpoisoned().is_empty());
    transport.close().await.unwrap();
}

#[tokio::test]
async fn pending_completion_owner_does_not_retain_browser_transport() {
    let (transport, mut peer) = pending_test_peer().await;
    let transport = Arc::new(transport);
    let weak = Arc::downgrade(&transport);
    let session: Arc<str> = "owned-completion-session".into();
    let dispatch = CommandDispatch::new();
    let (written, response) = transport
        .send_to_session_for_completion(&session, "Page.captureScreenshot", &json!({}), &dispatch)
        .await
        .unwrap();
    written.unwrap();
    peer.next().await.unwrap().unwrap();
    let owner = tokio::spawn(response.wait());
    drop(transport);
    assert!(weak.upgrade().is_none());
    let result = tokio::time::timeout(Duration::from_secs(2), owner)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(&result, Err(error) if error.code() == crate::ErrorCode::Transport));
}

#[tokio::test]
async fn closing_transport_is_visible_before_writer_and_reader_finish() {
    let (transport, _peer) = pending_test_peer().await;
    let writer = transport.writer.lock().await;
    let mut closing = Box::pin(transport.close());
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut closing)
            .await
            .is_err()
    );
    assert!(transport.is_closed());
    assert!(transport
        .send::<_, Value>("Fixture.afterClose", &json!({}))
        .await
        .is_err());
    drop(writer);
    closing.await.unwrap();
}

#[tokio::test]
async fn closing_transport_times_out_writer_and_cleans_owned_runtime() {
    let (mut transport, _peer) = pending_test_peer().await;
    transport.cmd_timeout = Duration::from_secs(1);
    let runtime = RuntimeDirectory::create(None).unwrap();
    let runtime_path = runtime.path().to_owned();
    *transport.runtime.get_mut().unwrap() = Some(runtime);
    let (_, response) = transport
        .prepare_command(None, "Fixture.pendingAtClose", &json!({}), false)
        .unwrap();
    let writer = transport.writer.lock().await;
    // Socket setup needs real time; only the contended close uses virtual time.
    tokio::time::pause();

    tokio::time::timeout(
        transport.cmd_timeout + Duration::from_millis(10),
        transport.close(),
    )
    .await
    .expect("close must not wait indefinitely for the writer")
    .unwrap();

    let error = tokio::time::timeout(Duration::from_millis(10), response.wait())
        .await
        .expect("close must fail pending commands")
        .unwrap_err();
    assert!(error.to_string().contains("CDP transport closed"));
    assert!(transport.pending.lock_unpoisoned().is_empty());
    assert!(transport.is_closed());
    assert!(!runtime_path.exists(), "close must clean the owned runtime");
    drop(writer);
}

#[tokio::test]
async fn binary_frames_preserve_event_payloads_and_command_replies() {
    let (transport, mut peer) = pending_test_peer().await;
    let mut events = transport.subscribe();
    let params = json!({"nested":{"text":"quoted \"Unicode: λ\"","values":[null,true,42]}});
    peer.send(Message::Binary(
        serde_json::to_vec(&json!({
            "method":"Fixture.binary",
            "sessionId":"binary-session",
            "params":params,
        }))
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.method, "Fixture.binary");
    assert_eq!(event.params, params);
    assert_eq!(
        event.session_id.as_ref().map(crate::SessionId::as_str),
        Some("binary-session")
    );
    let reply = async {
        let command = peer.next().await.unwrap().unwrap();
        let command: Value = serde_json::from_str(command.to_text().unwrap()).unwrap();
        peer.send(Message::Binary(
            serde_json::to_vec(&json!({"id":command["id"],"result":params}))
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    };
    let command_params = json!({});
    let (result, ()) = tokio::join!(
        transport.send::<_, Value>("Fixture.binary", &command_params),
        reply
    );
    assert_eq!(result.unwrap(), params);
    transport.close().await.unwrap();
}

#[tokio::test]
async fn replies_larger_than_64_mib_complete_without_closing_the_connection() {
    // Full-page screenshots and response bodies arrive as base64 JSON.
    let (transport, mut peer) = pending_test_peer().await;
    let body = "A".repeat(96 * 1024 * 1024);
    let reply = async {
        for _ in 0..2 {
            let command = peer.next().await.unwrap().unwrap();
            let command: Value = serde_json::from_str(command.to_text().unwrap()).unwrap();
            let result = if command["method"] == "Fixture.large" {
                json!({"data": body})
            } else {
                json!({})
            };
            peer.send(Message::Text(
                serde_json::to_string(&json!({"id": command["id"], "result": result}))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        }
    };
    let params = json!({});
    let ((large, small), ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            async {
                let large = transport.send::<_, Value>("Fixture.large", &params).await;
                let small = transport.send::<_, Value>("Fixture.after", &params).await;
                (large, small)
            },
            reply
        )
    })
    .await
    .expect("large replies must not stall the reader");
    assert_eq!(
        large.unwrap()["data"].as_str().map(str::len),
        Some(body.len())
    );
    assert_eq!(small.unwrap(), json!({}));
    assert!(!transport.is_closed());
}

#[tokio::test]
async fn a_reply_too_deep_to_parse_fails_only_its_own_command() {
    let (transport, mut peer) = pending_test_peer().await;
    let transport = Arc::new(transport);
    let peer_task = tokio::spawn(async move {
        for depth in [400, 1] {
            let Some(Ok(Message::Text(command))) = peer.next().await else {
                panic!("expected a command");
            };
            let id = serde_json::from_str::<Value>(&command).unwrap()["id"].clone();
            // Deeper than serde_json builds; the envelope still parses.
            let nested = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
            let reply = format!(r#"{{"id":{id},"result":{{"value":{nested}}}}}"#);
            peer.send(Message::Text(reply.into())).await.unwrap();
        }
        peer
    });
    let deep = transport
        .send::<_, Value>("Runtime.evaluate", &json!({}))
        .await;
    assert_eq!(deep.unwrap_err().code(), crate::ErrorCode::Serialization);
    assert!(!transport.is_closed());
    let shallow: Value = transport
        .send("Runtime.evaluate", &json!({}))
        .await
        .unwrap();
    assert_eq!(shallow, json!({"value":[1]}));
    drop(peer_task.await.unwrap());
    transport.close().await.unwrap();
}
