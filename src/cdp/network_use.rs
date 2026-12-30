//! Who needs the Network domain of a session eoka drives a page with.
//!
//! While it is on, Chrome reports every request and socket message on that
//! session, and keeps up to 200 MB of response bodies for it. A capture needs
//! both, extra headers need only the domain. Callers send commands of their
//! own on the same session, so what they set there is left alone.

use super::{types::NetworkEnable, Transport, NETWORK_ENABLE, NETWORK_ENABLE_NO_BODIES};
use crate::util::LockExt;
use crate::Result;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// How much more a page loads after its last capture stopped before Chrome
/// drops the bodies it kept: a later capture may still ask for them.
pub(super) const AFTER_CAPTURE: usize = 1 << 20;

pub(super) type NetworkUses = Arc<Mutex<HashMap<String, Arc<NetworkUse>>>>;

#[derive(Default)]
struct State {
    captures: usize,
    /// A capture turned the domain on, and nothing has turned it down since.
    bodies: bool,
    /// A caller turned the domain on itself.
    foreign: bool,
    /// The next `Network.enable` is eoka's own.
    own: bool,
    /// Something was set that `Network.disable` would forget.
    settings: bool,
}

#[derive(Default)]
pub(crate) struct NetworkUse {
    state: Mutex<State>,
    /// Held while a command that depends on `state` is on its way.
    turn: tokio::sync::Mutex<()>,
}

/// One capture's claim on a session's Network domain.
pub(crate) struct NetworkHold(Arc<NetworkUse>);

impl NetworkUse {
    /// `method` is about to be sent on the session.
    pub(super) fn sending(&self, method: &str) {
        let mut state = self.state.lock_unpoisoned();
        match method {
            // Of two at once, one counts as the caller's, whichever is first.
            "Network.enable" => state.foreign |= !std::mem::take(&mut state.own),
            "Network.disable" => {
                (state.bodies, state.foreign, state.settings) = (false, false, false);
            }
            _ if keeps_nothing(method) => {}
            _ => state.settings = true,
        }
    }

    pub(super) fn is_captured(&self) -> bool {
        self.state.lock_unpoisoned().captures > 0
    }

    /// Turns the domain on for a capture.
    pub(super) async fn capture(
        self: &Arc<Self>,
        transport: &Transport,
        session: &str,
    ) -> Result<NetworkHold> {
        self.state.lock_unpoisoned().captures += 1;
        let hold = NetworkHold(Arc::clone(self));
        let _turn = self.turn.lock().await;
        {
            let mut state = self.state.lock_unpoisoned();
            (state.bodies, state.own) = (true, true);
        }
        transport
            .send_to_session_str::<_, Value>(session, "Network.enable", &NETWORK_ENABLE)
            .await?;
        Ok(hold)
    }

    /// How to turn the domain on for extra headers. Other buffer sizes would
    /// drop the bodies that a capture or a caller has Chrome keep. Send it
    /// before dropping the guard.
    pub(crate) async fn for_headers(&self) -> (NetworkEnable, tokio::sync::MutexGuard<'_, ()>) {
        let turn = self.turn.lock().await;
        let mut state = self.state.lock_unpoisoned();
        state.own = true;
        let params = if state.bodies || state.foreign {
            NETWORK_ENABLE
        } else {
            NETWORK_ENABLE_NO_BODIES
        };
        drop(state);
        (params, turn)
    }

    /// Turns down what the last capture left on, unless there is a new one.
    pub(super) async fn release(&self, transport: &Transport, session: &str) -> Result<()> {
        let _turn = self.turn.lock().await;
        let settings = {
            let mut state = self.state.lock_unpoisoned();
            if state.captures > 0 || state.foreign || !state.bodies {
                return Ok(());
            }
            state.bodies = false;
            state.own = state.settings;
            state.settings
        };
        if settings {
            transport
                .send_to_session_str::<_, Value>(
                    session,
                    "Network.enable",
                    &NETWORK_ENABLE_NO_BODIES,
                )
                .await?;
        } else {
            transport
                .send_to_session_str::<_, Value>(session, "Network.disable", &json!({}))
                .await?;
        }
        Ok(())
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
        self.0.state.lock_unpoisoned().captures -= 1;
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

/// About how much an event of a page's traffic says it loaded.
pub(super) fn loaded_bytes(method: &str, params: &Value) -> usize {
    let bytes = match method {
        "Network.dataReceived" => params["dataLength"].as_u64(),
        "Network.webSocketFrameReceived" | "Network.webSocketFrameSent" => params["response"]
            ["payloadData"]
            .as_str()
            .map(|text| text.len() as u64),
        "Network.eventSourceMessageReceived" => params["data"].as_str().map(|t| t.len() as u64),
        // The event itself.
        "Network.requestWillBeSent" => Some(1024),
        _ => None,
    };
    bytes.map_or(0, |bytes| usize::try_from(bytes).unwrap_or(usize::MAX))
}
