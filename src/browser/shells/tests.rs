use super::*;
use crate::browser::ProxyRoute;
use crate::cdp::test_peer::{connect, next_command, send_json, Peer};
use std::collections::BTreeSet;

async fn page() -> (Page, Peer) {
    let (transport, mut peer) = connect(None, Duration::from_secs(30), true).await;
    let connection = Connection::new(transport);
    let attach = tokio::spawn(async move { connection.attach_to_target("shell").await });
    let command = next_command(&mut peer).await;
    send_json(
        &mut peer,
        json!({"id": command["id"], "result": {"sessionId": "s"}}),
    )
    .await;
    (
        Page::new(attach.await.unwrap().unwrap(), Arc::default()),
        peer,
    )
}

/// One finished request to each of `sites`; how many opened a shell.
fn visit(tabs: &mut Tabs, page: &Page, sites: std::ops::Range<usize>) -> usize {
    let mut opened = 0;
    for site in sites {
        let origin = format!("http://s{site}");
        if let Some((_, lease)) = tabs.lease(&origin) {
            lease.finish();
        } else {
            opened += 1;
            drop(tabs.add(origin, page.clone()));
        }
        tabs.retire_idle();
    }
    opened
}

#[tokio::test]
async fn only_sites_requests_return_to_keep_more_shells() {
    let (page, _peer) = page().await;
    let mut tabs = Tabs::default();
    assert_eq!(visit(&mut tabs, &page, 0..300), 300);
    assert_eq!(tabs.open.len(), KEPT, "one pass keeps no more");

    for sites in [KEPT + 1, 40, MOST_KEPT] {
        let mut tabs = Tabs::default();
        assert_eq!(visit(&mut tabs, &page, 0..sites), sites);
        assert_eq!(visit(&mut tabs, &page, 0..sites), sites - KEPT);
        for _ in 0..3 {
            assert_eq!(visit(&mut tabs, &page, 0..sites), 0, "{sites} sites");
        }
        assert_eq!(tabs.open.len(), sites);
    }

    let mut tabs = Tabs::default();
    for _ in 0..4 {
        visit(&mut tabs, &page, 0..MOST_KEPT + 40);
        assert_eq!(tabs.open.len(), KEPT, "a round too large to keep");
    }
    assert!(tabs.crowded_out.len() <= MOST_KEPT);
}

#[tokio::test]
async fn unused_shells_past_the_first_ones_close() {
    let (page, _peer) = page().await;
    tokio::time::pause();
    let mut tabs = Tabs::default();
    for _ in 0..2 {
        visit(&mut tabs, &page, 0..40);
    }
    assert_eq!(tabs.open.len(), 40);

    // Requests to a few sites go on: the others still go unused.
    tokio::time::advance(ROUND / 2).await;
    visit(&mut tabs, &page, 0..5);
    assert_eq!(tabs.open.len(), 40);
    tokio::time::advance(ROUND / 2).await;
    visit(&mut tabs, &page, 0..5);
    assert_eq!((tabs.open.len(), tabs.limit), (KEPT, KEPT));

    // A return that late says nothing about the next one.
    visit(&mut tabs, &page, 5..24);
    assert_eq!(tabs.open.len(), KEPT);
}

#[tokio::test]
async fn a_shell_in_use_never_closes() {
    let (page, _peer) = page().await;
    tokio::time::pause();
    let mut tabs = Tabs::default();
    let busy: Vec<_> = (100..120)
        .map(|site| tabs.add(format!("http://s{site}"), page.clone()))
        .collect();
    visit(&mut tabs, &page, 0..30);
    tokio::time::advance(ROUND * 2).await;
    assert!(tabs.retire_idle().is_empty());
    assert_eq!(tabs.open.len(), busy.len());
    drop(busy);
    assert_eq!(tabs.retire_idle().len(), 4);
}

#[tokio::test]
async fn a_pending_trim_closes_unused_shells_and_ends_with_the_browser() {
    let (page, peer) = page().await;
    // Gone already, so closing a tab fails at once.
    drop(peer);
    let (transport, gone) = connect(None, Duration::from_secs(30), true).await;
    let connection = Connection::new(transport);
    drop(gone);
    let shells = Shells::default();
    let rounds = || {
        for _ in 0..2 {
            visit(&mut shells.tabs.lock_unpoisoned(), &page, 0..20);
        }
        trim(&shells.tabs, &connection);
        shells.tabs.lock_unpoisoned().open.len()
    };
    tokio::time::pause();
    assert_eq!(rounds(), 20);
    tokio::time::sleep(ROUND + Duration::from_secs(1)).await;
    assert_eq!(shells.tabs.lock_unpoisoned().open.len(), KEPT);

    assert_eq!(rounds(), 20);
    let transport = Arc::downgrade(connection.transport());
    drop((shells, connection));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        transport.upgrade().is_none(),
        "nothing holds the connection"
    );
}

struct Client {
    shells: Shells,
    connection: Connection,
    setup: SessionSetup,
}

impl Client {
    async fn new() -> (Arc<Self>, Peer) {
        let (transport, peer) = connect(None, Duration::from_secs(30), false).await;
        let config = Arc::new(crate::BrowserConfig::plain());
        let client = Self {
            shells: Shells::default(),
            connection: Connection::new(transport),
            setup: SessionSetup::build(
                config,
                None,
                ProxyRoute::Browser(None),
                None,
                (false, None),
            ),
        };
        (Arc::new(client), peer)
    }

    fn fetch(self: &Arc<Self>, site: usize) -> JoinHandle<Result<FetchResponse>> {
        let client = Arc::clone(self);
        tokio::spawn(async move {
            let request = FetchRequest::get(format!("http://s{site}.test/"));
            let (connection, setup) = (&client.connection, &client.setup);
            client.shells.fetch(connection, setup, None, &request).await
        })
    }
}

/// The next command, which must ask Chrome for a tab.
async fn create(peer: &mut Peer) -> Value {
    let command = next_command(peer).await;
    assert_eq!(command["method"], "Target.createTarget", "{command}");
    command
}

async fn refuse(peer: &mut Peer, command: &Value) {
    let error = json!({"code": -32000, "message": "no more tabs"});
    send_json(peer, json!({"id": command["id"], "error": error})).await;
}

#[tokio::test]
async fn new_sites_open_together_up_to_a_limit() {
    let (client, mut peer) = Client::new().await;
    // Three requests per site: only one of them opens its tab.
    let requests: Vec<_> = (0..60).map(|n| client.fetch(n % 20)).collect();
    // None is answered, so tabs that opened in turn would stop after one.
    let mut asked = Vec::new();
    for _ in 0..OPENING {
        asked.push(create(&mut peer).await);
    }
    let ids: BTreeSet<_> = asked.iter().map(|c| c["id"].as_u64()).collect();
    assert_eq!(ids.len(), OPENING);
    assert_eq!(client.shells.slots.available_permits(), 0);

    // A refused site is asked for again by its next request, and by no other.
    for command in &asked {
        refuse(&mut peer, command).await;
    }
    for _ in OPENING..60 {
        let command = create(&mut peer).await;
        refuse(&mut peer, &command).await;
    }
    for request in requests {
        let error = request.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("no more tabs"), "{error}");
    }
    assert_eq!(client.shells.slots.available_permits(), OPENING);
    let mut tabs = client.shells.tabs.lock_unpoisoned();
    drop(tabs.opening("http://other.test"));
    assert_eq!(tabs.opening.len(), 1, "finished sites leave no lock behind");
}

/// Reads commands, answering none, until each of `methods` came.
async fn together(peer: &mut Peer, methods: &[&str]) -> Vec<Value> {
    let mut commands = Vec::new();
    while !methods
        .iter()
        .all(|method| commands.iter().any(|c: &Value| c["method"] == *method))
    {
        commands.push(next_command(peer).await);
    }
    commands
}

async fn answer(peer: &mut Peer, commands: &[Value], result: &Value) {
    for command in commands {
        send_json(peer, json!({"id": command["id"], "result": result})).await;
    }
}

/// The document of a new tab is requested, answered by eoka and committed.
async fn load_blank(peer: &mut Peer) {
    let asked = together(peer, &["Page.navigate"]).await;
    let paused = json!({"requestId": "r", "request": {"url": asked[0]["params"]["url"]}, "resourceType": "Document"});
    send_json(
        peer,
        json!({"method": "Fetch.requestPaused", "sessionId": "s", "params": paused}),
    )
    .await;
    let fulfilled = together(peer, &["Fetch.fulfillRequest"]).await;
    answer(peer, &fulfilled, &json!({})).await;
    answer(peer, &asked, &json!({"frameId": "shell", "loaderId": "l"})).await;
    // Another document's commit is not this one's.
    for loader in ["about:blank", "l"] {
        let frame = json!({"frame": {"id": "shell", "loaderId": loader, "url": ""}});
        send_json(
            peer,
            json!({"method": "Page.frameNavigated", "sessionId": "s", "params": frame}),
        )
        .await;
    }
}

#[tokio::test]
async fn a_tab_opens_in_few_round_trips() {
    let (client, mut peer) = Client::new().await;
    let request = client.fetch(0);
    let asked = create(&mut peer).await;
    answer(&mut peer, &[asked], &json!({"targetId": "shell"})).await;
    let attach = together(&mut peer, &["Target.attachToTarget"]).await;
    assert_eq!(attach.len(), 1, "a hidden tab has no network monitor");
    answer(&mut peer, &attach, &json!({"sessionId": "s"})).await;
    let setup = [
        "Page.enable",
        "Network.enable",
        "Network.setBypassServiceWorker",
        "Fetch.enable",
    ];
    let commands = together(&mut peer, &setup).await;
    let kept = &commands[1]["params"]["maxTotalBufferSize"];
    assert_eq!(*kept, 0, "Chrome need not keep the bodies");
    // The document is never requested before all of them are in place.
    answer(&mut peer, &commands[1..], &json!({})).await;
    let early = tokio::time::timeout(Duration::from_millis(50), next_command(&mut peer)).await;
    assert!(early.is_err(), "{early:?}");
    answer(&mut peer, &commands[..1], &json!({})).await;
    load_blank(&mut peer).await;

    let ready = together(&mut peer, &["Fetch.disable", "Page.createIsolatedWorld"]).await;
    let world = json!({"executionContextId": 7});
    answer(&mut peer, &ready, &world).await;
    let token = together(&mut peer, &["Runtime.evaluate"]).await;
    let value = json!({"result": {"type": "number", "value": 1}});
    answer(&mut peer, &token, &value).await;
    let sent = together(&mut peer, &["Runtime.callFunctionOn"]).await;
    let sent = &sent[0]["params"];
    assert_eq!(sent["executionContextId"], 7);
    assert_eq!(sent["arguments"][1]["value"]["url"], "http://s0.test/");
    drop(peer);
    assert!(request.await.unwrap().is_err());
}

#[tokio::test]
async fn a_request_given_up_leaves_its_tab_to_the_next_one() {
    let (client, mut peer) = Client::new().await;
    let first = client.fetch(0);
    let asked = create(&mut peer).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    let second = client.fetch(0);
    let result = json!({"targetId": "shell"});
    send_json(&mut peer, json!({"id": asked["id"], "result": result})).await;
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "Target.attachToTarget", "{command}");
    assert_eq!(command["params"]["targetId"], "shell");

    // A lost connection ends the open and everyone waiting for it.
    drop(peer);
    assert!(second.await.unwrap().is_err());
    assert!(client.fetch(0).await.unwrap().is_err());
    assert_eq!(client.shells.slots.available_permits(), OPENING);
}

#[tokio::test]
async fn a_tab_still_opening_when_the_browser_closes_goes_at_once() {
    let (client, mut peer) = Client::new().await;
    let request = client.fetch(0);
    let asked = create(&mut peer).await;
    answer(&mut peer, &[asked], &json!({"targetId": "shell"})).await;
    let attach = together(&mut peer, &["Target.attachToTarget"]).await;
    answer(&mut peer, &attach, &json!({"sessionId": "s"})).await;
    // Its setup never gets an answer, as over a link too slow for the wait.
    together(&mut peer, &["Fetch.enable"]).await;

    let closing = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.shells.close(&client.connection).await }
    });
    let close = together(&mut peer, &["Target.closeTarget"]).await;
    let close = close.last().unwrap();
    assert_eq!(close["params"]["targetId"], "shell");
    assert!(!closing.is_finished(), "the tab is not gone yet");
    let result = json!({"success": true});
    send_json(&mut peer, json!({"id": close["id"], "result": result})).await;
    closing.await.unwrap();
    assert!(request.await.unwrap().is_err());

    // No later request opens a tab nobody would close.
    assert!(client.fetch(1).await.unwrap().is_err());
    let late = tokio::time::timeout(Duration::from_millis(50), next_command(&mut peer)).await;
    assert!(late.is_err(), "{late:?}");
}
