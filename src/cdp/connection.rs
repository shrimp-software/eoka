//! CDP Connection/Session Management
//!
//! Manages browser and page sessions over the CDP transport.

mod document;
pub(crate) use document::ObjectGroup;
mod capture;
mod network;
pub(crate) use capture::LastPicture;
mod page;
pub(crate) use page::{
    ignore_cert_errors_everywhere, set_up_shared_workers, ChildSetup, ClientContexts, PopupTargets,
};

use futures_util::{
    future::{select, Either},
    FutureExt as _,
};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use super::transport::{TargetLifecycle, Transport};
use super::types::*;
use crate::error::{Error, Result};
use crate::page::HeldInputState;
use crate::util::LockExt;
use crate::{SessionId, TargetId};

type TargetRegistry = Arc<Mutex<HashMap<String, Arc<TargetState>>>>;

struct TargetState {
    actions: Arc<crate::action::ActionState>,
    held_input: Arc<tokio::sync::Mutex<HeldInputState>>,
    headers: Arc<super::headers::HeaderState>,
    monitor: tokio::sync::Mutex<Option<Arc<super::network_idle::NetworkMonitor>>>,
    viewport: Arc<tokio::sync::Mutex<page::ViewportState>>,
    recording: crate::recording::RecordingSlot,
    child_frames: Arc<Mutex<page::Children>>,
    silent_frames: Mutex<crate::page::SilentFrames>,
    /// A garbage collection of this tab is not answered yet.
    #[cfg(any(target_os = "linux", test))]
    collecting: std::sync::atomic::AtomicBool,
    /// The window this tab takes turns in, once it had to.
    window: tokio::sync::OnceCell<super::window_turns::Window>,
}

fn state_for_target(
    registry: &TargetRegistry,
    target_id: &str,
    transport: &Transport,
) -> Arc<TargetState> {
    let mut targets = registry.lock_unpoisoned();
    if let Some(state) = targets.get(target_id) {
        return Arc::clone(state);
    }
    let state = Arc::new(TargetState {
        actions: Arc::default(),
        held_input: Arc::default(),
        headers: Arc::default(),
        monitor: tokio::sync::Mutex::new(None),
        viewport: page::viewport_for_target(transport.browser_endpoint(), target_id),
        recording: crate::recording::recording_for_target(transport.browser_endpoint(), target_id),
        child_frames: Arc::default(),
        #[cfg(any(target_os = "linux", test))]
        collecting: std::sync::atomic::AtomicBool::default(),
        silent_frames: Mutex::default(),
        window: tokio::sync::OnceCell::new(),
    });
    targets.insert(target_id.to_owned(), Arc::clone(&state));
    state
}

async fn attach_session(
    transport: &Arc<Transport>,
    targets: &TargetRegistry,
    target_id: &str,
) -> Result<Session> {
    let session_id = transport.attach_to_target(target_id).await?;
    Ok(Session {
        transport: Arc::clone(transport),
        session_id: session_id.into(),
        target_id: target_id.into(),
        target: state_for_target(targets, target_id, transport),
        targets: Arc::clone(targets),
    })
}

/// Release retained state for a target that no longer exists.
async fn remove_target_state(registry: &TargetRegistry, target_id: &str) {
    let state = registry.lock_unpoisoned().remove(target_id);
    if let Some(state) = state {
        if let Some(monitor) = state.monitor.lock().await.as_ref() {
            monitor.closed();
        }
    }
}

/// Upper bound for the existence probe after a session detaches.
const TARGET_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Remove per-target state when Chrome destroys a target, whoever closed it.
/// A detached session alone does not prove the target is gone (eoka detaches
/// its own helper sessions), so detachment of a known target is confirmed with
/// `Target.getTargetInfo`. Holds only weak references.
fn spawn_target_lifecycle(transport: &Arc<Transport>, registry: &TargetRegistry) {
    let mut events = transport.watch_target_lifecycle();
    let transport = Arc::downgrade(transport);
    let registry = Arc::downgrade(registry);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let Some(targets) = registry.upgrade() else {
                break;
            };
            let target_id = match event {
                TargetLifecycle::Destroyed { target_id } => target_id,
                TargetLifecycle::Detached { target_id } => {
                    let known = targets.lock_unpoisoned().contains_key(&target_id);
                    if !known || !target_is_gone(&transport, &target_id).await {
                        continue;
                    }
                    target_id
                }
            };
            remove_target_state(&targets, &target_id).await;
        }
    });
}

async fn target_is_gone(transport: &Weak<Transport>, target_id: &str) -> bool {
    let Some(transport) = transport.upgrade() else {
        return false;
    };
    let probe = transport.target_info(target_id);
    // -32602 is Chrome's "No target with given id found".
    matches!(
        tokio::time::timeout(TARGET_PROBE_TIMEOUT, probe).await,
        Ok(Err(error)) if matches!(error.cdp_context(), Some((_, Some(-32602))))
    )
}

/// How long a close waits for Chrome's storage process.
const STORAGE_WAIT: Duration = Duration::from_secs(2);
/// How long a Chrome whose profile is thrown away has to answer `Browser.close`.
const CLOSE_ANSWER: Duration = Duration::from_secs(5);

/// A CDP connection to Chrome
#[derive(Clone)]
pub struct Connection {
    transport: Arc<Transport>,
    /// Target state survives dropped Page handles, including failed header cleanup.
    /// Target closure (by eoka, the site or Chrome) or connection teardown
    /// releases the retained state.
    targets: TargetRegistry,
}

impl Connection {
    /// Create a new connection wrapping a transport
    pub(crate) fn new(transport: Transport) -> Self {
        let transport = Arc::new(transport);
        let targets: TargetRegistry = Arc::new(Mutex::new(HashMap::new()));
        spawn_target_lifecycle(&transport, &targets);
        Self { transport, targets }
    }

    /// A check for whether eoka has attached a target itself. Holds the
    /// registry weakly, so it never outlives the connection's state.
    #[cfg(feature = "cdp-proxy")]
    pub(crate) fn target_lookup(&self) -> impl Fn(&str) -> bool + Send + Sync + 'static {
        let targets = Arc::downgrade(&self.targets);
        move |target_id| {
            targets
                .upgrade()
                .is_some_and(|targets| targets.lock_unpoisoned().contains_key(target_id))
        }
    }

    /// Drop eoka's state for a target, as if Chrome had destroyed it.
    #[cfg(feature = "cdp-proxy")]
    pub(crate) async fn forget_target(&self, target_id: &str) {
        remove_target_state(&self.targets, target_id).await;
    }

    /// Apply `metrics` (`Emulation.setDeviceMetricsOverride` parameters) on
    /// the session that holds eoka's viewport for a target. Nothing to do
    /// when eoka never set one there.
    #[cfg(feature = "cdp-proxy")]
    pub(crate) async fn mirror_viewport(
        &self,
        target_id: &str,
        metrics: serde_json::Value,
    ) -> Result<()> {
        let state = self.targets.lock_unpoisoned().get(target_id).cloned();
        match state {
            Some(state) => {
                page::mirror_metrics(&state.viewport, metrics, self.transport.command_timeout())
                    .await
            }
            None => Ok(()),
        }
    }

    /// Replace eoka's timezone on a page and in its out-of-process iframes.
    /// `holder` is the session that holds it, if not the page's own.
    #[cfg(feature = "cdp-proxy")]
    pub(crate) async fn replace_timezone(
        &self,
        target_id: &str,
        holder: Option<&str>,
        timezone: &str,
    ) -> Result<()> {
        let missing = || Error::transport("eoka holds no session on this page");
        let state = self.targets.lock_unpoisoned().get(target_id).cloned();
        let state = state.ok_or_else(missing)?;
        let own = page::viewport_session(&state.viewport).await;
        let session_id = holder.map(Arc::from).or(own).ok_or_else(missing)?;
        let session = Session {
            transport: Arc::clone(&self.transport),
            session_id: SessionId::from(&*session_id),
            target_id: TargetId::from(target_id),
            target: state,
            targets: Arc::clone(&self.targets),
        };
        session.replace_timezone(timezone).await
    }

    /// Get a reference to the transport
    pub fn transport(&self) -> &Arc<Transport> {
        &self.transport
    }

    pub(crate) async fn version(&self) -> Result<BrowserGetVersionResult> {
        self.transport.send("Browser.getVersion", &Empty {}).await
    }

    /// Open a page at `url`, in `browser_context` when given. With
    /// `new_window` it gets a window of its own instead of a background tab:
    /// a background tab is hidden, renders no animation frames and so can't be
    /// acted on while another tab of its window is in front.
    pub(crate) async fn create_target(
        &self,
        url: &str,
        browser_context: Option<&str>,
        new_window: bool,
        background: bool,
    ) -> Result<String> {
        // Until the tab is there, and in front.
        let _turns = if new_window || background {
            Vec::new()
        } else {
            self.transport.windows.turns_to_open_a_tab().await
        };
        let result: TargetCreateTargetResult = self
            .transport
            .send(
                "Target.createTarget",
                &TargetCreateTarget {
                    url,
                    browser_context_id: browser_context,
                    new_window,
                    background,
                },
            )
            .await?;
        Ok(result.target_id)
    }

    /// Create an isolated browser context (its own cookies, storage and
    /// cache) and return its id.
    pub(crate) async fn create_browser_context(
        &self,
        proxy_server: Option<&str>,
        proxy_bypass: Option<&str>,
    ) -> Result<String> {
        // A context outlives no connection: one a killed client created
        // would otherwise stay open in a shared Chrome.
        let mut params = serde_json::json!({ "disposeOnDetach": true });
        if let Some(server) = proxy_server {
            params["proxyServer"] = server.into();
        }
        if let Some(bypass) = proxy_bypass {
            params["proxyBypassList"] = bypass.into();
        }
        let result: serde_json::Value = self
            .transport
            .send("Target.createBrowserContext", &params)
            .await?;
        result["browserContextId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| {
                Error::cdp_msg("Target.createBrowserContext returned no browserContextId")
            })
    }

    /// Dispose of a browser context, closing its pages.
    pub(crate) async fn dispose_browser_context(&self, browser_context: &str) -> Result<()> {
        self.transport
            .send::<_, serde_json::Value>(
                "Target.disposeBrowserContext",
                &serde_json::json!({ "browserContextId": browser_context }),
            )
            .await?;
        Ok(())
    }

    pub(crate) async fn attach_to_target(&self, target_id: &str) -> Result<Session> {
        attach_session(&self.transport, &self.targets, target_id).await
    }

    /// Track a page's network activity on a private session, unless a healthy
    /// monitor already does.
    pub(crate) async fn monitor_network(&self, target_id: &str, fresh: bool) -> Result<()> {
        let target = state_for_target(&self.targets, target_id, &self.transport);
        let mut monitor = target.monitor.lock().await;
        // A failed monitor (detached session, crash, overflow) never recovers;
        // replace it. Dropping the old one detaches its private session.
        if monitor.as_ref().is_none_or(|monitor| monitor.failed()) {
            *monitor = Some(Arc::new(
                super::network_idle::NetworkMonitor::start(&self.transport, target_id, fresh)
                    .await?,
            ));
        }
        Ok(())
    }

    pub(crate) async fn close_target(&self, target_id: &str) -> Result<()> {
        let connection = self.clone();
        let target_id = target_id.to_owned();
        owned_teardown(async move { connection.close_target_owned(&target_id).await }).await
    }

    async fn close_target_owned(&self, target_id: &str) -> Result<()> {
        let cleanup = self.cancel_target_recording(target_id).await;
        let closed: Result<TargetCloseTargetResult> = self
            .transport
            .send(
                "Target.closeTarget",
                &TargetCloseTarget {
                    target_id: target_id.to_string(),
                },
            )
            .await;
        if matches!(&closed, Ok(result) if result.success) {
            remove_target_state(&self.targets, target_id).await;
        }
        combine_teardown("Target close", closed.map(drop), cleanup)
    }

    pub(crate) async fn get_targets(&self) -> Result<Vec<TargetInfo>> {
        let result: TargetGetTargetsResult =
            self.transport.send("Target.getTargets", &Empty {}).await?;
        Ok(result.target_infos)
    }

    pub(crate) async fn activate_target(&self, target_id: &str) -> Result<()> {
        self.send_void(
            "Target.activateTarget",
            &TargetActivateTarget {
                target_id: target_id.to_string(),
            },
        )
        .await
    }

    /// Send a command and discard its result.
    async fn send_void<C: serde::Serialize>(&self, method: &str, params: &C) -> Result<()> {
        self.transport
            .send::<_, serde_json::Value>(method, params)
            .await?;
        Ok(())
    }

    /// Close the browser. With a `durable` profile, what its pages stored is
    /// on its way to the disk first.
    pub(crate) async fn close(&self, durable: bool) -> Result<()> {
        let connection = self.clone();
        owned_teardown(async move { connection.close_owned(durable).await }).await
    }

    /// Wait until Chrome's storage process has caught up, for at most
    /// [`STORAGE_WAIT`]. Chrome does not wait for it when it exits, so a write
    /// to `localStorage` that this process has not got to would be lost.
    ///
    /// The question is to clear the `localStorage` of an origin that cannot
    /// exist: the process answers it, and nothing is deleted. Chrome takes it
    /// only on a page's session.
    async fn settle_storage(&self) {
        let settled = tokio::time::timeout(STORAGE_WAIT, async {
            for target in self.get_targets().await? {
                if target.r#type != "page" {
                    continue;
                }
                let asked = async {
                    let session = self.transport.attach_to_target(&target.target_id).await?;
                    let clear = serde_json::json!({
                        "origin": "https://eoka.invalid", "storageTypes": "local_storage",
                    });
                    self.transport
                        .send_to_session_str::<_, serde_json::Value>(
                            &session,
                            "Storage.clearDataForOrigin",
                            &clear,
                        )
                        .await
                };
                match asked.await {
                    Ok(_) => break,
                    Err(error) => tracing::debug!("a tab did not reach the storage: {error}"),
                }
            }
            Ok::<_, Error>(())
        });
        match settled.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::debug!("could not wait for the storage: {error}"),
            Err(_) => tracing::warn!("Chrome's storage process did not answer before the close"),
        }
    }

    async fn close_owned(&self, durable: bool) -> Result<()> {
        let cleanup = self.cancel_recordings().await;
        if durable {
            self.settle_storage().await;
        }
        let told = self.send_void("Browser.close", &Empty {});
        let told = if durable {
            Ok(told.await)
        } else {
            tokio::time::timeout(CLOSE_ANSWER, told).await
        };
        match told {
            Ok(Ok(())) => {}
            // Chrome may close the socket before acknowledging Browser.close.
            // Transport::close still terminates and reaps managed Chrome.
            Ok(Err(error)) => tracing::debug!("Browser.close command did not complete: {error}"),
            Err(_) => tracing::warn!("Chrome did not answer Browser.close"),
        }
        let exited = self
            .transport
            .wait_for_owned_exit(std::time::Duration::from_secs(5))
            .await;
        if matches!(exited, Ok(false)) {
            tracing::warn!("Chrome did not exit after Browser.close; terminating it");
        }
        let closed = self.transport.close().await;
        combine_teardown(
            "Browser close",
            combine_teardown("Browser process wait", exited.map(|_| ()), closed),
            cleanup,
        )
    }
}

impl Connection {
    async fn cancel_target_recording(&self, target_id: &str) -> Result<()> {
        let slot = self
            .targets
            .lock_unpoisoned()
            .get(target_id)
            .map(|state| Arc::clone(&state.recording));
        if let Some(slot) = slot {
            crate::recording::cancel_slot(&slot)
                .await
                .map_err(|error| {
                    crate::Error::cdp_msg(format!("Recording cleanup before target close: {error}"))
                })?;
        }
        Ok(())
    }

    pub(crate) async fn cancel_recordings(&self) -> Result<()> {
        let slots: Vec<_> = self
            .targets
            .lock_unpoisoned()
            .values()
            .map(|state| Arc::clone(&state.recording))
            .collect();
        let mut cleanup = Vec::new();
        let mut tasks = tokio::task::JoinSet::new();
        for slot in slots {
            let transport = Arc::clone(&self.transport);
            tasks.spawn(async move {
                crate::recording::cancel_owned_slot(&slot, &transport, None).await
            });
        }
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => cleanup.push(error.to_string()),
                Err(error) => cleanup.push(format!("Recording cleanup task failed: {error}")),
            }
        }
        if cleanup.is_empty() {
            Ok(())
        } else {
            Err(crate::Error::cdp_msg(format!(
                "Recording cleanup: {}",
                cleanup.join("; ")
            )))
        }
    }

    pub(crate) async fn disconnect(&self) -> Result<()> {
        let connection = self.clone();
        owned_teardown(async move {
            let cleanup = connection.cancel_recordings().await;
            let closed = connection.transport.close().await;
            combine_teardown("Browser disconnect", closed, cleanup)
        })
        .await
    }
}

/// A CDP session attached to a specific target. Cheap to clone; clones share
/// the underlying transport and per-target input, header and network state.
#[derive(Clone)]
pub struct Session {
    transport: Arc<Transport>,
    #[expect(clippy::struct_field_names, reason = "the CDP sessionId")]
    session_id: SessionId,
    target_id: TargetId,
    /// Per-target native input state shared by Page and Human helpers.
    target: Arc<TargetState>,
    targets: TargetRegistry,
}

impl Session {
    #[cfg(feature = "recording")]
    pub(crate) fn recording_slot(&self) -> crate::recording::RecordingSlot {
        Arc::clone(&self.target.recording)
    }

    pub(crate) async fn send_tracked(
        &self,
        method: &str,
        params: &serde_json::Value,
        dispatch: &super::transport::CommandDispatch,
    ) -> Result<serde_json::Value> {
        self.target.headers.wait().await?;
        self.transport
            .send_to_session_with_dispatch(&self.session_id, method, params, dispatch)
            .await
    }
    pub(crate) async fn navigation_guard(&self) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        self.target.headers.lock().await
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn collecting(&self) -> &std::sync::atomic::AtomicBool {
        &self.target.collecting
    }

    pub(crate) fn action_state(&self) -> Arc<crate::action::ActionState> {
        self.target.actions.clone()
    }
    /// Get the session ID
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// Get the target ID
    pub fn target_id(&self) -> &TargetId {
        &self.target_id
    }

    /// Get a reference to the underlying transport (for event polling)
    pub fn transport(&self) -> &Arc<Transport> {
        &self.transport
    }

    /// Return the per-target held-input coordinator state.
    pub(crate) fn held_input(&self) -> &Arc<tokio::sync::Mutex<HeldInputState>> {
        &self.target.held_input
    }

    /// Waits for network idle, or after an action until only a load that was
    /// stuck before it is left. `timers` reads the page's timer count, which
    /// must still be what [`Self::action_sent`] was given.
    pub(crate) async fn wait_for_network_idle<F: Future<Output = Option<i64>>>(
        &self,
        idle: std::time::Duration,
        timeout: std::time::Duration,
        timers: impl Fn() -> F,
    ) -> Result<()> {
        let waited = tokio::time::timeout(timeout, async {
            self.target.headers.wait().await?;
            let monitor = self.target.monitor.lock().await.clone().ok_or_else(|| {
                crate::Error::cdp_msg("Network idle monitoring is not initialized")
            })?;
            let start = tokio::time::Instant::now();
            let quiet = || monitor.wait_but_for_stuck_load(idle, start, timeout);
            let but_for_stuck_load = async {
                loop {
                    let before = quiet().await;
                    if timers().await != Some(before) {
                        return std::future::pending().await;
                    }
                    // The ordinary wait reports the error.
                    if monitor.caught_up().await.is_err() {
                        return std::future::pending().await;
                    }
                    // Unless something began while the page answered.
                    if quiet().now_or_never().is_some() {
                        return;
                    }
                }
            };
            let idle = std::pin::pin!(monitor.wait(idle, timeout));
            let but_for_stuck_load = std::pin::pin!(but_for_stuck_load);
            let waited = match select(idle, but_for_stuck_load).await {
                Either::Left((idle, _)) => idle,
                Either::Right(_) => Ok(()),
            };
            waited
        })
        .await
        .unwrap_or_else(|_| Err(crate::Error::timeout(super::network_idle::NOT_IDLE)));
        if let Some(monitor) = self.monitor().await {
            monitor.wait_ended();
        }
        waited
    }

    /// Notes that an action begins. True if a wait after it may ignore a
    /// load that is stuck now, for which [`Self::action_sent`] is needed.
    pub(crate) async fn action_started(&self) -> bool {
        self.monitor()
            .await
            .is_some_and(|monitor| monitor.action_started())
    }

    /// Notes that the action went through and how many timers the page had
    /// set before it.
    pub(crate) async fn action_sent(&self, timers: i64) {
        if let Some(monitor) = self.monitor().await {
            monitor.action_sent(timers);
        }
    }

    /// See [`NetworkMonitor::cut_off`](super::network_idle::NetworkMonitor::cut_off).
    pub(crate) async fn document_cut_off(&self) -> Option<String> {
        self.monitor().await?.cut_off()
    }

    /// See [`NetworkMonitor::left_open`](super::network_idle::NetworkMonitor::left_open).
    pub(crate) async fn document_left_open(&self) -> bool {
        self.monitor()
            .await
            .is_some_and(|monitor| monitor.left_open())
    }

    async fn monitor(&self) -> Option<Arc<super::network_idle::NetworkMonitor>> {
        self.target.monitor.lock().await.clone()
    }

    /// See [`NetworkMonitor::asked_nothing_since`](super::network_idle::NetworkMonitor::asked_nothing_since).
    pub(crate) async fn asked_nothing_since(&self, since: tokio::time::Instant) -> bool {
        self.monitor()
            .await
            .is_some_and(|monitor| monitor.asked_nothing_since(since))
    }

    /// Whether the top document has been network-idle for `idle` since
    /// `since`; a non-blocking check for the expectation poll loop.
    pub(crate) async fn network_quiet(
        &self,
        idle: std::time::Duration,
        since: tokio::time::Instant,
    ) -> Result<bool> {
        self.target.headers.wait().await?;
        let monitor =
            self.target.monitor.lock().await.clone().ok_or_else(|| {
                crate::Error::cdp_msg("Network idle monitoring is not initialized")
            })?;
        monitor.is_quiet(idle, since).await
    }

    pub(crate) async fn attach_frame_target(&self, target_id: &str) -> Result<Session> {
        attach_session(&self.transport, &self.targets, target_id).await
    }

    /// The iframes of this tab that hang.
    pub(crate) fn silent_frames(&self) -> &Mutex<crate::page::SilentFrames> {
        &self.target.silent_frames
    }

    /// The session `session_id` that this connection holds on `target_id`.
    pub(crate) fn on_target(&self, target_id: &str, session_id: &str) -> Self {
        Self {
            transport: Arc::clone(&self.transport),
            session_id: session_id.into(),
            target_id: target_id.into(),
            target: state_for_target(&self.targets, target_id, &self.transport),
            targets: Arc::clone(&self.targets),
        }
    }

    pub(crate) async fn detach(&self) -> Result<()> {
        let transport = Arc::clone(&self.transport);
        let slot = Arc::clone(&self.target.recording);
        let session_id = self.session_id.as_str().to_owned();
        owned_teardown(async move {
            let cleanup = crate::recording::cancel_owned_slot(&slot, &transport, Some(&session_id))
                .await
                .map_err(|error| {
                    crate::Error::cdp_msg(format!("Recording cleanup before detach: {error}"))
                });
            let detached = transport.detach_session(&session_id).await;
            combine_teardown("Session detach", detached, cleanup)
        })
        .await
    }

    /// Send a command to this session
    pub async fn send<C, R>(&self, method: &str, params: &C) -> Result<R>
    where
        C: serde::Serialize,
        R: serde::de::DeserializeOwned,
    {
        self.target.headers.wait().await?;
        self.transport
            .send_to_session_str(self.session_id.as_str(), method, params)
            .await
    }

    /// Send a command and discard its result.
    async fn send_void<C: serde::Serialize>(&self, method: &str, params: &C) -> Result<()> {
        self.send::<_, serde_json::Value>(method, params).await?;
        Ok(())
    }
}

/// The primary result, unless cleanup failed; both errors when both failed.
fn combine_teardown<T>(context: &str, primary: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (primary, cleanup) {
        (primary, Ok(())) => primary,
        (Ok(_), Err(cleanup)) => Err(cleanup),
        (Err(primary), Err(cleanup)) => Err(crate::Error::cdp_msg(format!(
            "{context}: {primary}; recording cleanup: {cleanup}"
        ))),
    }
}

async fn owned_teardown<T: Send + 'static>(
    operation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(operation).await.map_err(|_| {
        crate::Error::coded(
            crate::ErrorCode::CleanupUncertain,
            "Owned browser teardown ended without a result; native cleanup is uncertain",
        )
    })?
}

#[cfg(test)]
mod tests;
