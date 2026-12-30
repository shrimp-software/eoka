use super::*;

#[tokio::test]
async fn reader_keeps_delivering_events_and_replies_while_the_writer_is_stalled() {
    let (transport, mut peer) = test_peer_with_proxy_credentials().await;
    let mut events = transport.subscribe();
    let reply = {
        let params = json!({});
        let send = transport.send::<_, Value>("Fixture.before", &params);
        tokio::pin!(send);
        let command = tokio::select! {
            _ = &mut send => panic!("reply was withheld"),
            command = next_command(&mut peer) => command,
        };
        let _stalled = transport.writer.lock().await;
        // Each of these makes the reader queue a write.
        peer.send(Message::Ping(vec![1].into())).await.unwrap();
        send_json(&mut peer, json!({"method":"Fetch.authRequired","sessionId":"s","params":{"requestId":"r","authChallenge":{"source":"Proxy"}}})).await;
        send_json(&mut peer, json!({"method":"Fixture.after","params":{}})).await;
        send_json(&mut peer, json!({"id":command["id"],"result":{"ok":true}})).await;
        // Well inside the 2 s write deadline: the reader did not block.
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .expect("events must be delivered while the writer is stalled")
            .unwrap();
        assert!(matches!(&*event, CdpEvent { method, .. } if method == "Fixture.after"));
        tokio::time::timeout(Duration::from_millis(500), send)
            .await
            .expect("replies must be delivered while the writer is stalled")
    };
    assert_eq!(reply.unwrap()["ok"], true);
    assert!(!transport.is_closed());
    // Once the writer is released, the queued automatic replies go out in order.
    let auth = loop {
        let message = tokio::time::timeout(Duration::from_secs(2), peer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = message {
            break serde_json::from_str::<Value>(&text).unwrap();
        }
    };
    assert_eq!(auth["method"], "Fetch.continueWithAuth");
    let id = auth["id"].as_u64().unwrap();
    assert!((AUTO_ID_MIN..=AUTO_ID_MAX).contains(&id), "{id}");
    transport.close().await.unwrap();
}

#[tokio::test]
async fn commands_on_a_detached_session_fail_without_waiting_for_their_deadline() {
    for detach in [
        json!({"method":"Target.detachedFromTarget","params":{"sessionId":"gone","targetId":"t"}}),
        json!({"method":"Inspector.detached","sessionId":"gone","params":{"reason":"Render process gone."}}),
    ] {
        let (transport, mut peer) = pending_test_peer().await;
        let mut lifecycle = transport.watch_target_lifecycle();
        let params = json!({});
        let detached =
            transport.send_to_session_str::<_, Value>("gone", "Fixture.detached", &params);
        let survivor = transport.send_to_session_str::<_, Value>("alive", "Fixture.alive", &params);
        tokio::pin!(detached, survivor);
        let mut sent = Vec::new();
        for _ in 0..2 {
            tokio::select! {
                _ = &mut detached => panic!("no reply yet"),
                _ = &mut survivor => panic!("no reply yet"),
                command = next_command(&mut peer) => sent.push(command),
            }
        }
        send_json(&mut peer, detach.clone()).await;
        let error = tokio::time::timeout(Duration::from_secs(1), &mut detached)
            .await
            .expect("a detached session must fail its commands at once")
            .unwrap_err();
        // The same error Chrome returns for a command to a missing session.
        assert!(
            error.cdp_context() == Some((Some("Fixture.detached"), Some(-32001)))
                && error.message() == "Session with given id not found.",
            "{error:?}"
        );
        let alive = sent.iter().find(|c| c["sessionId"] == "alive").unwrap();
        send_json(&mut peer, json!({"id":alive["id"],"result":{"ok":true}})).await;
        assert_eq!(survivor.await.unwrap()["ok"], true);
        if detach["method"] == "Target.detachedFromTarget" {
            assert_eq!(
                lifecycle.recv().await,
                Some(TargetLifecycle::Detached {
                    target_id: "t".into()
                })
            );
        }
        transport.close().await.unwrap();
    }
}

#[tokio::test]
async fn destroyed_targets_reach_the_lifecycle_channel_and_close_it_on_shutdown() {
    let (transport, mut peer) = pending_test_peer().await;
    let mut lifecycle = transport.watch_target_lifecycle();
    send_json(
        &mut peer,
        json!({"method":"Target.targetDestroyed","params":{"targetId":"t"}}),
    )
    .await;
    assert_eq!(
        lifecycle.recv().await,
        Some(TargetLifecycle::Destroyed {
            target_id: "t".into()
        })
    );
    drop(peer);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), lifecycle.recv())
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn blocked_commands_fail_clearly_and_honour_filter_cdp() {
    let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(30), true).await;
    let dispatch = CommandDispatch::new();
    for result in [
        transport
            .send::<_, Value>("Runtime.enable", &json!({}))
            .await,
        transport
            .send_to_session_with_dispatch::<_, Value>(
                &"s".into(),
                "Console.enable",
                &json!({}),
                &dispatch,
            )
            .await,
    ] {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("filter_cdp"), "{error}");
    }
    assert!(!dispatch.may_have_been_sent());
    let completion = CommandDispatch::new();
    assert!(transport
        .send_to_session_for_completion(&"s".into(), "Debugger.enable", &json!({}), &completion)
        .await
        .is_err());
    assert!(tokio::time::timeout(Duration::from_millis(20), peer.next())
        .await
        .is_err());
    transport.close().await.unwrap();

    let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(30), false).await;
    let params = json!({});
    let reply = async {
        let command = next_command(&mut peer).await;
        assert_eq!(command["method"], "Runtime.enable");
        send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    };
    let (result, ()) = tokio::join!(transport.send::<_, Value>("Runtime.enable", &params), reply);
    result.unwrap();
    transport.close().await.unwrap();
}

#[tokio::test]
async fn cdp_errors_keep_their_data_and_timeouts_name_method_and_id() {
    let (mut transport, mut peer) = pending_test_peer().await;
    let params = json!({});
    let reply = async {
        let command = next_command(&mut peer).await;
        send_json(&mut peer, json!({"id":command["id"],"error":{"code":-32602,"message":"Invalid parameters","data":"Failed to deserialize params.url"}})).await;
    };
    let (result, ()) = tokio::join!(transport.send::<_, Value>("Page.navigate", &params), reply);
    let error = result.unwrap_err();
    assert_eq!(
        error.cdp_context(),
        Some((Some("Page.navigate"), Some(-32602)))
    );
    assert_eq!(
        error.message(),
        "Invalid parameters: Failed to deserialize params.url"
    );
    transport.cmd_timeout = Duration::from_millis(20);
    let error = transport
        .send::<_, Value>("Fixture.silent", &params)
        .await
        .unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::Unresponsive, "{error:?}");
    let text = error.to_string();
    assert!(
        text.contains("Fixture.silent") && text.contains("id="),
        "{text}"
    );
    assert!(transport.pending.lock_unpoisoned().is_empty());
}

#[tokio::test]
async fn command_ids_wrap_within_their_range_and_skip_pending_ids() {
    assert_eq!(wrapping_next(1, 1, 3), 2);
    assert_eq!(wrapping_next(3, 1, 3), 1);
    assert_eq!(
        wrapping_next(AUTO_ID_MAX, AUTO_ID_MIN, AUTO_ID_MAX),
        AUTO_ID_MIN
    );
    const { assert!(COMMAND_ID_MAX < AUTO_ID_MIN) };
    const { assert!(AUTO_ID_MAX <= i32::MAX as u64) };

    let (transport, _peer) = pending_test_peer().await;
    transport.next_id.store(COMMAND_ID_MAX, Ordering::Relaxed);
    let (_, last) = transport
        .prepare_command(None, "Fixture.last", &json!({}), false)
        .unwrap();
    assert_eq!(last.registration.id, COMMAND_ID_MAX);
    // COMMAND_ID_MIN is now free again, but keep it pending to force a skip.
    let (sender, _receiver) = oneshot::channel();
    transport.pending.lock_unpoisoned().insert(
        COMMAND_ID_MIN,
        PendingRequest {
            sender,
            session: None,
            survives_crash: false,
            overdue: false,
        },
    );
    let (_, wrapped) = transport
        .prepare_command(None, "Fixture.wrapped", &json!({}), false)
        .unwrap();
    assert_eq!(wrapped.registration.id, COMMAND_ID_MIN + 1);
    transport.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn close_reaps_the_owned_child_on_a_blocking_thread() {
    let (transport, _peer) = pending_test_peer().await;
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    *transport.child.lock().unwrap() = Some(child);
    let runtime = RuntimeDirectory::create(None).unwrap();
    let path = runtime.path().to_owned();
    *transport.runtime.lock().unwrap() = Some(runtime);
    tokio::time::timeout(Duration::from_secs(5), transport.close())
        .await
        .unwrap()
        .unwrap();
    assert!(transport.child.lock().unwrap().is_none());
    assert!(transport.runtime.lock().unwrap().is_none());
    assert!(!path.exists());
    assert!(transport.wait_for_owned_exit(Duration::ZERO).await.unwrap());
}

#[tokio::test]
async fn a_crashed_session_fails_page_commands_until_navigation_replaces_its_renderer() {
    let (transport, mut peer) = pending_test_peer().await;
    let params = json!({});
    let crashed = transport.send_to_session_str::<_, Value>("crashed", "Runtime.evaluate", &params);
    let survivor = transport.send_to_session_str::<_, Value>("alive", "Runtime.evaluate", &params);
    tokio::pin!(crashed, survivor);
    let mut sent = Vec::new();
    for _ in 0..2 {
        tokio::select! {
            _ = &mut crashed => panic!("no reply yet"),
            _ = &mut survivor => panic!("no reply yet"),
            command = next_command(&mut peer) => sent.push(command),
        }
    }
    // Only main-frame documents count.
    for frame in [
        json!({"id":"main"}),
        json!({"id":"child","parentId":"main"}),
    ] {
        send_json(
            &mut peer,
            json!({"method":"Page.frameNavigated","sessionId":"crashed","params":{"frame":frame}}),
        )
        .await;
    }
    send_json(
        &mut peer,
        json!({"method":"Inspector.targetCrashed","sessionId":"crashed","params":{}}),
    )
    .await;
    let error = tokio::time::timeout(Duration::from_secs(1), &mut crashed)
        .await
        .expect("a crash must fail the session's commands at once")
        .unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::TargetCrashed, "{error:?}");
    assert_eq!(transport.document_epoch("crashed"), 1);
    assert_eq!(transport.document_epoch("alive"), 0);

    // Chrome later detaches the crashed tab's inspector, typically when
    // another tab navigates; the session lives on and stays crashed.
    send_json(
        &mut peer,
        json!({"method":"Inspector.detached","sessionId":"crashed","params":{"reason":"Render process gone."}}),
    )
    .await;

    // Refused before reaching Chrome, whose renderer would never answer.
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        transport.send_to_session_str::<_, Value>("crashed", "DOM.getDocument", &params),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::TargetCrashed, "{error:?}");

    // Navigation still goes out, and Chrome's recovery event lifts the block.
    let url = json!({"url":"about:blank"});
    let navigate = transport.send_to_session_str::<_, Value>("crashed", "Page.navigate", &url);
    tokio::pin!(navigate);
    let command = tokio::select! {
        _ = &mut navigate => panic!("no reply yet"),
        command = next_command(&mut peer) => command,
    };
    assert_eq!(command["method"], "Page.navigate");
    send_json(
        &mut peer,
        json!({"method":"Inspector.targetReloadedAfterCrash","sessionId":"crashed","params":{}}),
    )
    .await;
    send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
    navigate.await.unwrap();
    let evaluate =
        transport.send_to_session_str::<_, Value>("crashed", "Runtime.evaluate", &params);
    tokio::pin!(evaluate);
    let command = tokio::select! {
        _ = &mut evaluate => panic!("no reply yet"),
        command = next_command(&mut peer) => command,
    };
    send_json(&mut peer, json!({"id":command["id"],"result":{"ok":true}})).await;
    assert_eq!(evaluate.await.unwrap()["ok"], true);

    let alive = sent.iter().find(|c| c["sessionId"] == "alive").unwrap();
    send_json(&mut peer, json!({"id":alive["id"],"result":{"ok":true}})).await;
    assert_eq!(survivor.await.unwrap()["ok"], true);
    transport.close().await.unwrap();
}

/// A renderer command waits past its probe delay; the page answers the
/// liveness probe, so the command keeps waiting and gets its late reply.
#[tokio::test]
async fn a_live_page_keeps_a_slow_command_waiting() {
    let (mut transport, mut peer) = pending_test_peer().await;
    transport.probe = crate::cdp::transport::ProbeTiming {
        after: Duration::from_millis(30),
        timeout: Duration::from_millis(200),
    };
    let params = json!({});
    let peer_side = async {
        let command = next_command(&mut peer).await;
        let probe = next_command(&mut peer).await;
        assert_eq!(probe["method"], "Runtime.evaluate");
        assert_eq!(probe["sessionId"], "s");
        send_json(
            &mut peer,
            json!({"id":probe["id"],"result":{"result":{"type":"number","value":0}}}),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        send_json(&mut peer, json!({"id":command["id"],"result":{"ok":true}})).await;
    };
    let (result, ()) = tokio::join!(
        transport.send_to_session_str::<_, Value>("s", "DOM.slow", &params),
        peer_side
    );
    assert_eq!(result.unwrap(), json!({"ok":true}));
}

/// A page that answers neither the command nor the probe fails with
/// `unresponsive` long before the command deadline.
#[tokio::test]
async fn a_hung_page_fails_unresponsive_before_the_deadline() {
    let (mut transport, mut peer) = pending_test_peer().await;
    transport.probe = crate::cdp::transport::ProbeTiming {
        after: Duration::from_millis(30),
        timeout: Duration::from_millis(30),
    };
    let params = json!({});
    let started = std::time::Instant::now();
    let send = transport.send_to_session_str::<_, Value>("s", "DOM.hung", &params);
    let peer_side = async {
        let _command = next_command(&mut peer).await;
        let _probe = next_command(&mut peer).await;
        std::future::pending::<()>().await;
    };
    let error = tokio::select! {
        result = send => result.unwrap_err(),
        () = peer_side => unreachable!(),
    };
    assert_eq!(error.code(), crate::ErrorCode::Unresponsive, "{error:?}");
    assert!(error.to_string().contains("DOM.hung"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(transport.pending.lock_unpoisoned().is_empty());
}

/// An iframe counts as silent only while the browser answers, and only until
/// its own answer comes or nobody waits for it.
#[tokio::test]
async fn an_iframe_is_silent_only_beside_a_browser_that_answers() {
    let (mut transport, mut peer) = pending_test_peer().await;
    transport.probe.timeout = Duration::from_secs(1);
    let patience = crate::cdp::transport::ProbeTiming {
        after: Duration::from_millis(30),
        timeout: Duration::from_millis(30),
    };
    let ask = || transport.ask_frame::<Value>("s", "Page.getFrameTree", patience);
    // Answers the browser's commands, or nothing, until the question ends.
    let mut asked = json!(null);
    for browser_answers in [true, false] {
        let peer_side = async {
            loop {
                let Ok(command) =
                    tokio::time::timeout(Duration::from_secs(1), next_command(&mut peer)).await
                else {
                    continue;
                };
                if command["method"] == "Page.getFrameTree" {
                    asked = command["id"].clone();
                } else if browser_answers && command["sessionId"].is_null() {
                    send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
                }
            }
        };
        let answer = tokio::select! {
            answer = ask() => answer,
            () = peer_side => unreachable!(),
        };
        if browser_answers {
            let question = answer.unwrap().expect_err("no answer was sent");
            assert!(transport.is_silent("s"));
            assert!(!transport.is_silent("other"));
            let params = json!({});
            let refused = transport.send_to_session_str::<_, Value>("s", "DOM.enable", &params);
            let refused = refused.await.unwrap_err();
            assert_eq!(refused.code(), crate::ErrorCode::Unresponsive);
            let late = vec![json!({"id":asked,"sessionId":"s","result":{}})];
            settle(&transport, &mut peer, late).await;
            assert!(!transport.is_silent("s"));
            drop(question);
        } else {
            let error = answer.err().expect("the whole browser is silent");
            assert_eq!(error.code(), crate::ErrorCode::Unresponsive);
            assert!(!transport.is_silent("s"));
        }
    }
    assert!(transport.pending.lock_unpoisoned().is_empty());
}

/// Browser-side commands are never probed: the renderer does not answer them.
#[tokio::test]
async fn browser_side_commands_are_not_probed() {
    let (mut transport, mut peer) = pending_test_peer().await;
    transport.probe = crate::cdp::transport::ProbeTiming {
        after: Duration::from_millis(10),
        timeout: Duration::from_millis(10),
    };
    let params = json!({});
    let peer_side = async {
        let command = next_command(&mut peer).await;
        assert_eq!(command["method"], "Page.navigate");
        tokio::time::sleep(Duration::from_millis(80)).await;
        send_json(
            &mut peer,
            json!({"id":command["id"],"result":{"frameId":"f"}}),
        )
        .await;
    };
    let (result, ()) = tokio::join!(
        transport.send_to_session_str::<_, Value>("s", "Page.navigate", &params),
        peer_side
    );
    assert_eq!(result.unwrap(), json!({"frameId":"f"}));
}

/// The attach route gets every attach and detach, however many other events
/// pour out around them, and nothing else.
#[tokio::test]
async fn the_attach_route_sees_only_attachments_through_a_flood() {
    let (transport, mut peer) = pending_test_peer().await;
    let mut route = transport.subscribe_attachments();
    for index in 0..6000 {
        send_json(
            &mut peer,
            json!({"method":"Network.dataReceived","params":{"i":index}}),
        )
        .await;
        if index % 2000 == 0 {
            send_json(&mut peer, json!({"method":"Target.attachedToTarget","sessionId":"p","params":{"sessionId":format!("c{index}")}})).await;
        }
    }
    send_json(
        &mut peer,
        json!({"method":"Target.detachedFromTarget","params":{"sessionId":"c0"}}),
    )
    .await;
    let mut seen = Vec::new();
    while seen.len() < 4 {
        let event = tokio::time::timeout(Duration::from_secs(5), route.recv())
            .await
            .unwrap()
            .unwrap();
        seen.push((event.method.clone(), event.params["sessionId"].clone()));
    }
    assert_eq!(seen[0], ("Target.attachedToTarget".to_owned(), json!("c0")));
    assert_eq!(
        seen[2],
        ("Target.attachedToTarget".to_owned(), json!("c4000"))
    );
    assert_eq!(
        seen[3],
        ("Target.detachedFromTarget".to_owned(), json!("c0"))
    );
    assert!(route.try_recv().is_err());
}

#[tokio::test]
async fn the_reader_tracks_each_sessions_open_dialog() {
    let (transport, mut peer) = pending_test_peer().await;
    let opened = transport.dialog_opened("page");
    tokio::pin!(opened);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut opened)
            .await
            .is_err(),
        "no dialog yet"
    );
    send_json(
        &mut peer,
        json!({"method":"Page.javascriptDialogOpening","sessionId":"page","params":{
            "url":"http://a.test/","message":"name?","type":"prompt",
            "hasBrowserHandler":false,"defaultPrompt":"anon"}}),
    )
    .await;
    let dialog = tokio::time::timeout(Duration::from_secs(1), &mut opened)
        .await
        .expect("the opening wakes a waiter");
    assert_eq!(dialog.kind, crate::DialogKind::Prompt);
    assert_eq!(dialog.message, "name?");
    assert_eq!(dialog.url, "http://a.test/");
    assert_eq!(dialog.default_prompt.as_deref(), Some("anon"));
    assert_eq!(transport.dialog("other"), None);

    let gone = transport.dialog_gone("page");
    tokio::pin!(gone);
    send_json(
        &mut peer,
        json!({"method":"Page.javascriptDialogClosed","sessionId":"page","params":{
            "result":true,"userInput":"x"}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(1), &mut gone)
        .await
        .expect("the close wakes a waiter");
    assert_eq!(transport.dialog("page"), None);

    // A crash takes the dialog with the renderer.
    send_json(
        &mut peer,
        json!({"method":"Page.javascriptDialogOpening","sessionId":"page","params":{
            "url":"","message":"","type":"beforeunload","hasBrowserHandler":false}}),
    )
    .await;
    let dialog = tokio::time::timeout(Duration::from_secs(1), transport.dialog_opened("page"))
        .await
        .unwrap();
    assert_eq!(dialog.kind, crate::DialogKind::BeforeUnload);
    assert_eq!(dialog.default_prompt, None);
    send_json(
        &mut peer,
        json!({"method":"Inspector.targetCrashed","sessionId":"page","params":{}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(1), transport.dialog_gone("page"))
        .await
        .unwrap();
}

/// Sends `events`, then answers a browser command sent after them: once it
/// returns, the reader has read every event.
async fn settle(transport: &Transport, peer: &mut WebSocketStream<TcpStream>, events: Vec<Value>) {
    for event in events {
        send_json(peer, event).await;
    }
    let params = json!({});
    let reply = async {
        let command = next_command(peer).await;
        send_json(peer, json!({"id":command["id"],"result":{}})).await;
    };
    let (result, ()) = tokio::join!(
        transport.send::<_, Value>("Browser.getVersion", &params),
        reply
    );
    result.unwrap();
}

#[tokio::test]
async fn the_reader_tracks_navigations_until_they_commit_or_stop() {
    let (transport, mut peer) = pending_test_peer().await;
    let started = |frame: &str, url: &str| {
        json!({"method":"Page.frameStartedNavigating","sessionId":"page",
            "params":{"frameId":frame,"url":url,"loaderId":"L","navigationType":"differentDocument"}})
    };
    let event = |method: &str, frame: &str| json!({"method":method,"sessionId":"page","params":{"frameId":frame}});

    settle(
        &transport,
        &mut peer,
        vec![
            started("main", "http://a.test/slow"),
            started("child", "http://b.test/"),
        ],
    )
    .await;
    assert_eq!(
        transport
            .pending_navigation("page", Some("main"))
            .as_deref(),
        Some("http://a.test/slow")
    );
    assert_eq!(transport.pending_navigation("other", None), None);

    // A commit ends it; so do a same-document navigation, a stop and a detach.
    settle(
        &transport,
        &mut peer,
        vec![json!({"method":"Page.frameNavigated","sessionId":"page",
        "params":{"frame":{"id":"main","loaderId":"L","url":"http://a.test/slow"}}})],
    )
    .await;
    assert_eq!(transport.pending_navigation("page", Some("main")), None);
    assert_eq!(transport.document_epoch("page"), 1);
    assert_eq!(
        transport.pending_navigation("page", None).as_deref(),
        Some("http://b.test/")
    );
    for end in [
        "Page.navigatedWithinDocument",
        "Page.frameStoppedLoading",
        "Page.frameDetached",
    ] {
        settle(
            &transport,
            &mut peer,
            vec![started("child", "http://b.test/"), event(end, "child")],
        )
        .await;
        assert_eq!(transport.pending_navigation("page", None), None, "{end}");
    }

    // A crash takes the renderer's navigations with it.
    settle(
        &transport,
        &mut peer,
        vec![
            started("main", "http://a.test/"),
            json!({"method":"Inspector.targetCrashed","sessionId":"page","params":{}}),
        ],
    )
    .await;
    assert_eq!(transport.pending_navigation("page", None), None);
}

#[tokio::test]
async fn a_page_is_leaving_from_its_request_until_the_navigation_starts_or_is_cancelled() {
    let (transport, mut peer) = pending_test_peer().await;
    let event =
        |method: &str, params: Value| json!({"method":method,"sessionId":"page","params":params});
    let asked = |frame: &str, disposition: &str| {
        let params = json!({"frameId":frame,"reason":"formSubmissionPost","url":"http://a.test/",
            "disposition":disposition});
        event("Page.frameRequestedNavigation", params)
    };
    let of = |method: &str| event(method, json!({"frameId":"main"}));
    let asked_at = || {
        let sessions = transport.sessions.lock_unpoisoned();
        sessions.requested_at("page", "main")
    };

    // Neither a frame of the page nor a new tab takes the page away.
    let others = vec![asked("child", "currentTab"), asked("main", "newTab")];
    settle(&transport, &mut peer, others).await;
    assert_eq!(asked_at(), None);

    for end in [
        of("Page.frameStartedNavigating"),
        of("Page.frameClearedScheduledNavigation"),
        event("Page.frameNavigated", json!({"frame":{"id":"main"}})),
        of("Page.frameDetached"),
        event("Inspector.targetCrashed", json!({})),
        json!({"method":"Target.detachedFromTarget","params":{"sessionId":"page"}}),
    ] {
        settle(&transport, &mut peer, vec![asked("main", "currentTab")]).await;
        assert!(asked_at().is_some(), "before {end}");
        settle(&transport, &mut peer, vec![end.clone()]).await;
        assert_eq!(asked_at(), None, "after {end}");
    }

    // The load it replaces stops first, and its handler may push a state.
    let first = vec![
        asked("main", "currentTab"),
        of("Page.frameStoppedLoading"),
        of("Page.navigatedWithinDocument"),
    ];
    settle(&transport, &mut peer, first).await;
    let first = asked_at().expect("still asked for");

    // Nothing more is heard of it: it no longer counts after a while.
    let expiry = async {
        while transport.is_leaving("page", "main") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), expiry)
        .await
        .expect("the wait is bounded");

    // A dialog that asks whether to leave held it: the time starts when it closes.
    let dialog = json!({"url":"","message":"","type":"beforeunload","hasBrowserHandler":false});
    let dialog = vec![
        event("Page.javascriptDialogOpening", dialog),
        event("Page.javascriptDialogClosed", json!({"result":true})),
    ];
    settle(&transport, &mut peer, dialog).await;
    assert!(asked_at().expect("still asked for") > first);
}
