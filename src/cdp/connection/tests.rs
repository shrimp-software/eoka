use super::*;
use crate::test_support::launch_chrome;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// A mock Chrome that answers commands through `answer` and reports them.
/// Events are injected through the returned sender.
async fn mock(
    answer: impl Fn(&Value) -> std::result::Result<Value, Value> + Send + 'static,
) -> (
    Connection,
    mpsc::UnboundedReceiver<Value>,
    mpsc::UnboundedSender<Value>,
) {
    let (url, peer) = crate::cdp::test_peer::listen().await;
    let (seen, commands) = mpsc::unbounded_channel();
    let (inject, mut injected) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut peer = peer.await.unwrap();
        loop {
            tokio::select! {
                message = peer.next() => {
                    let Some(Ok(Message::Text(text))) = message else { break };
                    let command: Value = serde_json::from_str(&text).unwrap();
                    let reply = match answer(&command) {
                        Ok(result) => json!({"id":command["id"],"result":result}),
                        Err(error) => json!({"id":command["id"],"error":error}),
                    };
                    let _ = seen.send(command);
                    if peer.send(Message::Text(reply.to_string().into())).await.is_err() { break }
                }
                event = injected.recv() => {
                    let Some(event) = event else { break };
                    if peer.send(Message::Text(event.to_string().into())).await.is_err() { break }
                }
            }
        }
    });
    let transport = Transport::connect(
        &url,
        Duration::from_secs(5),
        crate::cdp::CommandFilter::BlockDetectable,
    )
    .await
    .unwrap();
    (Connection::new(transport), commands, inject)
}

fn attach_answer(command: &Value) -> std::result::Result<Value, Value> {
    match command["method"].as_str().unwrap() {
        "Target.attachToTarget" => Ok(json!({
            "sessionId": format!("session-{}", command["params"]["targetId"].as_str().unwrap())
        })),
        "Target.getTargetInfo" if command["params"]["targetId"] == "alive" => {
            Ok(json!({"targetInfo":{"targetId":"alive"}}))
        }
        "Target.getTargetInfo" => {
            Err(json!({"code":-32602,"message":"No target with given id found"}))
        }
        "Page.getFrameTree" => Ok(json!({"frameTree":{"frame":{"id":"main","loaderId":"loader"}}})),
        _ => Ok(json!({})),
    }
}

fn known(connection: &Connection, target: &str) -> bool {
    connection.targets.lock().unwrap().contains_key(target)
}

async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition must hold before the deadline");
}

#[tokio::test]
async fn destroyed_and_confirmed_closed_targets_release_their_state() {
    let (connection, mut commands, inject) = mock(attach_answer).await;
    for target in ["destroyed", "closed", "alive"] {
        connection.attach_to_target(target).await.unwrap();
        assert!(known(&connection, target));
    }
    while commands.try_recv().is_ok() {}

    inject
        .send(json!({"method":"Target.targetDestroyed","params":{"targetId":"destroyed"}}))
        .unwrap();
    until(|| !known(&connection, "destroyed")).await;

    // A detached session of a live target keeps its state.
    inject
        .send(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"helper","targetId":"alive"}}))
        .unwrap();
    let probe = tokio::time::timeout(Duration::from_secs(2), commands.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(probe["method"], "Target.getTargetInfo");
    assert_eq!(probe["params"]["targetId"], "alive");

    // A site-closed tab: the session detaches and the target no longer exists.
    inject
        .send(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"session-closed","targetId":"closed"}}))
        .unwrap();
    until(|| !known(&connection, "closed")).await;
    assert!(known(&connection, "alive"));

    // Unknown targets are not probed.
    while commands.try_recv().is_ok() {}
    inject
        .send(json!({"method":"Target.detachedFromTarget","params":{"sessionId":"x","targetId":"unknown"}}))
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), commands.recv())
            .await
            .is_err()
    );
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn failed_network_monitor_is_recreated_on_the_next_setup() {
    let (connection, mut commands, inject) = mock(attach_answer).await;
    let session = connection.attach_to_target("page").await.unwrap();
    connection.monitor_network("page", true).await.unwrap();
    let first = session.target.monitor.lock().await.clone().unwrap();
    assert!(!first.failed());
    // An existing healthy monitor is reused.
    connection.monitor_network("page", true).await.unwrap();
    assert!(Arc::ptr_eq(
        &first,
        session.target.monitor.lock().await.as_ref().unwrap()
    ));
    while commands.try_recv().is_ok() {}
    // The monitor attaches its own session to the same target.
    inject
        .send(json!({"method":"Inspector.detached","sessionId":"session-page","params":{"reason":"test"}}))
        .unwrap();
    until(|| first.failed()).await;
    drop(first);
    connection.monitor_network("page", true).await.unwrap();
    let second = session.target.monitor.lock().await.clone().unwrap();
    assert!(!second.failed());
    let mut methods = Vec::new();
    while let Ok(command) = commands.try_recv() {
        methods.push(command["method"].as_str().unwrap().to_owned());
    }
    assert!(
        methods.iter().any(|m| m == "Target.attachToTarget"),
        "{methods:?}"
    );
    connection.disconnect().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_target_state_is_released_when_tabs_close_outside_eoka() {
    let browser = launch_chrome().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let session = page.session().clone();
    let registry = Arc::clone(&session.targets);
    let other = browser.new_page("about:blank").await.unwrap();
    let other_id = other.target_id().as_str().to_owned();
    assert!(registry.lock().unwrap().contains_key(&other_id));
    // Closed by the page itself would look the same: eoka never sees closeTarget.
    session
        .transport()
        .send::<_, Value>("Target.closeTarget", &json!({"targetId": other_id}))
        .await
        .unwrap();
    until(|| !registry.lock().unwrap().contains_key(&other_id)).await;
    assert!(registry
        .lock()
        .unwrap()
        .contains_key(page.target_id().as_str()));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_removed_out_of_process_frame_releases_its_target_state() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..n]);
                let body = if request.starts_with("GET /top") {
                    format!("<iframe id=f src='http://localhost:{port}/frame'></iframe>")
                } else {
                    "frame".to_owned()
                };
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    let browser = launch_chrome().await;
    let page = browser
        .new_page(&format!("http://127.0.0.1:{port}/top"))
        .await
        .unwrap();
    let session = page.session().clone();
    let frame = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let targets: Value = session
                .transport()
                .send("Target.getTargets", &json!({}))
                .await
                .unwrap();
            if let Some(id) = targets["targetInfos"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["type"] == "iframe" && t["parentId"] == page.target_id().as_str())
                .and_then(|t| t["targetId"].as_str())
            {
                break id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the cross-site frame must be out of process");
    session.attach_frame_target(&frame).await.unwrap();
    assert!(session.targets.lock().unwrap().contains_key(&frame));
    page.eval("document.getElementById('f').remove()")
        .discard()
        .await
        .unwrap();
    until(|| !session.targets.lock().unwrap().contains_key(&frame)).await;
    browser.close().await.unwrap();
}

/// The child-setup listener sets up a child attached under its page and
/// ends when its attach route closes.
#[tokio::test]
async fn the_child_listener_sets_up_attached_children_and_ends_with_its_route() {
    let (connection, mut commands, _inject) = mock(attach_answer).await;
    let transport = Arc::clone(connection.transport());
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let setup = Arc::new(page::ChildSetup {
        frame: Vec::new(),
        own_proxy: false,
        proxy_auth: None,
        worker: Vec::new(),
    });
    let listener = tokio::spawn(page::child_listener(
        receiver,
        Arc::downgrade(&transport),
        "root".into(),
        setup,
    ));
    let event = crate::cdp::CdpEvent {
        method: "Target.attachedToTarget".into(),
        params: json!({"sessionId":"child","targetInfo":{"type":"iframe"}}),
        session_id: Some("root".into()),
    };
    events.send(Arc::new(event)).unwrap();
    loop {
        let command = tokio::time::timeout(Duration::from_secs(2), commands.recv())
            .await
            .expect("the attached child must be set up")
            .unwrap();
        if command["sessionId"] == "child" && command["method"] == "Runtime.runIfWaitingForDebugger"
        {
            break;
        }
    }
    drop(events);
    tokio::time::timeout(Duration::from_secs(2), listener)
        .await
        .expect("a closed route ends the listener")
        .unwrap();
}

/// What a client asks of new pages is browser-wide, so
/// what a client leaves set when it stops running decides whether the others
/// can open pages.
mod new_pages {
    use super::*;

    /// Wait for the next command that is not a reply to the listener's setup.
    async fn next(commands: &mut mpsc::UnboundedReceiver<Value>) -> Value {
        tokio::time::timeout(Duration::from_secs(20), commands.recv())
            .await
            .expect("a command")
            .unwrap()
    }

    /// Connect a client with new-target setup to a Chrome started with
    /// `command_line`, and wait for its setup.
    async fn client(
        command_line: &'static str,
    ) -> (
        Connection,
        mpsc::UnboundedReceiver<Value>,
        mpsc::UnboundedSender<Value>,
    ) {
        let (connection, mut commands, inject) =
            mock(move |command| match command["method"].as_str().unwrap() {
                "Target.getBrowserContexts" => Ok(json!({"defaultBrowserContextId":"default"})),
                "Target.attachToBrowserTarget" => Ok(json!({"sessionId":"workers"})),
                "SystemInfo.getInfo" => Ok(json!({"commandLine": command_line})),
                _ => attach_answer(command),
            })
            .await;
        let setup = Arc::new(page::ChildSetup {
            frame: vec![("Setup.frame", json!({}))],
            own_proxy: false,
            proxy_auth: None,
            worker: vec![("Setup.worker", json!({}))],
        });
        let own = Arc::clone(&setup);
        set_up_new_targets(
            connection.transport(),
            setup,
            Arc::new(move |context| (context == "own").then(|| Arc::clone(&own))),
            PopupTargets::default(),
        )
        .await
        .unwrap();
        let mut attached = Vec::new();
        while attached.len() < 2 {
            let command = next(&mut commands).await;
            if command["method"] == "Target.setAutoAttach" {
                assert_eq!(command["params"]["waitForDebuggerOnStart"], true);
                attached.push((
                    command["sessionId"].clone(),
                    command["params"]["filter"][0]["type"].clone(),
                ));
            }
        }
        // Only the shared workers' session asks for them.
        attached.sort_by_key(|(session, _)| session.is_string());
        assert_eq!(
            attached,
            [
                (Value::Null, json!("page")),
                (json!("workers"), json!("shared_worker"))
            ]
        );
        assert_eq!(next(&mut commands).await["method"], "SystemInfo.getInfo");
        // Its reply decides: wait until the client has seen it.
        connection.version().await.unwrap();
        next(&mut commands).await;
        (connection, commands, inject)
    }

    /// Let 11 seconds pass for the client.
    async fn idle() {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
    }

    async fn use_page(connection: &Connection) {
        connection
            .transport()
            .send_to_session_str::<_, Value>("page", "Input.test", &json!({}))
            .await
            .unwrap();
    }

    /// The methods sent so far, with what each auto-attach says about holding.
    async fn sent(
        connection: &Connection,
        commands: &mut mpsc::UnboundedReceiver<Value>,
    ) -> Vec<String> {
        // Commands are answered in order: this one is the last.
        connection.transport().target_info("alive").await.unwrap();
        let mut sent = Vec::new();
        loop {
            let command = next(commands).await;
            match command["method"].as_str().unwrap() {
                "Target.getTargetInfo" => return sent,
                "Target.setAutoAttach" => {
                    assert!(command.get("sessionId").is_none(), "{command}");
                    sent.push(format!(
                        "hold={}",
                        command["params"]["waitForDebuggerOnStart"]
                    ));
                }
                method => sent.push(method.to_owned()),
            }
        }
    }

    #[tokio::test]
    async fn an_idle_headless_client_lets_go_and_holds_again_before_its_next_page_command() {
        let (connection, mut commands, inject) = client("chrome --headless=new --mute-audio").await;
        use_page(&connection).await;
        assert_eq!(sent(&connection, &mut commands).await, ["Input.test"]);

        idle().await;
        until(|| connection.transport().new_pages().is_released()).await;
        assert_eq!(sent(&connection, &mut commands).await, ["hold=false"]);

        // Resuming another client's page is no use of this one's.
        inject
            .send(json!({"method":"Target.attachedToTarget","params":{
                "sessionId":"theirs", "waitingForDebugger":true,
                "targetInfo":{"targetId":"t","type":"page","browserContextId":"other"}}}))
            .unwrap();
        assert_eq!(
            next(&mut commands).await["method"],
            "Runtime.runIfWaitingForDebugger"
        );
        assert!(connection.transport().new_pages().is_released());

        use_page(&connection).await;
        use_page(&connection).await;
        assert_eq!(
            sent(&connection, &mut commands).await,
            ["hold=true", "Input.test", "Input.test"]
        );
        connection.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn a_client_whose_pages_may_open_popups_unasked_never_lets_go() {
        for command_line in [
            "chrome --ozone-override-screen-size=1920,1080",
            "chrome --headless=new --disable-popup-blocking",
            "",
        ] {
            let (connection, mut commands, _inject) = client(command_line).await;
            idle().await;
            assert!(
                !connection.transport().release_new_pages(),
                "{command_line}"
            );
            assert!(sent(&connection, &mut commands).await.is_empty());
            connection.disconnect().await.unwrap();
        }
    }

    #[cfg(feature = "cdp-proxy")]
    #[tokio::test]
    async fn serving_the_cdp_proxy_holds_new_pages_for_good() {
        let (connection, mut commands, _inject) = client("chrome --headless").await;
        idle().await;
        until(|| connection.transport().new_pages().is_released()).await;
        connection.transport().always_hold_new_pages();
        idle().await;
        assert!(!connection.transport().release_new_pages());
        assert_eq!(
            sent(&connection, &mut commands).await,
            ["hold=false", "hold=true"]
        );
        connection.disconnect().await.unwrap();
    }

    /// `(target, context, opener reachable, waiting)` in, commands to its
    /// session out.
    #[tokio::test]
    async fn a_popup_is_set_up_or_left_to_its_owner() {
        let (connection, mut commands, inject) = client("chrome --headless").await;
        let open = |target: &str, context: &str, reachable: bool, waiting: bool| {
            inject
                .send(json!({"method":"Target.attachedToTarget","params":{
                    "sessionId":format!("s-{target}"), "waitingForDebugger":waiting,
                    "targetInfo":{"targetId":target,"type":"page","browserContextId":context,
                        "openerId":"opener","canAccessOpener":reachable}}}))
                .unwrap();
        };
        // Open before this client connected: never touched.
        open("old", "own", true, false);
        open("theirs-linked", "other", true, true);
        open("theirs", "other", false, true);
        let command = next(&mut commands).await;
        assert_eq!(
            (command["sessionId"].as_str(), command["method"].as_str()),
            (Some("s-theirs"), Some("Runtime.runIfWaitingForDebugger")),
            "a popup its owner must release first was resumed"
        );
        open("ours", "own", true, true);
        for method in [
            "Setup.frame",
            "Target.setAutoAttach",
            "Runtime.runIfWaitingForDebugger",
        ] {
            let command = next(&mut commands).await;
            assert_eq!(command["sessionId"], "s-ours");
            assert_eq!(command["method"], method);
        }
        // Its owner never came.
        let command = next(&mut commands).await;
        assert_eq!(command["sessionId"], "s-theirs-linked");
        assert_eq!(command["method"], "Runtime.runIfWaitingForDebugger");
        connection.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn a_shared_worker_is_set_up_or_left_to_its_owner() {
        let (connection, mut commands, inject) = client("chrome --headless").await;
        idle().await;
        until(|| connection.transport().new_pages().is_released()).await;
        assert_eq!(sent(&connection, &mut commands).await, ["hold=false"]);
        let start = |target: &str, context: &str| {
            inject
                .send(json!({"method":"Target.attachedToTarget","sessionId":"workers","params":{
                    "sessionId":format!("s-{target}"), "waitingForDebugger":true,
                    "targetInfo":{"targetId":target,"type":"shared_worker","browserContextId":context}}}))
                .unwrap();
        };
        start("theirs", "other");
        let command = next(&mut commands).await;
        assert_eq!(command["method"], "Target.detachFromTarget");
        assert_eq!(command["sessionId"], "workers");
        assert_eq!(command["params"]["sessionId"], "s-theirs");
        assert!(connection.transport().new_pages().is_released());

        start("ours", "own");
        let mut order = Vec::new();
        for _ in 0..6 {
            let command = next(&mut commands).await;
            order.push((
                command["sessionId"].as_str().unwrap_or("-").to_owned(),
                command["method"].as_str().unwrap().to_owned(),
            ));
        }
        let order: Vec<_> = order
            .iter()
            .map(|(s, m)| (s.as_str(), m.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                ("-", "Target.setAutoAttach"),
                ("s-ours", "Setup.worker"),
                ("s-ours", "Runtime.runIfWaitingForDebugger"),
                ("-", "Target.attachToTarget"),
                ("session-ours", "Runtime.runIfWaitingForDebugger"),
                ("-", "Target.detachFromTarget"),
            ]
        );
        // Its owner never came.
        assert_eq!(next(&mut commands).await["params"]["targetId"], "theirs");
        let command = next(&mut commands).await;
        assert_eq!(command["sessionId"], "session-theirs");
        assert_eq!(command["method"], "Runtime.runIfWaitingForDebugger");
        connection.disconnect().await.unwrap();
    }
}
