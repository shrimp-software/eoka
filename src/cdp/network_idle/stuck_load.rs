//! Tells a load that got stuck before an action from one the action awaits.
//!
//! A document's load event waits for every image, frame and script, so one
//! that never arrives keeps the page busy for good. A wait after an action
//! need not sit that out, provided nothing else can still bring a result:
//! the page was silent for long before the action, holds no connection open,
//! and has neither a request nor a timer left that began since.

use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;

use super::MAX_ACTIVE;

/// How many times a wait's own timeout the page must have been silent for.
const PATIENCE: u32 = 4;

/// What the page did besides the top document's own fetches.
pub(super) struct StuckLoad {
    /// The document is parsed: only what it embeds can hold its load event.
    parsed: bool,
    /// Requests and frame loads begun since the last wait ended.
    begun: HashSet<String>,
    /// Those still open, however old, that could carry a server's answer to an
    /// action: scripts and frames, as opposed to images, fonts and styles.
    carriers: HashSet<String>,
    /// Whether a request since the last wait may have told a server of an
    /// action.
    requested: bool,
    /// Open connections that can bring a result nobody requested: sockets,
    /// event streams, workers and the fetches of frames.
    channels: HashSet<String>,
    last_event: Instant,
    /// How long nothing at all happened, not counting actions and the waits
    /// after them; an event at any other time starts it again.
    silence: Duration,
    /// Since when the page has been silent, outside an action and its wait.
    silent_since: Option<Instant>,
    /// The page's timer count before the last action, until a wait ends.
    timers: Option<i64>,
}

impl StuckLoad {
    pub(super) fn new() -> Self {
        Self {
            parsed: false,
            begun: HashSet::new(),
            carriers: HashSet::new(),
            requested: false,
            channels: HashSet::new(),
            last_event: Instant::now(),
            silence: Duration::ZERO,
            silent_since: None,
            timers: None,
        }
    }

    /// Counts an event. True if a wait may be watching for it.
    pub(super) fn event(
        &mut self,
        method: &str,
        params: &Value,
        top_frame: &str,
        loader: &str,
    ) -> bool {
        let top = params["frameId"].as_str() == Some(top_frame);
        let id = |key: &str| params[key].as_str().unwrap_or_default();
        match method {
            "Page.lifecycleEvent" => {
                if top && id("loaderId") == loader && params["name"] == "DOMContentLoaded" {
                    self.parsed = true;
                }
                return false;
            }
            "Page.frameNavigated" => {
                let frame = &params["frame"];
                if frame["id"].as_str() == Some(top_frame)
                    && frame["loaderId"].as_str() != Some(loader)
                {
                    *self = Self::new();
                }
            }
            "Page.frameStartedLoading" => {
                insert(&mut self.begun, id("frameId"));
                if !top {
                    insert(&mut self.carriers, id("frameId"));
                }
            }
            "Page.frameStoppedLoading" => {
                self.begun.remove(id("frameId"));
                self.carriers.remove(id("frameId"));
            }
            "Network.requestWillBeSent" => {
                self.requested = true;
                match params["type"].as_str() {
                    // Nothing the page shows depends on a beacon's reply.
                    Some("Ping" | "CSPViolationReport") => return false,
                    Some("Fetch" | "XHR") if top => {}
                    Some("Fetch" | "XHR" | "EventSource") => {
                        insert(&mut self.channels, id("requestId"));
                    }
                    // The page's own requests are numbered "process.count". A
                    // script with another id starts a worker, whose traffic and
                    // timers this session never sees.
                    Some("Script") if !id("requestId").contains('.') => {
                        insert(&mut self.channels, id("requestId"));
                    }
                    Some("Script" | "Document") => {
                        insert(&mut self.begun, id("requestId"));
                        insert(&mut self.carriers, id("requestId"));
                    }
                    _ => insert(&mut self.begun, id("requestId")),
                }
            }
            "Network.webSocketCreated" => insert(&mut self.channels, id("requestId")),
            "Network.webTransportCreated" => insert(&mut self.channels, id("transportId")),
            "Network.loadingFinished" | "Network.loadingFailed" => {
                self.begun.remove(id("requestId"));
                self.carriers.remove(id("requestId"));
                self.channels.remove(id("requestId"));
            }
            "Network.webSocketClosed" => {
                self.channels.remove(id("requestId"));
            }
            "Network.webTransportClosed" => {
                self.channels.remove(id("transportId"));
            }
            "Network.responseReceived" | "Network.dataReceived" => {}
            _ => return false,
        }
        self.last_event = Instant::now();
        if self.silent_since.is_some() {
            self.silent_since = Some(self.last_event);
            self.silence = Duration::ZERO;
        }
        self.timers.is_some()
    }

    /// Whether only what the document embeds holds its load event, nothing
    /// else is open, and that load is no answer to the action either.
    fn stuck(&self) -> bool {
        self.parsed
            && self.begun.is_empty()
            && self.channels.is_empty()
            && (!self.requested || self.carriers.is_empty())
    }

    /// An action begins. True if a wait after it may ignore a pending load.
    pub(super) fn action_started(&mut self) -> bool {
        self.timers = None;
        if let Some(since) = self.silent_since.take() {
            self.silence = self.silence.saturating_add(since.elapsed());
        }
        self.stuck() && !self.silence.is_zero()
    }

    /// The action went through; the page had set `timers` before it.
    pub(super) fn action_sent(&mut self, timers: i64) {
        self.timers = Some(timers);
    }

    /// The timer count from before the action, if a wait of `timeout` may
    /// ignore the pending load.
    pub(super) fn ignorable(&self, timeout: Duration) -> Option<i64> {
        self.timers
            .filter(|_| self.silence >= timeout.saturating_mul(PATIENCE))
    }

    /// Since when nothing but the pending load is open.
    pub(super) fn quiet_since(&self) -> Option<Instant> {
        self.stuck().then_some(self.last_event)
    }

    /// A wait ended. What it left unfinished is part of the page from now on
    /// and has to prove itself stuck anew.
    pub(super) fn wait_ended(&mut self) {
        if !self.begun.is_empty() {
            self.begun.clear();
            self.silence = Duration::ZERO;
        }
        self.requested = false;
        self.silent_since = Some(Instant::now());
        self.timers = None;
    }
}

fn insert(open: &mut HashSet<String>, id: &str) {
    if open.len() < MAX_ACTIVE {
        open.insert(id.to_owned());
    }
}
