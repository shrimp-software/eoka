//! `Runtime.enable` emulation for proxy clients.
//!
//! `Runtime.enable` makes Chrome serialize console arguments, which pages can
//! detect. In emulation mode the proxy answers it locally and synthesizes the
//! execution-context events Playwright and Puppeteer wait for:
//!
//! - main worlds: the context id is read from an object resolved in that world
//!   (`Runtime.evaluate("document")` for the session's top frame,
//!   `DOM.resolveNode` of a child frame's document), never from a binding;
//! - isolated worlds the client names (`Page.createIsolatedWorld`,
//!   `Page.addScriptToEvaluateOnNewDocument` with `worldName`) are re-created
//!   after each navigation;
//! - `Page.frameNavigated` / `Page.frameDetached` retire the old contexts;
//! - `Runtime.addBinding`, which Chrome applies to later contexts only while
//!   Runtime is enabled, is repeated in each new context before the client
//!   hears of it;
//! - Playwright's `setContent` waits for a console message of its own, which is
//!   answered here;
//! - a page that Back takes out of Chrome's back/forward cache loads nothing, so
//!   Chrome reports neither its load nor its frames: both are reported here,
//!   or Playwright waits for the load until it times out;
//! - the first announcement waits for the replies to the client's earlier
//!   commands on that session, as Chrome's would: Playwright ignores a context
//!   whose frame it has not yet read from its own `Page.getFrameTree`.
//!
//! Other console and exception events are not delivered in this mode, and worker
//! sessions keep the real `Runtime.enable`.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;

use crate::cdp::transport::take_wrapping_id;
use crate::util::LockExt;

/// Ids for the proxy's own commands: above any client counter, within int32.
const OWN_ID_START: u64 = 2_000_000_000;
const OWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Commands the proxy sends on a client's sessions; their replies are taken
/// out of the upstream stream before it reaches the client.
pub(super) struct Own {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    upstream: mpsc::UnboundedSender<Message>,
}

impl Own {
    pub(super) fn new(upstream: mpsc::UnboundedSender<Message>) -> Arc<Self> {
        Arc::new(Self {
            next: AtomicU64::new(OWN_ID_START),
            pending: Mutex::default(),
            upstream,
        })
    }

    async fn send(&self, session: &str, method: &str, params: Value) -> Option<Value> {
        let id = take_wrapping_id(&self.next, OWN_ID_START, i32::MAX as u64);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock_unpoisoned().insert(id, sender);
        let command = json!({ "id": id, "method": method, "params": params, "sessionId": session });
        if self
            .upstream
            .send(Message::text(command.to_string()))
            .is_err()
        {
            self.pending.lock_unpoisoned().remove(&id);
            return None;
        }
        let Ok(reply) = tokio::time::timeout(OWN_TIMEOUT, receiver).await else {
            self.pending.lock_unpoisoned().remove(&id);
            return None;
        };
        let reply = reply.ok()?;
        if reply.get("error").is_some() {
            return None;
        }
        Some(reply["result"].clone())
    }

    /// Queue a command and drop its reply. Chrome runs a session's commands in
    /// order, so it is done before any command queued later.
    fn post(&self, session: &str, method: &str, params: &Value) {
        let id = take_wrapping_id(&self.next, OWN_ID_START, i32::MAX as u64);
        // `take` finds the id and removes it; nobody waits for the reply.
        let (sender, _) = oneshot::channel();
        self.pending.lock_unpoisoned().insert(id, sender);
        let command = json!({ "id": id, "method": method, "params": params, "sessionId": session });
        if self
            .upstream
            .send(Message::text(command.to_string()))
            .is_err()
        {
            self.pending.lock_unpoisoned().remove(&id);
        }
    }

    /// Route a reply to one of the proxy's own pending commands. True when
    /// consumed; any other message, including a client's own high id, passes.
    pub(super) fn take(&self, value: &Value) -> bool {
        let Some(id) = value["id"].as_u64().filter(|id| *id >= OWN_ID_START) else {
            return false;
        };
        let Some(sender) = self.pending.lock_unpoisoned().remove(&id) else {
            return false;
        };
        let _ = sender.send(value.clone());
        true
    }
}

#[derive(Default)]
struct SessionState {
    /// Isolated world names the client relies on.
    worlds: BTreeSet<String>,
    /// Announced context ids per frame.
    contexts: HashMap<String, Vec<i64>>,
    /// Bumped on every navigation of a frame, to drop stale announcements.
    generation: HashMap<String, u64>,
    announced: BTreeSet<i64>,
    /// The session's root frame. In an out-of-process iframe's session it
    /// has a `parentId`, so that alone does not mark the top frame.
    root: Option<String>,
    /// Frames known to be children inside this session (`Page.frameAttached`
    /// or the frame tree); any other navigating frame is the session's root.
    children: BTreeSet<String>,
}

impl SessionState {
    /// Drop a frame's announced contexts, returning them for destruction.
    fn forget_contexts(&mut self, frame: &str) -> Vec<i64> {
        let contexts = self.contexts.remove(frame).unwrap_or_default();
        for id in &contexts {
            self.announced.remove(id);
        }
        contexts
    }
}

/// A session's target type, as far as Runtime emulation cares.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionKind {
    Page,
    Iframe,
    /// Workers and anything else: they keep the real Runtime domain.
    Other,
}

impl SessionKind {
    fn parse(kind: &str) -> Self {
        match kind {
            "page" => Self::Page,
            "iframe" => Self::Iframe,
            _ => Self::Other,
        }
    }
}

/// A function name a client bound, and the one world it is for, if it named one.
#[derive(PartialEq, Eq)]
struct Binding {
    name: String,
    world: Option<String>,
}

/// Per client connection.
pub(super) struct Emulator {
    own: Arc<Own>,
    to_client: mpsc::Sender<Message>,
    /// Announcement tasks, aborted when the connection ends.
    tasks: Mutex<JoinSet<()>>,
    sessions: Mutex<HashMap<String, SessionState>>,
    /// Session types from `Target.attachedToTarget`, so workers keep the real domain.
    kinds: Mutex<HashMap<String, SessionKind>>,
    /// Client `Runtime.addBinding`s per session.
    bindings: Mutex<HashMap<String, Vec<Binding>>>,
    /// Client `Page.createIsolatedWorld` ids: (session, frame, world).
    worlds_pending: Mutex<HashMap<u64, (String, String, String)>>,
    /// Sessions whose client asked for `Page.lifecycleEvent`s.
    lifecycle: Mutex<BTreeSet<String>>,
    /// Client commands forwarded on a session and not yet answered.
    in_flight: Mutex<HashMap<String, BTreeSet<u64>>>,
    /// Woken whenever a reply to a client command reaches the client.
    answered: Notify,
}

/// What the client pump should do with a client message.
pub(super) enum Client {
    Forward,
    /// Answered locally; do not forward.
    Answered,
}

impl Emulator {
    pub(super) fn new(own: Arc<Own>, to_client: mpsc::Sender<Message>) -> Arc<Self> {
        Arc::new(Self {
            own,
            to_client,
            tasks: Mutex::default(),
            sessions: Mutex::default(),
            kinds: Mutex::default(),
            bindings: Mutex::default(),
            worlds_pending: Mutex::default(),
            lifecycle: Mutex::default(),
            in_flight: Mutex::default(),
            answered: Notify::new(),
        })
    }

    /// Stop announcement tasks; the connection is gone.
    pub(super) fn shutdown(&self) {
        self.tasks.lock_unpoisoned().abort_all();
    }

    fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock_unpoisoned();
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    async fn reply(&self, command: &Value) {
        let _ = self
            .to_client
            .send(Message::text(empty_reply(command)))
            .await;
    }

    async fn emit(&self, session: &str, method: &str, params: &Value) {
        let event = json!({ "method": method, "params": params, "sessionId": session });
        let _ = self.to_client.send(Message::text(event.to_string())).await;
    }

    async fn destroy(&self, session: &str, contexts: Vec<i64>) {
        for id in contexts {
            self.emit(
                session,
                "Runtime.executionContextDestroyed",
                &json!({ "executionContextId": id }),
            )
            .await;
        }
    }

    fn is_page_session(&self, session: &str) -> bool {
        self.kinds
            .lock_unpoisoned()
            .get(session)
            .is_none_or(|kind| *kind != SessionKind::Other)
    }

    /// Inspect a client command before it is forwarded.
    pub(super) async fn on_client(self: &Arc<Self>, command: &Value) -> Client {
        let verdict = self.inspect(command).await;
        if let (Client::Forward, Some(session), Some(id)) = (
            &verdict,
            command["sessionId"].as_str(),
            command["id"].as_u64(),
        ) {
            self.in_flight
                .lock_unpoisoned()
                .entry(session.to_owned())
                .or_default()
                .insert(id);
        }
        verdict
    }

    /// Wait until the client has the replies to these commands, as Chrome
    /// answers a session's commands before the events of a later one.
    async fn answered_before(&self, session: &str, earlier: &BTreeSet<u64>) {
        let all_answered = || {
            self.in_flight
                .lock_unpoisoned()
                .get(session)
                .is_none_or(|pending| pending.is_disjoint(earlier))
        };
        let _ = tokio::time::timeout(OWN_TIMEOUT, async {
            loop {
                let notified = self.answered.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if all_answered() {
                    return;
                }
                notified.await;
            }
        })
        .await;
    }

    async fn inspect(self: &Arc<Self>, command: &Value) -> Client {
        let Some(session) = command["sessionId"].as_str() else {
            return Client::Forward;
        };
        match command["method"].as_str() {
            Some("Runtime.enable") if self.is_page_session(session) => {
                self.reply(command).await;
                let fresh = {
                    let mut sessions = self.sessions.lock_unpoisoned();
                    let fresh = !sessions.contains_key(session);
                    if fresh {
                        sessions.insert(session.to_owned(), SessionState::default());
                    }
                    fresh
                };
                if fresh {
                    let earlier = self
                        .in_flight
                        .lock_unpoisoned()
                        .get(session)
                        .cloned()
                        .unwrap_or_default();
                    let this = Arc::clone(self);
                    let session = session.to_owned();
                    self.spawn(async move {
                        this.answered_before(&session, &earlier).await;
                        this.announce_session(&session).await;
                    });
                }
                Client::Answered
            }
            Some("Runtime.disable") => {
                let known = self.sessions.lock_unpoisoned().remove(session).is_some();
                if !known {
                    return Client::Forward;
                }
                self.reply(command).await;
                Client::Answered
            }
            Some("Runtime.addBinding") if self.is_page_session(session) => {
                self.add_binding(session, &command["params"]);
                Client::Forward
            }
            Some("Runtime.removeBinding") => {
                if let Some(known) = self.bindings.lock_unpoisoned().get_mut(session) {
                    known.retain(|binding| command["params"]["name"] != binding.name.as_str());
                }
                Client::Forward
            }
            Some("Page.setLifecycleEventsEnabled") => {
                let mut lifecycle = self.lifecycle.lock_unpoisoned();
                if command["params"]["enabled"] == true {
                    lifecycle.insert(session.to_owned());
                } else {
                    lifecycle.remove(session);
                }
                Client::Forward
            }
            Some("Runtime.callFunctionOn") => {
                self.answer_set_content(session, command).await;
                Client::Forward
            }
            Some("Page.addScriptToEvaluateOnNewDocument") => {
                if let Some(world) = command["params"]["worldName"].as_str() {
                    self.add_world(session, world);
                }
                Client::Forward
            }
            Some("Page.createIsolatedWorld") => {
                if let (Some(id), Some(frame), Some(world)) = (
                    command["id"].as_u64(),
                    command["params"]["frameId"].as_str(),
                    command["params"]["worldName"].as_str(),
                ) {
                    self.add_world(session, world);
                    self.worlds_pending
                        .lock_unpoisoned()
                        .insert(id, (session.to_owned(), frame.to_owned(), world.to_owned()));
                }
                Client::Forward
            }
            _ => Client::Forward,
        }
    }

    /// Remember a client's `Runtime.addBinding`. With a context id it is for
    /// that context alone.
    fn add_binding(&self, session: &str, params: &Value) {
        let Some(name) = params["name"].as_str() else {
            return;
        };
        if params.get("executionContextId").is_some() {
            return;
        }
        let binding = Binding {
            name: name.to_owned(),
            world: params["executionContextName"].as_str().map(str::to_owned),
        };
        let mut bindings = self.bindings.lock_unpoisoned();
        let known = bindings.entry(session.to_owned()).or_default();
        if !known.contains(&binding) {
            known.push(binding);
        }
    }

    /// Send the console message a Playwright `setContent` waits for. It goes
    /// out before the call itself: at this message the client starts waiting
    /// for the new content's load events.
    async fn answer_set_content(&self, session: &str, command: &Value) {
        let Some(tag) = set_content_tag(command) else {
            return;
        };
        let context = command["params"]["objectId"]
            .as_str()
            .and_then(context_of_object);
        let emulated = self.sessions.lock_unpoisoned().contains_key(session);
        let (Some(context), true) = (context, emulated) else {
            return;
        };
        let message = json!({
            "type": "debug",
            "args": [{ "type": "string", "value": tag }],
            "executionContextId": context,
            "timestamp": 0,
            "stackTrace": { "callFrames": [] },
        });
        self.emit(session, "Runtime.consoleAPICalled", &message)
            .await;
    }

    fn add_world(&self, session: &str, world: &str) {
        if world.is_empty() {
            return;
        }
        if let Some(state) = self.sessions.lock_unpoisoned().get_mut(session) {
            state.worlds.insert(world.to_owned());
        }
    }

    /// Retire the contexts of a frame that navigated before the client hears of
    /// the navigation, as Chrome does: a client that runs something at once must
    /// not take the old context.
    pub(super) async fn before_upstream(&self, value: &Value) {
        if value["method"] != "Page.frameNavigated" {
            return;
        }
        let Some(session) = value["sessionId"].as_str() else {
            return;
        };
        let frame = &value["params"]["frame"];
        let Some(frame_id) = frame["id"].as_str() else {
            return;
        };
        let iframe_session = self
            .kinds
            .lock_unpoisoned()
            .get(session)
            .is_some_and(|kind| *kind == SessionKind::Iframe);
        let top;
        let mut destroyed = Vec::new();
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(state) = sessions.get_mut(session) else {
                return;
            };
            // In an out-of-process iframe's session the root frame has a
            // `parentId` too; any frame not known as a child is the root.
            top = frame.get("parentId").is_none()
                || state.root.as_deref() == Some(frame_id)
                || (iframe_session && !state.children.contains(frame_id));
            if top {
                state.root = Some(frame_id.to_owned());
            }
            *state.generation.entry(frame_id.to_owned()).or_default() += 1;
            if top {
                state.contexts.clear();
                state.announced.clear();
            } else {
                destroyed = state.forget_contexts(frame_id);
            }
        }
        if top {
            self.emit(session, "Runtime.executionContextsCleared", &json!({}))
                .await;
        } else {
            self.destroy(session, destroyed).await;
        }
    }

    /// Observe an upstream message after it was forwarded to the client.
    pub(super) async fn on_upstream(self: &Arc<Self>, value: &Value) {
        if let Some(id) = value["id"].as_u64() {
            if let Some(session) = value["sessionId"].as_str() {
                let mut in_flight = self.in_flight.lock_unpoisoned();
                if let Some(pending) = in_flight.get_mut(session) {
                    if pending.remove(&id) {
                        self.answered.notify_waiters();
                    }
                }
            }
            let pending = self.worlds_pending.lock_unpoisoned().remove(&id);
            if let (Some((session, frame, world)), Some(context)) =
                (pending, value["result"]["executionContextId"].as_i64())
            {
                self.announce(&session, &frame, None, context, &world, "")
                    .await;
            }
            return;
        }
        let params = &value["params"];
        match value["method"].as_str() {
            Some("Target.attachedToTarget") => {
                if let (Some(session), Some(kind)) = (
                    params["sessionId"].as_str(),
                    params["targetInfo"]["type"].as_str(),
                ) {
                    self.kinds
                        .lock_unpoisoned()
                        .insert(session.to_owned(), SessionKind::parse(kind));
                }
            }
            Some("Page.frameNavigated") => {
                let Some(session) = value["sessionId"].as_str() else {
                    return;
                };
                let frame = &params["frame"];
                let Some(frame_id) = frame["id"].as_str() else {
                    return;
                };
                let origin = frame["securityOrigin"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                // `before_upstream` has just made a top frame the root.
                let top = {
                    let sessions = self.sessions.lock_unpoisoned();
                    let Some(state) = sessions.get(session) else {
                        return;
                    };
                    state.root.as_deref() == Some(frame_id)
                };
                let restored = top && params["type"] == "BackForwardCacheRestore";
                let this = Arc::clone(self);
                let (session, frame_id) = (session.to_owned(), frame_id.to_owned());
                self.spawn(async move {
                    if restored {
                        this.announce_restored(&session, &frame_id).await;
                        return;
                    }
                    this.announce_frame(&session, &frame_id, top, &origin).await;
                });
            }
            Some("Page.frameAttached") => {
                if let (Some(session), Some(frame_id)) =
                    (value["sessionId"].as_str(), params["frameId"].as_str())
                {
                    if let Some(state) = self.sessions.lock_unpoisoned().get_mut(session) {
                        state.children.insert(frame_id.to_owned());
                    }
                }
            }
            Some("Page.frameDetached") => {
                let (Some(session), Some(frame_id)) =
                    (value["sessionId"].as_str(), params["frameId"].as_str())
                else {
                    return;
                };
                let destroyed = {
                    let mut sessions = self.sessions.lock_unpoisoned();
                    let Some(state) = sessions.get_mut(session) else {
                        return;
                    };
                    // Forgetting the frame also drops announcements still
                    // in flight for it (see `announce`).
                    state.generation.remove(frame_id);
                    state.children.remove(frame_id);
                    state.forget_contexts(frame_id)
                };
                self.destroy(session, destroyed).await;
            }
            Some("Target.detachedFromTarget") => {
                if let Some(session) = params["sessionId"].as_str() {
                    self.sessions.lock_unpoisoned().remove(session);
                    self.kinds.lock_unpoisoned().remove(session);
                    self.bindings.lock_unpoisoned().remove(session);
                    self.in_flight.lock_unpoisoned().remove(session);
                    self.lifecycle.lock_unpoisoned().remove(session);
                    self.answered.notify_waiters();
                }
            }
            _ => {}
        }
    }

    async fn announce_session(&self, session: &str) {
        let Some(tree) = self.own.send(session, "Page.getFrameTree", json!({})).await else {
            return;
        };
        let mut frames = Vec::new();
        collect_frames(&tree["frameTree"], true, &mut frames);
        if let Some(state) = self.sessions.lock_unpoisoned().get_mut(session) {
            if let Some((root, _, _)) = frames.first() {
                state.root.get_or_insert_with(|| root.clone());
            }
            for (frame, top, _) in &frames {
                if !top {
                    state.children.insert(frame.clone());
                }
            }
        }
        for (frame, top, origin) in frames {
            self.announce_frame(session, &frame, top, &origin).await;
        }
    }

    /// Report the load and the frames of a page that came out of the
    /// back/forward cache complete, then its contexts.
    async fn announce_restored(&self, session: &str, root: &str) {
        let generation = self.generation(session, root);
        let Some(tree) = self.own.send(session, "Page.getFrameTree", json!({})).await else {
            return;
        };
        let mut frames = Vec::new();
        list_frames(&tree["frameTree"], &mut frames);
        if generation.is_none() || self.generation(session, root) != generation {
            return;
        }
        let lifecycle = self.lifecycle.lock_unpoisoned().contains(session);
        for frame in &frames {
            let Some(id) = frame["id"].as_str() else {
                continue;
            };
            if id != root {
                if let Some(state) = self.sessions.lock_unpoisoned().get_mut(session) {
                    state.children.insert(id.to_owned());
                }
                let attached = json!({ "frameId": id, "parentFrameId": frame["parentId"] });
                self.emit(session, "Page.frameAttached", &attached).await;
                let navigated = json!({ "frame": frame, "type": "Navigation" });
                self.emit(session, "Page.frameNavigated", &navigated).await;
            }
            if lifecycle {
                for name in [
                    "DOMContentLoaded",
                    "load",
                    "networkAlmostIdle",
                    "networkIdle",
                ] {
                    let event = json!({
                        "frameId": id,
                        "loaderId": frame["loaderId"],
                        "name": name,
                        "timestamp": 0,
                    });
                    self.emit(session, "Page.lifecycleEvent", &event).await;
                }
            }
        }
        for frame in &frames {
            if let Some(id) = frame["id"].as_str() {
                let origin = frame["securityOrigin"].as_str().unwrap_or_default();
                self.announce_frame(session, id, id == root, origin).await;
            }
        }
    }

    fn generation(&self, session: &str, frame: &str) -> Option<u64> {
        let sessions = self.sessions.lock_unpoisoned();
        let state = sessions.get(session)?;
        Some(state.generation.get(frame).copied().unwrap_or_default())
    }

    async fn announce_frame(&self, session: &str, frame: &str, top: bool, origin: &str) {
        let Some(generation) = self.generation(session, frame) else {
            return;
        };
        if let Some(context) = self.main_world(session, frame, top).await {
            self.announce(session, frame, Some(generation), context, "", origin)
                .await;
        }
        let worlds: Vec<String> = self
            .sessions
            .lock_unpoisoned()
            .get(session)
            .map(|state| state.worlds.iter().cloned().collect())
            .unwrap_or_default();
        for world in worlds {
            let created = self
                .own
                .send(
                    session,
                    "Page.createIsolatedWorld",
                    json!({ "frameId": frame, "worldName": world, "grantUniveralAccess": true }),
                )
                .await;
            if let Some(context) = created.and_then(|r| r["executionContextId"].as_i64()) {
                self.announce(session, frame, Some(generation), context, &world, origin)
                    .await;
            }
        }
    }

    /// The main world's context id, read from an object resolved there.
    async fn main_world(&self, session: &str, frame: &str, top: bool) -> Option<i64> {
        let object = if top {
            let result = self
                .own
                .send(
                    session,
                    "Runtime.evaluate",
                    json!({ "expression": "document" }),
                )
                .await?;
            result["result"]["objectId"].as_str()?.to_owned()
        } else {
            let owner = self
                .own
                .send(session, "DOM.getFrameOwner", json!({ "frameId": frame }))
                .await?;
            let described = self
                .own
                .send(
                    session,
                    "DOM.describeNode",
                    json!({ "backendNodeId": owner["backendNodeId"], "depth": 1, "pierce": true }),
                )
                .await?;
            let document = described["node"]["contentDocument"]["backendNodeId"].clone();
            let resolved = self
                .own
                .send(
                    session,
                    "DOM.resolveNode",
                    json!({ "backendNodeId": document }),
                )
                .await?;
            resolved["object"]["objectId"].as_str()?.to_owned()
        };
        let context = context_of_object(&object);
        let _ = self
            .own
            .send(
                session,
                "Runtime.releaseObject",
                json!({ "objectId": object }),
            )
            .await;
        context
    }

    /// Give a new context the client's bindings, as Chrome does while Runtime
    /// is enabled.
    fn install_bindings(&self, session: &str, context: i64, world: &str) {
        let names: Vec<String> = self
            .bindings
            .lock_unpoisoned()
            .get(session)
            .into_iter()
            .flatten()
            .filter(|binding| binding.world.as_deref().is_none_or(|only| only == world))
            .map(|binding| binding.name.clone())
            .collect();
        for name in names {
            self.own.post(
                session,
                "Runtime.addBinding",
                &json!({ "name": name, "executionContextId": context }),
            );
        }
    }

    async fn announce(
        &self,
        session: &str,
        frame: &str,
        generation: Option<u64>,
        context: i64,
        world: &str,
        origin: &str,
    ) {
        {
            let mut sessions = self.sessions.lock_unpoisoned();
            let Some(state) = sessions.get_mut(session) else {
                return;
            };
            // A detached frame is neither the root nor a known child.
            let forgotten = state.root.as_deref().is_some_and(|root| root != frame)
                && !state.children.contains(frame);
            if forgotten
                || generation
                    .is_some_and(|g| state.generation.get(frame).copied().unwrap_or_default() != g)
                || !state.announced.insert(context)
            {
                return;
            }
            state
                .contexts
                .entry(frame.to_owned())
                .or_default()
                .push(context);
        }
        self.install_bindings(session, context, world);
        let default = world.is_empty();
        self.emit(
            session,
            "Runtime.executionContextCreated",
            &json!({ "context": {
                "id": context,
                "origin": origin,
                "name": world,
                "uniqueId": format!("eoka-{context}"),
                "auxData": {
                    "isDefault": default,
                    "type": if default { "default" } else { "isolated" },
                    "frameId": frame,
                },
            }}),
        )
        .await;
    }
}

/// The frames of a tree, parents before their children.
fn list_frames<'a>(tree: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(&tree["frame"]);
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        list_frames(child, out);
    }
}

fn collect_frames(tree: &Value, top: bool, out: &mut Vec<(String, bool, String)>) {
    let frame = &tree["frame"];
    if let Some(id) = frame["id"].as_str() {
        let origin = frame["securityOrigin"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        out.push((id.to_owned(), top, origin));
    }
    if let Some(children) = tree["childFrames"].as_array() {
        for child in children {
            collect_frames(child, false, out);
        }
    }
}

/// The tag Playwright's `setContent` logs with `console.debug` and then waits
/// for, if `command` is that call.
fn set_content_tag(command: &Value) -> Option<&str> {
    command["params"]["arguments"]
        .as_array()?
        .iter()
        .filter_map(|argument| argument["value"]["o"].as_array())
        .flatten()
        .filter(|entry| entry["k"] == "tag")
        .find_map(|entry| entry["v"].as_str())
        .filter(|tag| tag.starts_with("--playwright--set--content--"))
}

/// An empty success reply to a client command.
pub(super) fn empty_reply(command: &Value) -> String {
    let mut reply = json!({ "id": command["id"], "result": {} });
    if let Some(session) = command.get("sessionId") {
        reply["sessionId"] = session.clone();
    }
    reply.to_string()
}

/// Chrome's remote object ids are `<isolate>.<context>.<object>`.
fn context_of_object(object_id: &str) -> Option<i64> {
    let mut parts = object_id.rsplitn(3, '.');
    let _object = parts.next()?;
    parts.next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_pending_own_replies_are_taken() {
        let (upstream, mut sent) = mpsc::unbounded_channel();
        let own = Own::new(upstream);
        // A client's own high id with nothing pending passes through.
        assert!(!own.take(&json!({ "id": OWN_ID_START + 5, "result": {} })));
        assert!(!own.take(&json!({ "id": 1, "result": {} })));
        let reply = {
            let own = Arc::clone(&own);
            tokio::spawn(async move { own.send("S", "DOM.enable", json!({})).await })
        };
        let Some(Message::Text(command)) = sent.recv().await else {
            panic!("no command sent");
        };
        let command: Value = serde_json::from_str(&command).unwrap();
        assert_eq!(command["sessionId"], "S");
        assert!(own.take(&json!({ "id": command["id"], "result": { "ok": true } })));
        assert_eq!(reply.await.unwrap(), Some(json!({ "ok": true })));
        assert!(own.pending.lock_unpoisoned().is_empty());
    }

    #[test]
    fn finds_the_tag_of_a_playwright_set_content() {
        let call = |tag: &str| {
            json!({"method":"Runtime.callFunctionOn","params":{"arguments":[
                {"objectId":"1.2.3"},{"value":true},
                {"value":{"o":[{"k":"html","v":"<p>"},{"k":"tag","v":tag}],"id":1}}]}})
        };
        let own = call("--playwright--set--content--ab--");
        assert_eq!(
            set_content_tag(&own),
            Some("--playwright--set--content--ab--")
        );
        assert_eq!(set_content_tag(&call("mine")), None);
        assert_eq!(set_content_tag(&json!({"params":{}})), None);
    }

    #[tokio::test]
    async fn answers_the_message_a_playwright_set_content_waits_for() {
        let (upstream, _sent) = mpsc::unbounded_channel();
        let (to_client, mut client) = mpsc::channel(8);
        let emulator = Emulator::new(Own::new(upstream), to_client);
        let enable = json!({"id":1,"method":"Runtime.enable","sessionId":"S"});
        emulator.on_client(&enable).await;
        let call = json!({"id":2,"method":"Runtime.callFunctionOn","sessionId":"S","params":{
            "objectId":"12.7.40",
            "arguments":[{"value":{"o":[{"k":"tag","v":"--playwright--set--content--a--"}]}}]}});
        assert!(matches!(emulator.on_client(&call).await, Client::Forward));
        client.recv().await.unwrap();
        let Some(Message::Text(event)) = client.recv().await else {
            panic!("no console message");
        };
        let event: Value = serde_json::from_str(&event).unwrap();
        assert_eq!(event["method"], "Runtime.consoleAPICalled");
        assert_eq!(event["params"]["executionContextId"], 7);
        assert_eq!(
            event["params"]["args"][0]["value"],
            "--playwright--set--content--a--"
        );
    }

    #[test]
    fn reads_the_context_from_an_object_id() {
        assert_eq!(context_of_object("-4952099289766318758.3.1"), Some(3));
        assert_eq!(context_of_object("12.7.40"), Some(7));
        assert_eq!(context_of_object("opaque"), None);
    }

    #[test]
    fn collects_frames_top_first() {
        let tree = json!({"frame":{"id":"A","securityOrigin":"https://a"},"childFrames":[{"frame":{"id":"B","parentId":"A"}}]});
        let mut frames = Vec::new();
        collect_frames(&tree, true, &mut frames);
        assert_eq!(
            frames,
            [
                ("A".into(), true, "https://a".into()),
                ("B".into(), false, String::new())
            ]
        );
    }
}
