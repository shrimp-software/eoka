//! A page's socket messages on a slow link: the hidden page that keeps them
//! off it, and what an idle wait may conclude meanwhile.

use super::*;
use crate::cdp::network_idle::NetworkMonitor;

type Peer = WebSocketStream<TcpStream>;

async fn reply(peer: &mut Peer, command: &Value, result: Value) {
    send_json(peer, json!({"id":command["id"],"result":result})).await;
}

/// The next command, which must be `method`.
async fn expect(peer: &mut Peer, method: &str) -> Value {
    let command = next_command(peer).await;
    assert_eq!(command["method"], method, "{command}");
    command
}

/// How long Chrome takes to answer on an empty link, in most tests here.
const DISTANCE: Duration = Duration::from_millis(40);
const CHROME: &str = "Chrome/159.0.1.2";

async fn monitored(distance: Option<Duration>) -> (Arc<Transport>, Peer, NetworkMonitor) {
    let (transport, mut peer) = pending_test_peer().await;
    if let Some(distance) = distance {
        transport.link.as_ref().unwrap().set_distant(distance);
    }
    let transport = Arc::new(transport);
    let setup = async {
        for _ in 0..5 {
            let command = next_command(&mut peer).await;
            let result = json!({"sessionId":"own",
                "frameTree":{"frame":{"id":"main","loaderId":"loader"}}});
            reply(&mut peer, &command, result).await;
        }
    };
    let (monitor, ()) = tokio::join!(NetworkMonitor::start(&transport, "main", true), setup);
    (transport, peer, monitor.unwrap())
}

/// The page's first message, at which Chrome is asked for its version.
async fn first_message(peer: &mut Peer, product: &str) {
    let first = json!({"response":{"payloadData":"x"}});
    own_event(peer, "Network.webSocketFrameReceived", &first).await;
    let version = expect(peer, "Browser.getVersion").await;
    reply(peer, &version, json!({"product":product})).await;
    // Counting starts once the answer has been read.
    tokio::time::sleep(SHORT * 5).await;
}

/// 256 KiB of messages on the page's sockets, which hold up Chrome's answers.
async fn flood_link(peer: &mut Peer) {
    first_message(peer, CHROME).await;
    flood(peer).await;
    expect(peer, "Browser.getVersion").await;
}

/// 256 KiB of messages on the page's sockets.
async fn flood(peer: &mut Peer) {
    let data = "x".repeat(64 * 1024);
    let socket = json!({"requestId":"1.1","response":{"opcode":1,"payloadData":data}});
    for (method, params) in [
        ("Network.webSocketFrameReceived", &socket),
        ("Network.webSocketFrameSent", &socket),
        ("Network.webSocketFrameReceived", &socket),
        ("Network.eventSourceMessageReceived", &json!({"data":data})),
    ] {
        own_event(peer, method, params).await;
    }
}

async fn own_event(peer: &mut Peer, method: &str, params: &Value) {
    send_json(
        peer,
        json!({"method":method,"params":params,"sessionId":"own"}),
    )
    .await;
}

/// An event the hidden page passes on.
async fn passed_on(peer: &mut Peer, method: &str, params: &Value) {
    let payload = json!({"method":method,"params":params,"sessionId":"inner"}).to_string();
    let params = json!({"name":"eokaEvent","payload":payload,"executionContextId":1});
    send_json(
        peer,
        json!({"method":"Runtime.bindingCalled","params":params,"sessionId":"hidden"}),
    )
    .await;
}

fn request(id: &str) -> Value {
    json!({"requestId":id,"loaderId":"loader","frameId":"main","type":"Fetch"})
}

/// Answer the commands that open the hidden page, up to its script.
async fn open_hidden_page(peer: &mut Peer, kind: &str) {
    let create = expect(peer, "Target.createTarget").await;
    assert_eq!(create["params"]["hidden"], true);
    reply(peer, &create, json!({"targetId":"helper"})).await;
    for _ in 0..3 {
        let command = next_command(peer).await;
        assert_eq!(command["params"]["targetId"], "helper");
        let result = json!({"sessionId":"hidden","targetInfo":{"type":kind}});
        reply(peer, &command, result).await;
    }
}

/// Answer everything up to and including `Network.disable`.
async fn hand_over(peer: &mut Peer) {
    flood_link(peer).await;
    open_hidden_page(peer, "other").await;
    let binding = expect(peer, "Runtime.addBinding").await;
    let script = expect(peer, "Runtime.evaluate").await;
    assert_eq!(script["sessionId"], "hidden");
    reply(peer, &binding, json!({})).await;
    // Only once the hidden page watches does the monitor's session stop.
    let early = tokio::time::timeout(Duration::from_millis(100), peer.next()).await;
    assert!(early.is_err(), "{early:?}");
    reply(peer, &script, json!({"result":{"value":true}})).await;
    let disable = expect(peer, "Network.disable").await;
    assert_eq!(disable["sessionId"], "own");
    reply(peer, &disable, json!({})).await;
}

async fn answer_caught_up(peer: &mut Peer) {
    let caught_up = expect(peer, "Runtime.evaluate").await;
    assert_eq!(caught_up["params"]["expression"], "caughtUp()");
    reply(peer, &caught_up, json!({"result":{"value":true}})).await;
}

/// `monitor.wait`, whose question whether all has arrived Chrome answers.
async fn wait_answered(
    monitor: &NetworkMonitor,
    peer: &mut Peer,
    idle: Duration,
    timeout: Duration,
) -> crate::Result<()> {
    let answers = async {
        loop {
            let asked = expect(peer, "Browser.getVersion").await;
            reply(peer, &asked, json!({})).await;
        }
    };
    tokio::select! {
        waited = monitor.wait(idle, timeout) => waited,
        () = answers => unreachable!("answers go on"),
    }
}

/// Whether the next command is one sent only now.
async fn nothing_sent(transport: &Transport, peer: &mut Peer) {
    let marker = json!({});
    tokio::select! {
        _ = transport.send::<_, Value>("Marker", &marker) => panic!("unanswered"),
        _ = expect(peer, "Marker") => {}
    }
}

const SHORT: Duration = Duration::from_millis(20);
const LONG: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_chrome_nearby_is_sent_nothing_however_much_arrives() {
    let (transport, mut peer, monitor) = monitored(None).await;
    for _ in 0..20 {
        flood(&mut peer).await;
    }
    monitor.wait(SHORT, LONG).await.unwrap();
    assert!(monitor
        .is_quiet(SHORT, tokio::time::Instant::now())
        .await
        .is_ok());
    nothing_sent(&transport, &mut peer).await;
}

#[tokio::test]
async fn few_messages_or_large_replies_leave_a_distant_chrome_alone() {
    let (transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
    first_message(&mut peer, CHROME).await;
    let small = json!({"response":{"payloadData":"x".repeat(1000)}});
    for _ in 0..50 {
        own_event(&mut peer, "Network.webSocketFrameReceived", &small).await;
    }
    let large = json!({"requestId":"x".repeat(1024 * 1024)});
    own_event(&mut peer, "Network.dataReceived", &large).await;
    wait_answered(&monitor, &mut peer, SHORT, LONG)
        .await
        .unwrap();
    nothing_sent(&transport, &mut peer).await;
}

#[tokio::test]
async fn messages_that_hold_nothing_up_open_no_hidden_page() {
    let (transport, mut peer, monitor) = monitored(Some(LONG)).await;
    first_message(&mut peer, CHROME).await;
    // Chrome is asked again while the stream goes on, but not all the time.
    for _ in 0..2 {
        flood(&mut peer).await;
        let probe = expect(&mut peer, "Browser.getVersion").await;
        reply(&mut peer, &probe, json!({})).await;
        for _ in 0..4 {
            flood(&mut peer).await;
        }
        wait_answered(&monitor, &mut peer, SHORT, LONG)
            .await
            .unwrap();
        nothing_sent(&transport, &mut peer).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn a_chrome_that_may_open_a_tab_instead_is_not_asked_for_a_hidden_page() {
    for product in ["Chrome/155.0.1.2", "HeadlessChrome/159.0.1.2", "Other/1"] {
        let (transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
        first_message(&mut peer, product).await;
        flood(&mut peer).await;
        wait_answered(&monitor, &mut peer, SHORT, LONG)
            .await
            .unwrap();
        nothing_sent(&transport, &mut peer).await;
    }
}

#[tokio::test]
async fn requests_are_followed_without_a_gap_while_a_hidden_page_takes_over() {
    let (_transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
    // Running before the flood: its end is reported by the hidden page.
    own_event(&mut peer, "Network.requestWillBeSent", &request("1.2")).await;
    hand_over(&mut peer).await;
    let busy = monitor.wait(SHORT, SHORT * 5).await.unwrap_err();
    assert_eq!(busy.code(), crate::ErrorCode::Timeout);
    passed_on(
        &mut peer,
        "Network.loadingFinished",
        &json!({"requestId":"1.2"}),
    )
    .await;
    tokio::join!(
        async { monitor.wait(SHORT, LONG).await.unwrap() },
        answer_caught_up(&mut peer)
    );

    // A request reported just before Chrome says that it is through.
    let waited = async {
        let started = tokio::time::Instant::now();
        monitor.wait(SHORT, LONG).await.unwrap();
        started.elapsed()
    };
    let chrome = async {
        let caught_up = expect(&mut peer, "Runtime.evaluate").await;
        passed_on(&mut peer, "Network.requestWillBeSent", &request("1.3")).await;
        reply(&mut peer, &caught_up, json!({"result":{"value":true}})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        passed_on(
            &mut peer,
            "Network.loadingFinished",
            &json!({"requestId":"1.3"}),
        )
        .await;
        answer_caught_up(&mut peer).await;
    };
    let (waited, ()) = tokio::join!(waited, chrome);
    assert!(waited >= Duration::from_millis(300), "{waited:?}");

    // The hidden page goes with the monitor.
    drop(monitor);
    let commands = [next_command(&mut peer).await, next_command(&mut peer).await];
    assert!(commands
        .iter()
        .any(|c| c["method"] == "Target.closeTarget" && c["params"]["targetId"] == "helper"));
}

#[tokio::test]
async fn bytes_that_both_sessions_report_do_not_end_a_request_early() {
    let (_transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
    flood_link(&mut peer).await;
    open_hidden_page(&mut peer, "other").await;
    let binding = expect(&mut peer, "Runtime.addBinding").await;
    let script = expect(&mut peer, "Runtime.evaluate").await;
    reply(&mut peer, &binding, json!({})).await;
    reply(&mut peer, &script, json!({"result":{"value":true}})).await;
    let disable = expect(&mut peer, "Network.disable").await;
    let response = json!({"requestId":"1.2","response":{
        "protocol":"http/1.1","headers":{"content-length":"10"}}});
    let half = json!({"requestId":"1.2","dataLength":5,"encodedDataLength":5});
    for (method, params) in [
        ("Network.requestWillBeSent", &request("1.2")),
        ("Network.responseReceived", &response),
        ("Network.dataReceived", &half),
    ] {
        own_event(&mut peer, method, params).await;
        passed_on(&mut peer, method, params).await;
    }
    reply(&mut peer, &disable, json!({})).await;
    passed_on(&mut peer, "Network.dataReceived", &half).await;
    // Whether the last half counts or not, ten bytes were never seen twice.
    let busy = monitor.wait(SHORT, SHORT * 5).await.unwrap_err();
    assert_eq!(busy.code(), crate::ErrorCode::Timeout);
}

#[tokio::test]
async fn a_chrome_without_hidden_pages_is_watched_as_before() {
    let (_transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
    flood_link(&mut peer).await;
    // It ignored `hidden` and opened a tab, which must not stay.
    open_hidden_page(&mut peer, "page").await;
    let close = expect(&mut peer, "Target.closeTarget").await;
    assert_eq!(close["params"]["targetId"], "helper");
    reply(&mut peer, &close, json!({"success":true})).await;

    flood(&mut peer).await;
    own_event(&mut peer, "Network.requestWillBeSent", &request("1.2")).await;
    let seen = async {
        while wait_answered(&monitor, &mut peer, Duration::ZERO, SHORT)
            .await
            .is_ok()
        {
            tokio::time::sleep(SHORT).await;
        }
    };
    tokio::time::timeout(LONG, seen).await.unwrap();
    let end = json!({"requestId":"1.2"});
    own_event(&mut peer, "Network.loadingFinished", &end).await;
    wait_answered(&monitor, &mut peer, SHORT, LONG)
        .await
        .unwrap();
    let more = tokio::time::timeout(Duration::from_millis(100), peer.next()).await;
    assert!(more.is_err(), "{more:?}");
}

#[tokio::test]
async fn a_lost_hidden_page_never_looks_like_an_idle_network() {
    for lost in [
        json!({"method":"Inspector.targetCrashed","params":{},"sessionId":"hidden"}),
        json!({"method":"Target.detachedFromTarget","params":{"sessionId":"hidden"}}),
    ] {
        let (_transport, mut peer, monitor) = monitored(Some(DISTANCE)).await;
        hand_over(&mut peer).await;
        tokio::join!(
            async { monitor.wait(SHORT, LONG).await.unwrap() },
            answer_caught_up(&mut peer)
        );
        send_json(&mut peer, lost).await;
        let mut enabled = Vec::new();
        while enabled.len() < 4 {
            let command = next_command(&mut peer).await;
            reply(&mut peer, &command, json!({})).await;
            enabled.push(command["method"].as_str().unwrap().to_owned());
        }
        assert!(enabled.contains(&"Target.closeTarget".to_owned()));
        assert!(enabled.contains(&"Network.enable".to_owned()));
        let unknown = monitor.wait(SHORT, LONG).await.unwrap_err();
        assert_eq!(unknown.code(), crate::ErrorCode::PreconditionFailed);

        // The own session follows the next document in full.
        assert!(!monitor.failed());
        let trusted = async {
            for document in 0.. {
                let frame = json!({"frame":{"id":"main","loaderId":document.to_string()}});
                let loaded = json!({
                    "frameId":"main","loaderId":document.to_string(),"name":"load"});
                own_event(&mut peer, "Page.frameNavigated", &frame).await;
                own_event(&mut peer, "Page.lifecycleEvent", &loaded).await;
                tokio::time::sleep(SHORT).await;
                if wait_answered(&monitor, &mut peer, Duration::ZERO, SHORT)
                    .await
                    .is_ok()
                {
                    return;
                }
            }
        };
        tokio::time::timeout(LONG, trusted).await.unwrap();
    }
}

/// Regression guard: a stopped capture leaves the bodies alone for a while, but
/// messages that fill the link to a distant Chrome end that soon.
#[tokio::test]
async fn messages_from_a_distant_chrome_soon_end_what_a_capture_left() {
    for distant in [true, false] {
        let (_transport, mut peer, monitor) = monitored(distant.then_some(DISTANCE)).await;
        if distant {
            // Too old for the hidden page.
            first_message(&mut peer, "Chrome/150.0.0.0").await;
        }
        let ended = Arc::new(tokio::sync::Notify::new());
        let end = Arc::clone(&ended);
        let run = Box::new(move |_| end.notify_one());
        monitor.after_loading(crate::cdp::network_use::AFTER_CAPTURE, run);
        let body = json!({"dataLength": 2 << 20});
        own_event(&mut peer, "Network.dataReceived", &body).await;
        let early = tokio::time::timeout(SHORT * 5, ended.notified()).await;
        assert!(early.is_err(), "bodies count once");
        for _ in 0..4 {
            flood(&mut peer).await;
        }
        let soon = tokio::time::timeout(
            Duration::from_secs(if distant { 5 } else { 1 }),
            ended.notified(),
        );
        assert_eq!(soon.await.is_ok(), distant);
    }
}
