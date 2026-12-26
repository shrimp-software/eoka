//! Page setup against a fake Chrome that holds its replies: each batch of
//! commands must arrive in full before any of it is answered, so a command
//! sent only after another's reply fails the test as an extra round trip.

use std::time::Duration;

use serde_json::{json, Value};

use super::*;
use crate::cdp::test_peer::{self, next_command, send_json, Peer};
use crate::{Stealth, Timezone};

const MONITOR: [&str; 4] = [
    "Page.getFrameTree",
    "Page.enable",
    "Page.setLifecycleEventsEnabled",
    "Network.enable",
];

/// Every setup command a page can get, in the order it is sent.
const STEALTH: [&str; 9] = [
    "Page.enable",
    "Fetch.enable",
    "Security.setIgnoreCertificateErrors",
    "Emulation.setUserAgentOverride",
    "Emulation.setTimezoneOverride",
    "Emulation.setLocaleOverride",
    "Emulation.setGeolocationOverride",
    "Target.setAutoAttach",
    "Page.addScriptToEvaluateOnNewDocument",
];

async fn fixture() -> (Connection, Peer) {
    let (transport, peer) = test_peer::connect(None, Duration::from_secs(5), true).await;
    (Connection::new(transport), peer)
}

fn plain() -> SessionSetup {
    let route = ProxyRoute::Browser(None);
    let config = Arc::new(BrowserConfig::plain());
    SessionSetup::build(config, None, route, None, (false, None))
}

/// A context with its own proxy credentials and geo identity.
fn stealth() -> SessionSetup {
    let mut config = BrowserConfig {
        mode: crate::Mode::Stealth(Stealth {
            timezone: Timezone::Fixed("Asia/Tokyo".into()),
            ..Stealth::default()
        }),
        ..BrowserConfig::default()
    };
    config.ignore_cert_errors = true;
    let mut fingerprint = Fingerprint::random("156.0.8078.80");
    fingerprint.languages = vec!["ja-JP".into(), "ja".into()];
    SessionSetup::build(
        Arc::new(config),
        Some(fingerprint),
        ProxyRoute::Own(Some(("user".into(), "pass".into()))),
        Some(geo::Geolocation {
            latitude: 35.6,
            longitude: 139.7,
            accuracy: 50.0,
        }),
        (false, None),
    )
}

fn result_for(command: &Value) -> Value {
    match command["method"].as_str().unwrap() {
        "Target.createTarget" => json!({"targetId": "page"}),
        "Page.getFrameTree" => json!({"frameTree":{"frame":{"id":"page","loaderId":"blank"}}}),
        "Page.addScriptToEvaluateOnNewDocument" => json!({"identifier": "1"}),
        "Target.closeTarget" => json!({"success": true}),
        _ => json!({}),
    }
}

async fn reply(peer: &mut Peer, command: &Value, result: Value) {
    send_json(peer, json!({"id": command["id"], "result": result})).await;
}

/// Answer the creation and both attachments, then collect the setup batch
/// without answering any of it.
async fn setup_batch(peer: &mut Peer, size: usize) -> Vec<Value> {
    let create = next_command(peer).await;
    assert_eq!(create["method"], "Target.createTarget");
    reply(peer, &create, result_for(&create)).await;
    let attachments = [next_command(peer).await, next_command(peer).await];
    for (attach, session) in attachments.iter().zip(["main", "monitor"]) {
        assert_eq!(attach["method"], "Target.attachToTarget");
        reply(peer, attach, json!({"sessionId": session})).await;
    }
    let mut batch = Vec::new();
    for _ in 0..size {
        batch.push(next_command(peer).await);
    }
    batch
}

fn methods<'a>(batch: &'a [Value], session: &str) -> Vec<&'a str> {
    batch
        .iter()
        .filter(|command| command["sessionId"] == session)
        .map(|command| command["method"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_plain_page_opens_in_three_round_trips() {
    let (connection, mut peer) = fixture().await;
    let setup = plain();
    let chrome = async {
        let batch = setup_batch(&mut peer, 5).await;
        assert_eq!(methods(&batch, "monitor"), MONITOR);
        assert_eq!(methods(&batch, "main"), ["Page.enable"]);
        for command in &batch {
            reply(&mut peer, command, result_for(command)).await;
        }
    };
    let (page, ()) = join(open_blank_page(&connection, &setup, None), chrome).await;
    assert_eq!(page.unwrap().target_id().as_str(), "page");
}

#[tokio::test]
async fn a_stealth_page_opens_in_three_round_trips_and_only_once_all_setup_applied() {
    let (connection, mut peer) = fixture().await;
    let setup = stealth();
    let opened = std::sync::atomic::AtomicBool::new(false);
    let open = async {
        let page = open_blank_page(&connection, &setup, None).await;
        opened.store(true, std::sync::atomic::Ordering::SeqCst);
        page
    };
    let chrome = async {
        let mut batch = setup_batch(&mut peer, 14).await;
        assert_eq!(methods(&batch, "monitor"), MONITOR);
        // The viewport goes out from its own task, at any place in the batch.
        let mut main = methods(&batch, "main");
        let sent = main.len();
        main.retain(|method| *method != "Emulation.setDeviceMetricsOverride");
        assert_eq!(sent, main.len() + 1);
        assert_eq!(main, STEALTH);
        // One reply missing: the page must not be handed out yet.
        let last = batch.pop().unwrap();
        for command in &batch {
            reply(&mut peer, command, result_for(command)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!opened.load(std::sync::atomic::Ordering::SeqCst));
        reply(&mut peer, &last, result_for(&last)).await;
    };
    let (page, ()) = join(open, chrome).await;
    page.unwrap();
}

/// Open a stealth page whose `failing` commands Chrome refuses, and return
/// the error and what followed the setup batch: the sessions detached, up to
/// the page's close.
async fn failed_open(failing: &[(&str, &str)]) -> (Error, Vec<String>) {
    let (connection, mut peer) = fixture().await;
    let setup = stealth();
    let chrome = async {
        let batch = setup_batch(&mut peer, 14).await;
        // Last to first: the error must not depend on the order of replies.
        for command in batch.iter().rev() {
            let key = (
                command["sessionId"].as_str().unwrap(),
                command["method"].as_str().unwrap(),
            );
            if failing.contains(&key) {
                let error = json!({"code": -32000, "message": format!("refused {}", key.1)});
                send_json(&mut peer, json!({"id": command["id"], "error": error})).await;
            } else {
                reply(&mut peer, command, result_for(command)).await;
            }
        }
        let mut after = Vec::new();
        loop {
            let command = next_command(&mut peer).await;
            reply(&mut peer, &command, result_for(&command)).await;
            if command["method"] == "Target.closeTarget" {
                break after;
            }
            assert_eq!(command["method"], "Target.detachFromTarget");
            after.push(command["params"]["sessionId"].as_str().unwrap().to_owned());
        }
    };
    let (page, after) = join(open_blank_page(&connection, &setup, None), chrome).await;
    (page.map(drop).unwrap_err(), after)
}

#[tokio::test]
async fn any_failed_setup_command_closes_the_page_and_reports_that_command() {
    let main = STEALTH
        .iter()
        .chain(&["Emulation.setDeviceMetricsOverride"])
        .map(|method| ("main", *method));
    for failing in main.chain(MONITOR.map(|method| ("monitor", method))) {
        let (error, mut detached) = failed_open(&[failing]).await;
        assert!(
            error
                .to_string()
                .contains(&format!("refused {}", failing.1)),
            "{failing:?}: {error}"
        );
        // A failed monitor also detaches its own session, from its own task,
        // so that one can come at any point or after the close.
        if failing.0 == "monitor" {
            detached.retain(|session| session != "monitor");
        }
        assert_eq!(detached, ["main"], "{failing:?}");
    }
}

#[tokio::test]
async fn the_first_failed_command_in_sending_order_is_reported() {
    let timezone = ("main", "Emulation.setTimezoneOverride");
    let script = ("main", "Page.addScriptToEvaluateOnNewDocument");
    let (error, _) = failed_open(&[script, timezone]).await;
    assert!(error.to_string().contains(timezone.1), "{error}");
    let monitor = ("monitor", "Network.enable");
    let (error, _) = failed_open(&[script, timezone, monitor]).await;
    assert!(error.to_string().contains(monitor.1), "{error}");
}
