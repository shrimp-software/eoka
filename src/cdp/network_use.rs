//! Who needs the Network domain of a session eoka drives a page with.
//!
//! While it is on, Chrome reports every request and socket message on that
//! session, and keeps up to 200 MB of response bodies for it. A capture needs
//! both, extra headers need only the domain. Callers send commands of their
//! own on the same session, so what they set there is left alone.

use super::{
    types::NetworkEnable, Transport, NETWORK_ENABLE, NETWORK_ENABLE_EVENTS,
    NETWORK_ENABLE_NO_BODIES,
};
use crate::util::LockExt;
use crate::Result;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

/// How much more a page loads after its last capture stopped before Chrome
/// drops the bodies it kept: a later capture may still ask for them.
pub(super) const AFTER_CAPTURE: usize = 16 << 20;
/// Socket messages are not kept, but fill the link to a distant Chrome, so
/// there each byte of them counts this often.
const DISTANT_MESSAGE: u64 = 16;

pub(super) type NetworkUses = Arc<Mutex<HashMap<String, Arc<NetworkUse>>>>;

/// Changed only while the command that changes it is queued, so that both
/// happen in the same order.
#[derive(Default)]
pub(super) struct State {
    captures: usize,
    /// A capture turned the domain on, and nothing has turned it down since.
    bodies: bool,
    /// It is only still on, without bodies, for whoever listens to all events.
    events: bool,
    /// A caller turned the domain on itself.
    foreign: bool,
    /// Something was set that `Network.disable` would forget.
    settings: bool,
}

#[derive(Default)]
pub(crate) struct NetworkUse(Mutex<State>);

/// What eoka itself does to a session's Network domain.
pub(super) enum NetworkSwitch {
    On(NetworkEnable),
    Off,
}

/// One capture's claim on a session's Network domain.
pub(crate) struct NetworkHold(Arc<NetworkUse>);

impl State {
    /// Something other than this module sends `method`.
    pub(super) fn sending(&mut self, method: &str) {
        match method {
            "Network.enable" => self.foreign = true,
            "Network.disable" => {
                (self.bodies, self.events) = (false, false);
                (self.foreign, self.settings) = (false, false);
            }
            _ if keeps_nothing(method) => {}
            _ => self.settings = true,
        }
    }
}

impl NetworkUse {
    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock_unpoisoned()
    }

    pub(super) fn is_captured(&self) -> bool {
        self.state().captures > 0
    }

    /// Turns the domain on for a capture.
    pub(super) async fn capture(
        self: &Arc<Self>,
        transport: &Transport,
        session: &str,
    ) -> Result<NetworkHold> {
        self.state().captures += 1;
        let hold = NetworkHold(Arc::clone(self));
        let enable = |state: &mut State| {
            (state.bodies, state.events) = (true, false);
            Some(NetworkSwitch::On(NETWORK_ENABLE))
        };
        transport.set_network(session, self, enable).await?;
        Ok(hold)
    }

    /// Turns the domain on for extra headers. Other buffer sizes would drop the
    /// bodies that a capture or a caller has Chrome keep.
    pub(super) async fn for_headers(&self, transport: &Transport, session: &str) -> Result<()> {
        let enable = |state: &mut State| {
            Some(NetworkSwitch::On(if state.bodies || state.foreign {
                NETWORK_ENABLE
            } else {
                NETWORK_ENABLE_NO_BODIES
            }))
        };
        transport.set_network(session, self, enable).await
    }

    /// Turns down what the last capture left on, unless there is a new one.
    ///
    /// Whoever listens to all events may count on this page's requests, so they
    /// go on for them, unless the page's messages are `too_much` for the link.
    /// Returns whether they do.
    pub(super) async fn release(
        &self,
        transport: &Transport,
        session: &str,
        too_much: bool,
    ) -> Result<bool> {
        let listened = transport.is_listened_to() && !too_much;
        let turn_down = |state: &mut State| {
            let left_on = state.bodies || (state.events && too_much);
            if state.captures > 0 || state.foreign || !left_on {
                return None;
            }
            (state.bodies, state.events) = (false, listened);
            Some(if listened {
                NetworkSwitch::On(NETWORK_ENABLE_EVENTS)
            } else if state.settings {
                NetworkSwitch::On(NETWORK_ENABLE_NO_BODIES)
            } else {
                NetworkSwitch::Off
            })
        };
        transport.set_network(session, self, turn_down).await?;
        Ok(self.state().events)
    }
}

impl NetworkHold {
    /// Gives the hold up; returns what it was on.
    pub(super) fn end(self) -> Arc<NetworkUse> {
        Arc::clone(&self.0)
    }
}

impl Drop for NetworkHold {
    fn drop(&mut self) {
        self.0.state().captures -= 1;
    }
}

/// Whether a `Network` command leaves nothing behind on its session: it only
/// reads, or acts on the browser's cookies and cache.
fn keeps_nothing(method: &str) -> bool {
    let name = method.trim_start_matches("Network.");
    name.starts_with("get")
        || matches!(
            name,
            "setCookie"
                | "setCookies"
                | "deleteCookies"
                | "clearBrowserCookies"
                | "clearBrowserCache"
        )
}

/// About how much an event of a page's traffic says it loaded, for
/// [`AFTER_CAPTURE`].
pub(super) fn loaded_bytes(method: &str, params: &Value, distant: bool) -> usize {
    let message = |text: &Value| {
        let bytes = text.as_str().map(|text| text.len() as u64)?;
        Some(bytes.saturating_mul(if distant { DISTANT_MESSAGE } else { 1 }))
    };
    let bytes = match method {
        "Network.dataReceived" => params["dataLength"].as_u64(),
        "Network.webSocketFrameReceived" | "Network.webSocketFrameSent" => {
            message(&params["response"]["payloadData"])
        }
        "Network.eventSourceMessageReceived" => message(&params["data"]),
        // The event itself.
        "Network.requestWillBeSent" => Some(1024),
        _ => None,
    };
    bytes.map_or(0, |bytes| usize::try_from(bytes).unwrap_or(usize::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer::{connect, next_command, send_json};
    use serde_json::json;
    use std::time::Duration;

    /// Regression: whoever listened to all events lost the page's requests. They
    /// keep them until the page's messages fill the link.
    #[tokio::test]
    async fn events_go_on_for_who_listens_while_the_link_allows() {
        let (transport, mut peer) = connect(None, Duration::from_secs(30), true).await;
        let network = transport.network_use("s");
        let answer = async |peer: &mut _| {
            let command = next_command(peer).await;
            send_json(peer, json!({"id":command["id"],"result":{}})).await;
            command
        };
        let (hold, _) = tokio::join!(network.capture(&transport, "s"), answer(&mut peer));
        drop(hold.unwrap());
        let _events = transport.subscribe();
        let (on, enable) = tokio::join!(network.release(&transport, "s", false), answer(&mut peer));
        assert!(on.unwrap());
        assert_eq!(enable["method"], "Network.enable");
        assert_eq!(enable["params"]["maxTotalBufferSize"], 0);
        // Nothing is sent for this one.
        assert!(network.release(&transport, "s", false).await.unwrap());
        let (on, disable) = tokio::join!(network.release(&transport, "s", true), answer(&mut peer));
        assert!(!on.unwrap());
        assert_eq!(disable["method"], "Network.disable");
    }

    /// Regression: a caller's `Network.enable` that came while eoka turned the
    /// domain down could be sent before that, and was undone by it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_callers_enable_is_never_undone() {
        let (transport, mut peer) = connect(None, Duration::from_secs(30), true).await;
        let transport = Arc::new(transport);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&commands);
        let chrome = tokio::spawn(async move {
            loop {
                let command = next_command(&mut peer).await;
                let method = command["method"].as_str().unwrap().to_owned();
                log.lock_unpoisoned().push(method);
                send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
            }
        });
        for round in 0..1000 {
            let session = format!("s{round}");
            let network = transport.network_use(&session);
            drop(network.capture(&transport, &session).await.unwrap());
            commands.lock_unpoisoned().clear();
            let start = Arc::new(tokio::sync::Barrier::new(2));
            let caller = tokio::spawn({
                let (transport, session) = (Arc::clone(&transport), session.clone());
                let start = Arc::clone(&start);
                async move {
                    start.wait().await;
                    let params = json!({});
                    transport
                        .send_to_session_str::<_, Value>(&session, "Network.enable", &params)
                        .await
                        .unwrap();
                }
            });
            start.wait().await;
            network.release(&transport, &session, false).await.unwrap();
            caller.await.unwrap();
            let last = commands.lock_unpoisoned().last().cloned();
            assert_eq!(last.as_deref(), Some("Network.enable"), "round {round}");
        }
        chrome.abort();
    }
}
