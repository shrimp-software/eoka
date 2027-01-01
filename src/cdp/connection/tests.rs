use super::*;
use crate::test_support::launch_chrome;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashSet;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// What a [`mock`] returns for a command that it leaves unanswered.
const UNANSWERED: &str = "unanswered";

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
                        Ok(result) if result == UNANSWERED => {
                            let _ = seen.send(command);
                            continue;
                        }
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
    let listener = tokio::spawn(page::child_listener(
        receiver,
        Arc::downgrade(&transport),
        "root".into(),
        child_setup(),
        Arc::default(),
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

/// Chrome can apply this setting after a resume that was sent behind it, and the
/// iframe's first scripts then run.
#[tokio::test]
async fn an_iframe_starts_once_it_has_answered_that_scripts_are_off() {
    const OFF: &str = "Emulation.setScriptExecutionDisabled";
    let (connection, mut commands, inject) = mock(|command| {
        if command["sessionId"] == "child" && command["method"] == OFF {
            return Ok(UNANSWERED.into());
        }
        attach_answer(command)
    })
    .await;
    let page = connection.attach_to_target("main").await.unwrap();
    page.set_up_children(child_setup()).await.unwrap();
    page.set_script_execution_disabled(true).await.unwrap();
    inject
        .send(iframe_attached("session-main", "frame", "child", "main"))
        .unwrap();
    let off = loop {
        let command = commands.recv().await.unwrap();
        if command["sessionId"] == "child" {
            break command;
        }
    };
    assert_eq!(off["method"], OFF);
    // Whatever was sent with it comes before this.
    connection.transport().target_info("alive").await.unwrap();
    assert_eq!(
        commands.recv().await.unwrap()["method"],
        "Target.getTargetInfo"
    );
    inject.send(json!({"id": off["id"], "result": {}})).unwrap();
    for method in ["Target.setAutoAttach", "Runtime.runIfWaitingForDebugger"] {
        let command = commands.recv().await.unwrap();
        assert_eq!(command["sessionId"], "child");
        assert_eq!(command["method"], method);
    }
}

/// An attach event for the iframe `target`, whose owner element is in the
/// frame `parent` of `source`'s process.
fn iframe_attached(source: &str, target: &str, session: &str, parent: &str) -> Value {
    json!({
        "method": "Target.attachedToTarget", "sessionId": source,
        "params": {
            "sessionId": session,
            "targetInfo": {"type": "iframe", "targetId": target, "parentFrameId": parent},
        },
    })
}

fn child_setup() -> Arc<page::ChildSetup> {
    Arc::new(page::ChildSetup {
        frame: Vec::new(),
        own_proxy: false,
        proxy_auth: None,
        worker: Vec::new(),
    })
}

#[tokio::test]
async fn held_frames_end_with_their_session_its_parent_or_a_crash() {
    let (connection, _commands, inject) = mock(attach_answer).await;
    let page = connection.attach_to_target("main").await.unwrap();
    page.set_up_children(child_setup()).await.unwrap();
    let held = |id: &str| page.held_frame(id).is_some();
    for (source, target, parent) in [
        ("session-main", "a", "main"),
        ("s-a", "b", "a-local"),
        ("session-main", "c", "main"),
        // Another page's frame.
        ("session-other", "d", "other"),
        ("session-main", "e", "main"),
    ] {
        inject
            .send(iframe_attached(
                source,
                target,
                &format!("s-{target}"),
                parent,
            ))
            .unwrap();
        // Chrome reports an iframe's own iframes once its setup asked for them.
        if source != "session-other" {
            until(|| held(target)).await;
        }
    }
    assert!(!held("d"));
    let nested = page.held_frame("b").unwrap();
    assert_eq!(nested.session.session_id().as_str(), "s-b");
    assert_eq!(nested.parent.session_id().as_str(), "s-a");
    assert_eq!(nested.parent_frame, "a-local");

    inject
        .send(json!({"method":"Inspector.targetCrashed","sessionId":"s-c","params":{}}))
        .unwrap();
    until(|| !held("c")).await;
    // `a` leaves its process: Chrome ends the sessions attached through it.
    inject
        .send(json!({
            "method": "Target.detachedFromTarget", "sessionId": "session-main",
            "params": {"sessionId": "s-a", "targetId": "a"},
        }))
        .unwrap();
    until(|| !held("a") && !held("b")).await;
}

#[tokio::test]
async fn a_frame_that_left_its_held_session_is_looked_up_again() {
    let (connection, mut commands, inject) = mock(|command| {
        if command["sessionId"] == "s-stale" && command["method"] == "Page.createIsolatedWorld" {
            return Err(json!({"code":-32001,"message":"Session with given id not found."}));
        }
        match command["method"].as_str().unwrap() {
            "Target.getTargets" => Ok(json!({"targetInfos":[
                {"targetId":"a","type":"iframe","url":"","parentFrameId":"main"},
                {"targetId":"b","type":"iframe","url":"","parentFrameId":"main"},
            ]})),
            "Page.createIsolatedWorld" => Ok(json!({"executionContextId":1})),
            "Runtime.evaluate" => Ok(json!({"result":{"type":"number","value":7}})),
            "Runtime.callFunctionOn" => Ok(json!({"result":{"value":null}})),
            _ => attach_answer(command),
        }
    })
    .await;
    let session = connection.attach_to_target("main").await.unwrap();
    session.set_up_children(child_setup()).await.unwrap();
    inject
        .send(iframe_attached("session-main", "a", "s-stale", "main"))
        .unwrap();
    until(|| session.held_frame("a").is_some()).await;
    let page = crate::Page::new(session, Arc::default());
    assert!(!page.locator("p").in_frame("a").exists().await.unwrap());
    let read: i32 = page
        .eval("7")
        .frame(crate::Frame::Id("a".into()))
        .await
        .unwrap();
    assert_eq!(read, 7);
    let mut attached = Vec::new();
    while let Ok(command) = commands.try_recv() {
        if command["method"] == "Target.attachToTarget" {
            attached.push(command["params"]["targetId"].clone());
        }
    }
    // Each lookup attached to the one frame it was for.
    assert_eq!(attached, ["main", "a", "a"]);
}

/// Another client's popup or shared worker must not run before that client
/// has set it up, and a client's own must be set up first.
mod new_targets {
    use super::*;

    /// A client with new-target setup whose own context is `own`.
    async fn client() -> (
        Connection,
        mpsc::UnboundedReceiver<Value>,
        mpsc::UnboundedSender<Value>,
    ) {
        let (connection, mut commands, inject) = mock(|command| {
            if command["method"] == "Target.getBrowserContexts" {
                return Ok(json!({"defaultBrowserContextId":"default"}));
            }
            attach_answer(command)
        })
        .await;
        let setup = Arc::new(page::ChildSetup {
            frame: vec![("Setup.frame", json!({}))],
            own_proxy: false,
            proxy_auth: None,
            worker: vec![("Setup.worker", json!({}))],
        });
        let own = Arc::clone(&setup);
        set_up_shared_workers(
            connection.transport(),
            setup,
            (
                Arc::new(move |context| (context == "own").then(|| Arc::clone(&own))),
                Arc::new(Mutex::new(HashSet::from(["client".to_owned()]))),
            ),
            PopupTargets::default(),
        )
        .await
        .unwrap();
        for method in ["Target.getBrowserContexts", "Target.setAutoAttach"] {
            assert_eq!(next(&mut commands).await["method"], method);
        }
        (connection, commands, inject)
    }

    async fn next(commands: &mut mpsc::UnboundedReceiver<Value>) -> Value {
        tokio::time::timeout(Duration::from_secs(30), commands.recv())
            .await
            .expect("a command")
            .unwrap()
    }

    /// Expect these commands next, as `(session, method)`.
    async fn expect(
        commands: &mut mpsc::UnboundedReceiver<Value>,
        expected: &[(Option<&str>, &str)],
    ) {
        for expected in expected {
            let command = next(commands).await;
            assert_eq!(
                (
                    command["sessionId"].as_str(),
                    command["method"].as_str().unwrap()
                ),
                *expected
            );
        }
    }

    const RESUME: &str = "Runtime.runIfWaitingForDebugger";

    #[tokio::test]
    async fn a_popup_is_set_up_or_left_to_its_owner() {
        let (connection, mut commands, inject) = client().await;
        let open = |target: &str, context: &str, reachable: bool| {
            inject
                .send(json!({"method":"Target.attachedToTarget","params":{
                    "sessionId":format!("s-{target}"), "waitingForDebugger":true,
                    "targetInfo":{"targetId":target,"type":"page","browserContextId":context,
                        "openerId":"opener","canAccessOpener":reachable}}}))
                .unwrap();
        };
        open("theirs-linked", "other", true);
        open("theirs", "other", false);
        // Resumed, and no session kept on it.
        let left = (None, "Target.detachFromTarget");
        expect(&mut commands, &[(Some("s-theirs"), RESUME), left]).await;
        open("ours", "own", true);
        let ours = Some("s-ours");
        expect(
            &mut commands,
            &[
                (ours, "Setup.frame"),
                (ours, "Target.setAutoAttach"),
                (ours, RESUME),
                // Its owner never came.
                (Some("s-theirs-linked"), RESUME),
                left,
            ],
        )
        .await;
        // Of a client of the CDP proxy: its own resume waits for this one.
        open("proxied", "client", false);
        let proxied = Some("s-proxied");
        expect(
            &mut commands,
            &[
                (proxied, "Setup.frame"),
                (proxied, "Target.setAutoAttach"),
                (proxied, RESUME),
            ],
        )
        .await;
        connection.disconnect().await.unwrap();
    }

    #[tokio::test]
    async fn a_shared_worker_is_set_up_or_left_to_its_owner() {
        let (connection, mut commands, inject) = client().await;
        let attached = |session: &str, target: &str, context: &str, waiting: bool| {
            inject
                .send(json!({"method":"Target.attachedToTarget","params":{
                    "sessionId":session, "waitingForDebugger":waiting,
                    "targetInfo":{"targetId":target,"type":"shared_worker","browserContextId":context}}}))
                .unwrap();
        };
        attached("s-theirs", "theirs", "other", true);
        let command = next(&mut commands).await;
        assert_eq!(command["method"], "Target.detachFromTarget");
        assert_eq!(command["params"]["sessionId"], "s-theirs");
        attached("s-ours", "ours", "own", true);
        let ours = Some("s-ours");
        expect(&mut commands, &[(ours, "Setup.worker"), (ours, RESUME)]).await;
        // Its owner never came. Chrome reports the session that starts it
        // here too, which must not count as another new worker.
        expect(&mut commands, &[(None, "Target.attachToTarget")]).await;
        attached("session-theirs", "theirs", "other", false);
        expect(
            &mut commands,
            &[
                (Some("session-theirs"), RESUME),
                (None, "Target.detachFromTarget"),
            ],
        )
        .await;
        connection.transport().target_info("alive").await.unwrap();
        expect(&mut commands, &[(None, "Target.getTargetInfo")]).await;
        connection.disconnect().await.unwrap();
    }
}

/// What a close asks Chrome, each question with the tab it is about.
async fn asked_by_close(durable: bool, tabs: &[(&str, &str)]) -> Vec<String> {
    let tabs: Vec<_> = tabs
        .iter()
        .map(|(id, kind)| json!({"targetId":id,"type":kind,"title":"","url":""}))
        .collect();
    let (connection, mut commands, _inject) =
        mock(move |command| match command["method"].as_str().unwrap() {
            "Target.getTargets" => Ok(json!({"targetInfos":tabs})),
            "Storage.clearDataForOrigin" if command["sessionId"] == "session-refuses" => {
                Err(json!({"code":-32603,"message":"Internal error"}))
            }
            _ => attach_answer(command),
        })
        .await;
    while commands.try_recv().is_ok() {}
    connection.close(durable).await.unwrap();
    let mut asked = Vec::new();
    while let Ok(command) = commands.try_recv() {
        if command["method"] == "Storage.clearDataForOrigin" {
            let only_ours = json!({"origin":"https://eoka.invalid","storageTypes":"local_storage"});
            assert_eq!(command["params"], only_ours);
        }
        let method = command["method"].as_str().unwrap();
        let session = command["sessionId"].as_str().unwrap_or_default();
        asked.push(format!("{method} {session}").trim_end().to_owned());
    }
    asked.retain(|asked| !asked.starts_with("Target.setDiscoverTargets"));
    asked
}

#[tokio::test]
async fn only_a_durable_profile_waits_for_the_storage_process_on_close() {
    let tabs = [
        ("frame", "iframe"),
        ("refuses", "page"),
        ("a", "page"),
        ("b", "page"),
    ];
    assert_eq!(asked_by_close(false, &tabs).await, ["Browser.close"]);
    assert_eq!(
        asked_by_close(true, &tabs).await,
        [
            "Target.getTargets",
            "Target.attachToTarget",
            "Storage.clearDataForOrigin session-refuses",
            "Target.attachToTarget",
            "Storage.clearDataForOrigin session-a",
            "Browser.close",
        ]
    );
    let nothing_open = asked_by_close(true, &[]).await;
    assert_eq!(nothing_open, ["Target.getTargets", "Browser.close"]);
}

/// Chrome keeps the pictures of two hidden tabs back: one until the window is
/// drawn again, the other until a second screenshot.
#[tokio::test]
async fn a_screenshot_that_does_not_arrive_has_the_window_drawn_again() {
    let (url, peer) = crate::cdp::test_peer::listen().await;
    let chrome = tokio::spawn(async move {
        let mut peer = peer.await.unwrap();
        let mut held = HashMap::new();
        let mut attached = 0;
        let mut sent = Vec::new();
        while let Some(Ok(Message::Text(text))) = peer.next().await {
            let command: Value = serde_json::from_str(&text).unwrap();
            let method = command["method"].as_str().unwrap().to_owned();
            let session = command["sessionId"].as_str().unwrap_or("").to_owned();
            let mut result = json!({});
            let mut released = Vec::new();
            match method.as_str() {
                "Target.attachToTarget" => {
                    attached += 1;
                    result = json!({"sessionId": format!("s{attached}")});
                }
                // The tabs' own sessions.
                "Page.captureScreenshot" if session == "s1" || session == "s2" => {
                    held.insert(session.clone(), command["id"].clone());
                    sent.push((session, method));
                    continue;
                }
                "Page.startScreencast" => released.extend(held.remove("s2")),
                "Page.captureScreenshot" => released.extend(held.remove("s1")),
                _ => {}
            }
            let session = match method.as_str() {
                "Target.detachFromTarget" => {
                    command["params"]["sessionId"].as_str().unwrap().to_owned()
                }
                _ => session,
            };
            sent.push((session, method));
            let picture = json!({"data": ""});
            let answers = std::iter::once((command["id"].clone(), result))
                .chain(released.into_iter().map(|id| (id, picture.clone())));
            for (id, result) in answers {
                let answer = json!({"id": id, "result": result}).to_string();
                if peer.send(Message::Text(answer.into())).await.is_err() {
                    return sent;
                }
            }
        }
        sent
    });
    let transport = Transport::connect(
        &url,
        Duration::from_secs(30),
        crate::cdp::CommandFilter::BlockDetectable,
    )
    .await
    .unwrap();
    let connection = Connection::new(transport);
    let lost = connection.attach_to_target("lost").await.unwrap();
    let waiting = connection.attach_to_target("waiting").await.unwrap();
    let options = crate::page::ScreenshotOptions::default();
    let (first, second) = tokio::join!(
        lost.capture_screenshot(&options),
        waiting.capture_screenshot(&options)
    );
    first.unwrap();
    second.unwrap();
    connection.disconnect().await.unwrap();
    drop((lost, waiting, connection));
    let sent = chrome.await.unwrap();
    for own in ["s1", "s2"] {
        let own: Vec<_> = sent.iter().filter(|(session, _)| session == own).collect();
        assert_eq!(
            own.len(),
            1,
            "a tab's own session takes one picture: {sent:?}"
        );
    }
    let drawn: Vec<_> = sent
        .iter()
        .filter(|(_, method)| method == "Page.startScreencast")
        .map(|(session, _)| session)
        .collect();
    assert_eq!(drawn[0], "s3", "{sent:?}");
    // The last one detaches after the pictures arrived, maybe after the end.
    for session in &drawn[..drawn.len() - 1] {
        let ended = ((*session).clone(), "Target.detachFromTarget".to_owned());
        assert!(sent.contains(&ended), "{session} stays attached: {sent:?}");
    }
}
