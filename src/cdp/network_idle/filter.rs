//! Keeps the messages of a page's sockets off a slow link.
//!
//! `Network.enable` reports every WebSocket and server-sent message in full,
//! and Chrome has no option to leave them out. The monitor ignores them, but
//! from a distant Chrome they can fill the link and hold everything else up.
//! Pausing `Network` would lose requests: Chrome never lists the ones already
//! running. So once they measurably delay Chrome's answers, a hidden page inside
//! that Chrome watches the page instead and passes on all events but those
//! messages. It starts before the monitor's own session stops, so no request is
//! missed.

use super::{setup_commands, IdleState, TOO_MUCH};
use crate::cdp::{transport::parse_event, Transport};
use crate::util::LockExt;
use crate::{Error, Result};
use futures_util::future::{try_join, try_join3, try_join_all};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;

/// This many bytes of messages within one `WINDOW` are worth a look at whether
/// they delay Chrome's answers.
const BUDGET: usize = 64 * 1024;
const WINDOW: Duration = Duration::from_secs(2);
/// Until the next look if they do not.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// Older versions are not tested, and some open an ordinary tab instead of a
/// hidden page.
const OLDEST_CHROME: u32 = 156;
/// How often the hidden page hears from here, and how long it waits for that.
/// It closes itself then: Chrome keeps the sessions of a connection that is dead
/// but was never closed.
const KEEP_ALIVE: Duration = Duration::from_secs(60);
const PATIENCE: Duration = Duration::from_secs(5 * 60);
const SCRIPT: &str = include_str!("filter.js");

/// The hidden page. Chrome closes it when this connection ends.
#[derive(Clone)]
struct Helper {
    target: String,
    session: String,
}

enum Stage {
    /// Never again for this monitor: it was closed, or filtering failed.
    Off,
    /// No message has arrived so far.
    Unasked,
    Counting {
        since: Instant,
        bytes: usize,
    },
    /// A task is finding out whether to filter, or opening the hidden page.
    Starting,
    Filtering {
        helper: Helper,
        /// The monitor's own session has stopped watching the network.
        alone: bool,
    },
}

pub(super) struct Filter {
    transport: Weak<Transport>,
    /// The monitor's own session.
    session: String,
    target: String,
    /// How long Chrome takes to answer when nothing else is on the link.
    distance: Duration,
    stage: Mutex<Stage>,
}

impl Filter {
    pub(super) fn new(
        transport: &Arc<Transport>,
        session: &str,
        target: &str,
        distance: Duration,
    ) -> Self {
        Self {
            transport: Arc::downgrade(transport),
            session: session.into(),
            target: target.into(),
            distance,
            stage: Mutex::new(Stage::Unasked),
        }
    }

    /// An event of the monitor's own session or of the hidden page's.
    pub(super) fn event(
        &self,
        state: &Arc<IdleState>,
        session: &str,
        method: &str,
        params: &Value,
    ) {
        let mut stage = self.stage.lock_unpoisoned();
        if session == self.session {
            if !matches!(*stage, Stage::Filtering { alone: true, .. }) {
                state.event(method, params);
            }
            if let Some(bytes) = message_bytes(method, params) {
                stage.count(state, bytes);
            }
            return;
        }
        let Stage::Filtering { alone, .. } = *stage else {
            return;
        };
        match method {
            "Runtime.bindingCalled" => {
                let Some(event) = params["payload"].as_str().and_then(parse_event) else {
                    return self.lost(state, &mut stage);
                };
                // Both sessions report the same bytes: count them once.
                let counts = matches!(
                    event.method.as_str(),
                    "Network.responseReceived" | "Network.dataReceived"
                );
                if alone || !counts {
                    state.event(&event.method, &event.params);
                }
            }
            "Inspector.targetCrashed" => self.lost(state, &mut stage),
            _ => {}
        }
    }

    /// A session of this monitor ended. True if it was the hidden page's.
    pub(super) fn detached(&self, state: &Arc<IdleState>, session: &str) -> bool {
        if session == self.session {
            self.close();
            return false;
        }
        self.lost(state, &mut self.stage.lock_unpoisoned());
        true
    }

    /// The hidden page is gone, and with it what the page has been requesting.
    /// Goes back to the monitor's own session, which is trusted again from the
    /// next navigation, as after attaching.
    fn lost(&self, state: &Arc<IdleState>, stage: &mut Stage) {
        let Stage::Filtering { helper, alone } = std::mem::replace(stage, Stage::Off) else {
            return;
        };
        state.lose_track();
        if let Some(transport) = self.transport.upgrade() {
            close(&transport, helper.target, Some(helper.session));
        }
        // Otherwise `start` is about to notice.
        if alone {
            tokio::spawn(watch_directly(Arc::clone(state)));
        }
    }

    /// Waits until every event Chrome has sent so far has been counted. False
    /// if that is always so, because no hidden page passes them on.
    pub(super) async fn caught_up(&self) -> Result<bool> {
        let session = match &*self.stage.lock_unpoisoned() {
            Stage::Filtering { helper, .. } => helper.session.clone(),
            _ => return Ok(false),
        };
        let transport = self
            .transport
            .upgrade()
            .ok_or_else(|| Error::transport("Network idle transport disconnected"))?;
        evaluate(&transport, &session, "caughtUp()").await?;
        Ok(true)
    }

    /// Whether the messages are, or are about to be, kept off the link.
    pub(super) fn is_filtering(&self) -> bool {
        matches!(*self.stage.lock_unpoisoned(), Stage::Filtering { .. })
    }

    /// Ends filtering and closes the hidden page.
    pub(super) fn close(&self) {
        let stage = std::mem::replace(&mut *self.stage.lock_unpoisoned(), Stage::Off);
        if let (Stage::Filtering { helper, .. }, Some(transport)) =
            (stage, self.transport.upgrade())
        {
            close(&transport, helper.target, Some(helper.session));
        }
    }
}

impl Stage {
    fn counting() -> Self {
        Self::Counting {
            since: Instant::now(),
            bytes: 0,
        }
    }

    fn count(&mut self, state: &Arc<IdleState>, message: usize) {
        match self {
            Self::Unasked => {
                *self = Self::Starting;
                tokio::spawn(check_version(Arc::clone(state)));
            }
            Self::Counting { since, bytes } => {
                if since.elapsed() >= WINDOW {
                    (*since, *bytes) = (Instant::now(), 0);
                }
                *bytes += message;
                if *bytes >= BUDGET {
                    *self = Self::Starting;
                    tokio::spawn(start(Arc::clone(state)));
                }
            }
            _ => {}
        }
    }
}

/// The size of the socket or event stream message that an event carries.
fn message_bytes(method: &str, params: &Value) -> Option<usize> {
    let message = match method {
        "Network.webSocketFrameReceived" | "Network.webSocketFrameSent" => {
            &params["response"]["payloadData"]
        }
        "Network.eventSourceMessageReceived" => &params["data"],
        _ => return None,
    };
    Some(message.as_str().map_or(0, str::len))
}

/// Asks at the first message whether this Chrome has hidden pages: later, the
/// answer could be held up itself.
async fn check_version(state: Arc<IdleState>) {
    let Some(filter) = &state.filter else { return };
    let Some(transport) = filter.transport.upgrade() else {
        return;
    };
    let version = transport
        .send::<_, Value>("Browser.getVersion", &json!({}))
        .await;
    let suits = version.is_ok_and(|version| {
        // `HeadlessChrome`, the old headless mode, would open a tab.
        let major = version["product"]
            .as_str()
            .and_then(|product| product.strip_prefix("Chrome/")?.split('.').next());
        major.is_some_and(|major| major.parse().is_ok_and(|major: u32| major >= OLDEST_CHROME))
    });
    let mut stage = filter.stage.lock_unpoisoned();
    if matches!(*stage, Stage::Starting) {
        *stage = if suits { Stage::counting() } else { Stage::Off };
    }
}

/// Whether Chrome's answers are held up, by half as long again as they take on
/// an empty link.
async fn held_up(transport: &Transport, distance: Duration) -> Result<bool> {
    let params = json!({});
    let answer = transport.send::<_, Value>("Browser.getVersion", &params);
    match tokio::time::timeout(distance * 3 / 2, answer).await {
        Ok(answer) => answer.map(|_| false),
        Err(_) => Ok(true),
    }
}

/// Hands the watching over to a hidden page if the messages hold Chrome's
/// answers up. If that fails, all stays as it was.
async fn start(state: Arc<IdleState>) {
    let Some(filter) = &state.filter else { return };
    let Some(transport) = filter.transport.upgrade() else {
        return;
    };
    let opened = async {
        // The monitor may have been closed meanwhile.
        if !held_up(&transport, filter.distance).await?
            || !matches!(*filter.stage.lock_unpoisoned(), Stage::Starting)
        {
            return Ok(None);
        }
        open(&transport, &state, filter).await.map(Some)
    }
    .await;
    let helper = match opened {
        Ok(Some(helper)) => helper,
        Ok(None) => {
            drop(transport);
            tokio::time::sleep(LOOK_AGAIN).await;
            let mut stage = filter.stage.lock_unpoisoned();
            if matches!(*stage, Stage::Starting) {
                *stage = Stage::counting();
            }
            return;
        }
        Err(error) => {
            tracing::debug!(%error, "Socket messages cannot be filtered in this browser");
            *filter.stage.lock_unpoisoned() = Stage::Off;
            return;
        }
    };
    {
        let mut stage = filter.stage.lock_unpoisoned();
        if !matches!(*stage, Stage::Starting) {
            // The monitor was closed meanwhile.
            return close(&transport, helper.target, Some(helper.session));
        }
        *stage = Stage::Filtering {
            helper,
            alone: false,
        };
    }
    // The messages are too much for the link: nothing else may keep asking for
    // them, and they are no longer counted here.
    state.loaded(TOO_MUCH);
    // From here on both sessions are followed. An event the hidden page sent
    // earlier came from the monitor's own session too.
    let stopped = transport
        .send_to_session_str::<_, Value>(&filter.session, "Network.disable", &json!({}))
        .await;
    let mut stage = filter.stage.lock_unpoisoned();
    match &mut *stage {
        Stage::Filtering { alone, .. } => {
            *alone = true;
            state.forget_bodies();
            if let Err(error) = stopped {
                tracing::debug!(%error, "Network monitor may still receive socket messages");
            }
            tokio::spawn(keep_alive(Arc::downgrade(&state)));
        }
        _ => {
            tokio::spawn(watch_directly(Arc::clone(&state)));
        }
    }
}

/// Tells the hidden page that it is still needed, for as long as it is.
async fn keep_alive(state: Weak<IdleState>) {
    loop {
        tokio::time::sleep(KEEP_ALIVE).await;
        let Some(state) = state.upgrade() else { return };
        let Some(filter) = &state.filter else { return };
        match filter.caught_up().await {
            Ok(false) => return,
            Ok(true) => {}
            Err(error) => tracing::debug!(%error, "Hidden page did not answer"),
        }
    }
}

/// Opens the hidden page and has it watch the monitor's target.
async fn open(
    transport: &Arc<Transport>,
    state: &Arc<IdleState>,
    filter: &Filter,
) -> Result<Helper> {
    let created: Value = transport
        .send(
            "Target.createTarget",
            &json!({"url":"about:blank","hidden":true,"background":true}),
        )
        .await?;
    let target = created["targetId"]
        .as_str()
        .ok_or_else(|| Error::cdp_msg("Target.createTarget returned no targetId"))?
        .to_owned();
    let watching = async {
        let expose = json!({"targetId":target,"bindingName":"eokaBrowser"});
        let (session, info, _) = try_join3(
            transport.attach_to_target(&target),
            transport.target_info(&target),
            transport.send::<_, Value>("Target.exposeDevToolsProtocol", &expose),
        )
        .await?;
        // It opened an ordinary tab all the same.
        if info["targetInfo"]["type"] != "other" {
            return Err(Error::cdp_msg("Chrome cannot open a hidden page"));
        }
        transport.install_idle_route(&session, state);
        let script = format!(
            "({SCRIPT})({}, {}, {}, {})",
            json!(filter.target),
            json!(setup_commands()),
            json!(target),
            PATIENCE.as_millis(),
        );
        let started = try_join(
            transport.send_to_session_str::<_, Value>(
                &session,
                "Runtime.addBinding",
                &json!({"name":"eokaEvent"}),
            ),
            evaluate(transport, &session, &script),
        )
        .await;
        if let Err(error) = started {
            transport.remove_idle_route(&session);
            return Err(error);
        }
        Ok(session)
    }
    .await;
    match watching {
        Ok(session) => Ok(Helper { target, session }),
        Err(error) => {
            close(transport, target, None);
            Err(error)
        }
    }
}

/// Runs `expression`, which resolves to `true`, in the hidden page.
async fn evaluate(transport: &Transport, session: &str, expression: &str) -> Result<()> {
    let reply: Value = transport
        .send_to_session_str(
            session,
            "Runtime.evaluate",
            &json!({"expression":expression,"awaitPromise":true,"returnByValue":true}),
        )
        .await?;
    if reply["result"]["value"] == true {
        return Ok(());
    }
    let reason = &reply["exceptionDetails"]["exception"]["description"];
    Err(Error::cdp_msg(format!(
        "Network idle filter failed: {}",
        reason.as_str().unwrap_or("no result")
    )))
}

/// Closes the hidden page without waiting for it.
fn close(transport: &Arc<Transport>, target: String, session: Option<String>) {
    if let Some(session) = session {
        transport.remove_idle_route(&session);
    }
    let transport = Arc::clone(transport);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            let closed = transport
                .send::<_, Value>("Target.closeTarget", &json!({"targetId":target}))
                .await;
            if let Err(error) = closed {
                tracing::debug!(%error, "Hidden page was not closed");
            }
        });
    }
}

/// Watches on the monitor's own session again after [`Filter::lost`].
async fn watch_directly(state: Arc<IdleState>) {
    let Some(filter) = &state.filter else { return };
    let Some(transport) = filter.transport.upgrade() else {
        return;
    };
    let started = try_join_all(setup_commands().map(|(method, params)| {
        let transport = &transport;
        async move {
            transport
                .send_to_session_str::<_, Value>(&filter.session, method, &params)
                .await
        }
    }))
    .await;
    if let Err(error) = started {
        tracing::debug!(%error, "Network monitor could not start again");
        return state.fail("Network idle monitoring could not start again");
    }
    state.regain_track();
}
