//! Page commands on a CDP session.

use futures_util::future::{join3, join_all};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use super::{capture::capture, Session};
use crate::cdp::transport::{OpenQuestion, ProbeTiming};
use crate::cdp::types::*;
use crate::cdp::{Transport, WindowTurn};
use crate::util::LockExt;
use crate::{Error, Result};

type ViewportRegistry = HashMap<String, HashMap<String, Weak<tokio::sync::Mutex<ViewportState>>>>;

// Chromium keeps metrics per CDP session and restores that session's metrics
// after capture. All Eoka handles for a tab must therefore use one controller.
#[derive(Default)]
pub(super) struct ViewportState {
    controller: Option<ViewportController>,
    metrics: Option<EmulationSetDeviceMetricsOverride>,
}

struct ViewportController {
    transport: Weak<crate::cdp::Transport>,
    session_id: Arc<str>,
}

pub(super) fn viewport_for_target(
    endpoint: Option<&str>,
    target_id: &str,
) -> Arc<tokio::sync::Mutex<ViewportState>> {
    static REGISTRY: LazyLock<Mutex<ViewportRegistry>> = LazyLock::new(Mutex::default);
    let Some(endpoint) = endpoint else {
        return Arc::default();
    };
    let mut registry = REGISTRY.lock_unpoisoned();
    if let Some(state) = registry
        .get(endpoint)
        .and_then(|targets| targets.get(target_id))
        .and_then(Weak::upgrade)
    {
        return state;
    }
    registry.retain(|_, targets| {
        targets.retain(|_, state| state.strong_count() > 0);
        !targets.is_empty()
    });
    let state = Arc::default();
    registry
        .entry(endpoint.to_owned())
        .or_default()
        .insert(target_id.to_owned(), Arc::downgrade(&state));
    state
}

impl ViewportState {
    async fn connection(
        &mut self,
        session: &Session,
    ) -> Result<(Arc<crate::cdp::Transport>, Arc<str>)> {
        if session.transport.is_closed() {
            return Err(Error::transport("Viewport session is disconnected"));
        }
        if let Some(controller) = &self.controller {
            if let Some(transport) = controller.transport.upgrade().filter(|t| !t.is_closed()) {
                return Ok((transport, Arc::clone(&controller.session_id)));
            }
        }
        let session_id: Arc<str> = if self.controller.is_some() {
            let attached = session
                .transport
                .attach_to_target(session.target_id.as_str())
                .await?;
            self.metrics = None;
            attached.into()
        } else {
            session.session_id.as_str().into()
        };
        self.controller = Some(ViewportController {
            transport: Arc::downgrade(&session.transport),
            session_id: Arc::clone(&session_id),
        });
        Ok((Arc::clone(&session.transport), session_id))
    }
}

/// The session that set this tab's viewport, if any.
#[cfg(feature = "cdp-proxy")]
pub(super) async fn viewport_session(
    state: &Arc<tokio::sync::Mutex<ViewportState>>,
) -> Option<Arc<str>> {
    let viewport = state.lock().await;
    let controller = viewport.controller.as_ref()?;
    Some(Arc::clone(&controller.session_id))
}

/// Apply `metrics` (`Emulation.setDeviceMetricsOverride` parameters, as a
/// CDP-proxy client sent them) on the session that set this tab's viewport,
/// if any, and record them for its screenshots.
#[cfg(feature = "cdp-proxy")]
pub(super) async fn mirror_metrics(
    state: &Arc<tokio::sync::Mutex<ViewportState>>,
    metrics: serde_json::Value,
    timeout: std::time::Duration,
) -> Result<()> {
    let mut viewport = tokio::time::timeout(timeout, Arc::clone(state).lock_owned())
        .await
        .map_err(|_| Error::timeout("Viewport is awaiting native command completion"))?;
    let Some((transport, session_id)) = viewport.controller.as_ref().and_then(|controller| {
        let transport = controller.transport.upgrade().filter(|t| !t.is_closed())?;
        Some((transport, Arc::clone(&controller.session_id)))
    }) else {
        return Ok(());
    };
    let task = tokio::spawn(async move {
        complete_command(
            transport,
            &session_id,
            "Emulation.setDeviceMetricsOverride",
            &metrics,
        )
        .await?;
        let dimension = |name: &str| {
            metrics[name]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .filter(|value| *value > 0)
        };
        // Zero width or height means the window's own size.
        viewport.metrics = match (dimension("width"), dimension("height")) {
            (Some(width), Some(height)) => Some(EmulationSetDeviceMetricsOverride {
                width,
                height,
                device_scale_factor: metrics["deviceScaleFactor"].as_f64().unwrap_or(0.0),
                mobile: metrics["mobile"].as_bool().unwrap_or(false),
            }),
            _ => None,
        };
        Ok(())
    });
    tokio::time::timeout(timeout, task)
        .await
        .map_err(|_| Error::timeout("Viewport mirror exceeded its deadline"))?
        .map_err(|error| Error::transport(format!("Viewport mirror task failed: {error}")))?
}

pub(super) async fn complete_command<C: serde::Serialize>(
    transport: Arc<crate::cdp::Transport>,
    session_id: &Arc<str>,
    method: &str,
    params: &C,
) -> Result<serde_json::Value> {
    let dispatch = crate::cdp::transport::CommandDispatch::new();
    let (written, response) = transport
        .send_to_session_for_completion(session_id, method, params, &dispatch)
        .await?;
    // The response receipt owns channels/maps, not the browser transport.
    // Native completion remains observable beyond the caller's deadline without
    // extending an owned or borrowed browser's lifetime.
    drop(transport);
    let completed = response.wait().await;
    written?;
    crate::cdp::transport::parse_reply(&completed?)
}

async fn layout_metrics(
    transport: &Transport,
    session_id: &str,
) -> Result<PageGetLayoutMetricsResult> {
    transport
        .send_to_session_str(session_id, "Page.getLayoutMetrics", &Empty {})
        .await
}

/// A screenshot of one pixel, in view, which makes Chrome draw the page: also
/// one on a background tab, where animation-frame callbacks are suspended.
async fn capture_a_pixel(
    transport: Arc<Transport>,
    session_id: &Arc<str>,
    target_id: &str,
) -> Result<()> {
    let layout = layout_metrics(&transport, session_id).await?;
    let pixel = PageCaptureScreenshot {
        format: None,
        quality: None,
        clip: Some(PageViewport {
            x: layout.css_visual_viewport.page_x,
            y: layout.css_visual_viewport.page_y,
            width: 1.0,
            height: 1.0,
            scale: 1.0,
        }),
        capture_beyond_viewport: false,
    };
    capture(transport, session_id, target_id, &pixel).await?;
    Ok(())
}

impl Session {
    async fn viewport_guard(&self) -> Result<tokio::sync::OwnedMutexGuard<ViewportState>> {
        tokio::time::timeout(
            self.transport.command_timeout(),
            Arc::clone(&self.target.viewport).lock_owned(),
        )
        .await
        .map_err(|_| Error::timeout("Viewport is awaiting native command completion"))
    }

    /// Run `operation` on its own task with this tab's viewport controller,
    /// bounded by the command timeout. The task owns the guard, so a local
    /// timeout leaves native completion, not the caller, to release it.
    async fn with_viewport<T, F, Fut>(
        &self,
        deadline_message: &'static str,
        task_name: &'static str,
        operation: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(tokio::sync::OwnedMutexGuard<ViewportState>, Arc<Transport>, Arc<str>) -> Fut,
        Fut: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        self.target.headers.wait().await?;
        let mut viewport = self.viewport_guard().await?;
        let (transport, session_id) = viewport.connection(self).await?;
        let timeout = transport.command_timeout();
        let task = tokio::spawn(operation(viewport, transport, session_id));
        tokio::time::timeout(timeout, task)
            .await
            .map_err(|_| Error::timeout(deadline_message))?
            .map_err(|error| Error::transport(format!("{task_name} failed: {error}")))?
    }

    pub(crate) async fn page_enable(&self) -> Result<()> {
        self.send_void("Page.enable", &Empty {}).await
    }

    /// Show this tab in its window, as a user switching to it would.
    pub(crate) async fn bring_to_front(&self) -> Result<()> {
        self.send_void("Page.bringToFront", &serde_json::json!({}))
            .await
    }

    /// Wait for this tab's turn at the front of its window. Without
    /// `hidden`, `None` at once unless some tab of this browser had to be
    /// shown before. `None` too when Chrome does not name the window.
    pub(crate) async fn window_turn(&self, hidden: bool) -> Option<WindowTurn> {
        let windows = &self.transport.windows;
        if !hidden && !self.target.window.initialized() && !windows.contended() {
            return None;
        }
        let window = self
            .target
            .window
            .get_or_try_init(|| async {
                let window: serde_json::Value = self
                    .send("Browser.getWindowForTarget", &serde_json::json!({}))
                    .await?;
                window["windowId"]
                    .as_i64()
                    .map(|id| windows.window(id))
                    .ok_or_else(|| Error::cdp_msg("No window id"))
            })
            .await
            .inspect_err(|error| tracing::debug!(%error, "no turns in this tab's window"))
            .ok()?;
        Some(WindowTurn::take(Arc::clone(window)).await)
    }

    /// Bypass CSP enforcement for the current page.
    /// Must be called before navigation to take effect.
    pub(crate) async fn set_bypass_csp(&self, enabled: bool) -> Result<()> {
        self.send_void("Page.setBypassCSP", &PageSetBypassCSP { enabled })
            .await
    }

    /// Switch JS execution off/on for the current page.
    /// Must be called before navigation to take effect.
    pub(crate) async fn set_script_execution_disabled(&self, disabled: bool) -> Result<()> {
        self.send_void(
            "Emulation.setScriptExecutionDisabled",
            &EmulationSetScriptExecutionDisabled { value: disabled },
        )
        .await?;
        let given = {
            let children = self.target.child_frames.lock_unpoisoned();
            children.settings.contains_key(SCRIPTS_OFF)
        };
        if disabled || given {
            let params = serde_json::json!({ "value": disabled });
            self.tell_children(SCRIPTS_OFF, params).await?;
        }
        Ok(())
    }

    pub(crate) async fn set_viewport(
        &self,
        width: u32,
        height: u32,
        device_scale_factor: f64,
    ) -> Result<()> {
        let metrics = EmulationSetDeviceMetricsOverride::new(width, height, device_scale_factor)?;
        self.with_viewport(
            "Viewport command exceeded its deadline",
            "Viewport task",
            move |mut viewport, transport, session_id| async move {
                complete_command(
                    transport,
                    &session_id,
                    "Emulation.setDeviceMetricsOverride",
                    &metrics,
                )
                .await?;
                viewport.metrics = Some(metrics);
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn reset_viewport(&self) -> Result<()> {
        let target_id = self.target_id.clone();
        self.with_viewport(
            "Viewport reset exceeded its deadline",
            "Viewport reset task",
            |mut viewport, transport, session_id| async move {
                let weak_transport = Arc::downgrade(&transport);
                let upgrade = || {
                    weak_transport.upgrade().ok_or_else(|| {
                        Error::transport("Viewport controller disconnected during reset")
                    })
                };
                // Clearing an untouched handler is a no-op, even if another session
                // emulated this tab. Prime this handler before restoring native metrics.
                complete_command(
                    transport,
                    &session_id,
                    "Emulation.setDeviceMetricsOverride",
                    &EmulationSetDeviceMetricsOverride {
                        width: 0,
                        height: 0,
                        device_scale_factor: 0.0,
                        mobile: false,
                    },
                )
                .await?;
                complete_command(
                    upgrade()?,
                    &session_id,
                    "Emulation.clearDeviceMetricsOverride",
                    &Empty {},
                )
                .await?;
                // Native visual properties can lag the emulation-disable reply.
                viewport.metrics = None;
                capture_a_pixel(upgrade()?, &session_id, target_id.as_str()).await?;
                layout_metrics(&*upgrade()?, &session_id).await?;
                Ok(())
            },
        )
        .await
    }

    /// Make Chrome draw the page anew, by a coarse screenshot. It shows the whole
    /// view: one of a single pixel leaves black pictures in a recording that runs
    /// meanwhile.
    pub(crate) async fn redraw(&self) -> Result<()> {
        let target_id = self.target_id.clone();
        self.with_viewport(
            "Redraw exceeded its deadline; native completion is pending",
            "Redraw task",
            |viewport, transport, session_id| async move {
                let view = PageCaptureScreenshot {
                    format: Some(crate::ScreenshotFormat::Jpeg),
                    quality: Some(1),
                    ..Default::default()
                };
                capture(transport, &session_id, target_id.as_str(), &view).await?;
                drop(viewport);
                Ok(())
            },
        )
        .await
    }

    /// Override the User-Agent string.
    pub(crate) async fn set_user_agent(&self, user_agent: &str) -> Result<()> {
        self.replace_user_agent(EmulationSetUserAgentOverride {
            user_agent: user_agent.to_string(),
            accept_language: None,
            platform: None,
            user_agent_metadata: None,
        })
        .await
    }

    /// [`Self::set_user_agent_full`] for the page's iframes and workers too.
    pub(crate) async fn replace_user_agent(
        &self,
        override_opts: EmulationSetUserAgentOverride,
    ) -> Result<()> {
        let params = serde_json::json!(override_opts);
        self.set_user_agent_full(override_opts).await?;
        self.tell_children(USER_AGENT, params).await
    }

    /// Override the User-Agent together with its client-hint metadata.
    pub(crate) async fn set_user_agent_full(
        &self,
        override_opts: EmulationSetUserAgentOverride,
    ) -> Result<()> {
        self.send_void("Emulation.setUserAgentOverride", &override_opts)
            .await
    }

    /// Give this page's out-of-process iframes, dedicated workers and service
    /// workers the page's identity; page-level overrides and init scripts do
    /// not reach them. Auto-attach pauses each child until its setup is sent. Iframe
    /// children get the same treatment for their own children.
    pub(crate) async fn set_up_children(&self, setup: Arc<ChildSetup>) -> Result<()> {
        // Subscribe first: attach events can arrive before the reply.
        let events = self.transport().subscribe_attachments();
        self.send_void("Target.setAutoAttach", &auto_attach(PAGE_CHILDREN))
            .await?;
        self.target.child_frames.lock_unpoisoned().listeners += 1;
        tokio::spawn(child_listener(
            events,
            Arc::downgrade(self.transport()),
            self.session_id().as_str().to_owned(),
            setup,
            Arc::clone(&self.target.child_frames),
        ));
        Ok(())
    }

    /// Give a setting of this page to its out-of-process iframes and workers
    /// too, those there are and those to come. Without child setup, as in plain
    /// mode, this starts to attach to them.
    async fn tell_children(&self, method: &'static str, params: serde_json::Value) -> Result<()> {
        let unheard = {
            let mut children = self.target.child_frames.lock_unpoisoned();
            children.settings.insert(method, Arc::new(params.clone()));
            children.listeners == 0
        };
        let params = &params;
        if unheard {
            let nothing = ChildSetup {
                frame: Vec::new(),
                own_proxy: false,
                proxy_auth: None,
                worker: Vec::new(),
            };
            // On a task of its own: once Chrome attaches, it holds every new
            // iframe and worker until the listener resumes it, also when the
            // caller gives up here.
            let session = self.clone();
            tokio::spawn(async move { session.set_up_children(Arc::new(nothing)).await })
                .await
                .map_err(|error| Error::transport(format!("Child setup failed: {error}")))??;
        }
        let told: Vec<_> = {
            let children = self.target.child_frames.lock_unpoisoned();
            let told = children.sessions.iter().filter(|(_, child)| child.told);
            told.map(|(session, child)| (session.clone(), child.kind, child.silent))
                .collect()
        };
        join_all(told.iter().map(|(session, kind, silent)| async move {
            let patience = if *silent || self.transport.is_silent(session) {
                SILENT_CHILD_PATIENCE
            } else {
                CHILD_PATIENCE
            };
            let told = tell_child(&self.transport, session, *kind, method, params);
            let answered = tokio::time::timeout(patience, told).await.is_ok();
            let mut children = self.target.child_frames.lock_unpoisoned();
            if let Some(child) = children.sessions.get_mut(session) {
                child.silent = !answered;
            }
        }))
        .await;
        Ok(())
    }

    /// The session eoka's child setup already holds on the out-of-process
    /// iframe `frame_id` of this page.
    ///
    /// Chrome ends that session with the frame: when it is removed, moves back
    /// into its parent's process or its page navigates. It keeps it while the
    /// frame navigates, so what was read before may be another document's.
    /// `None` while the setup runs, after a crash, and for every frame of a
    /// page without child setup.
    pub(crate) fn held_frame(&self, frame_id: &str) -> Option<HeldFrame> {
        let frames = self.target.child_frames.lock_unpoisoned();
        let frame = frames.frames.get(frame_id)?;
        let parent = frames
            .frames
            .iter()
            .find(|(_, parent)| parent.session == frame.parent_session);
        Some(HeldFrame {
            session: self.held(frame_id, frame)?,
            parent_frame: frame.parent_frame.clone()?,
            parent: match parent {
                Some((id, parent)) => self.held(id, parent)?,
                None => self.clone(),
            },
        })
    }

    /// Whether the page has a child setup, which attaches to its iframes.
    pub(crate) fn hears_children(&self) -> bool {
        self.target.child_frames.lock_unpoisoned().listeners > 0
    }

    /// Whether the child setup is attached to an iframe that is not `listed`
    /// though the frame around it is.
    pub(crate) fn has_child_frame_outside(&self, listed: impl Fn(&str) -> bool) -> bool {
        let children = self.target.child_frames.lock_unpoisoned();
        let mut frames = children.frames.iter();
        frames.any(|(id, frame)| !listed(id) && frame.parent_frame.as_deref().is_some_and(&listed))
    }

    fn held(&self, target_id: &str, frame: &ChildFrame) -> Option<Session> {
        (frame.ready && !self.transport.is_crashed(&frame.session))
            .then(|| self.on_target(target_id, &frame.session))
    }

    /// Set the browser-native ICU timezone for this session.
    pub(crate) async fn set_timezone_override(&self, timezone_id: &str) -> Result<()> {
        self.send_void(
            "Emulation.setTimezoneOverride",
            &EmulationSetTimezoneOverride {
                timezone_id: timezone_id.to_string(),
            },
        )
        .await
    }

    /// [`Self::set_timezone_override`] for the page's iframes too.
    #[cfg(feature = "cdp-proxy")]
    pub(super) async fn replace_timezone(&self, timezone_id: &str) -> Result<()> {
        self.set_timezone_override(timezone_id).await?;
        let params = serde_json::json!({ "timezoneId": timezone_id });
        self.tell_children(TIMEZONE, params).await
    }

    /// Set the browser-native ICU locale (`Intl` defaults) for this session.
    pub(crate) async fn set_locale_override(&self, locale: &str) -> Result<()> {
        self.send_void(
            "Emulation.setLocaleOverride",
            &serde_json::json!({ "locale": locale }),
        )
        .await
    }

    /// Report `params`' coordinates to `navigator.geolocation`.
    pub(crate) async fn set_geolocation_override(&self, params: &serde_json::Value) -> Result<()> {
        self.send_void("Emulation.setGeolocationOverride", params)
            .await
    }

    /// Ignore TLS certificate errors for this session.
    pub(crate) async fn set_ignore_cert_errors(&self, ignore: bool) -> Result<()> {
        self.send_void(
            "Security.setIgnoreCertificateErrors",
            &SecuritySetIgnoreCertificateErrors { ignore },
        )
        .await
    }

    /// Accept or dismiss a JavaScript dialog (alert / confirm / prompt).
    /// `prompt_text` is only used for `prompt()` dialogs.
    pub(crate) async fn handle_dialog(
        &self,
        accept: bool,
        prompt_text: Option<&str>,
    ) -> Result<()> {
        self.send_void(
            "Page.handleJavaScriptDialog",
            &PageHandleJavaScriptDialog {
                accept,
                prompt_text: prompt_text.map(String::from),
            },
        )
        .await
    }

    /// Add a script to evaluate on every new document
    pub(crate) async fn add_script_to_evaluate_on_new_document(
        &self,
        source: &str,
    ) -> Result<String> {
        let result: PageAddScriptToEvaluateOnNewDocumentResult = self
            .send(
                "Page.addScriptToEvaluateOnNewDocument",
                &PageAddScriptToEvaluateOnNewDocument {
                    source: source.to_string(),
                },
            )
            .await?;
        Ok(result.identifier)
    }

    /// Capture a screenshot without adding a second scale to the viewport DPR.
    pub(crate) async fn capture_screenshot(
        &self,
        options: &crate::page::ScreenshotOptions,
    ) -> Result<Vec<u8>> {
        options.validate()?;
        let options = *options;
        let target_id = self.target_id.clone();
        self.with_viewport(
            "Screenshot exceeded its deadline; native completion is pending",
            "Screenshot task",
            move |viewport, transport, session_id| async move {
                use crate::ScreenshotExtent;
                use base64::Engine;
                let clip = if let ScreenshotExtent::Clip(clip) = options.extent {
                    Some(PageViewport {
                        x: clip.x,
                        y: clip.y,
                        width: clip.width,
                        height: clip.height,
                        scale: 1.0,
                    })
                } else if options.extent == ScreenshotExtent::FullPage {
                    let layout = layout_metrics(&transport, &session_id).await?;
                    Some(PageViewport {
                        x: layout.css_content_size.x,
                        y: layout.css_content_size.y,
                        width: layout.css_content_size.width,
                        height: layout.css_content_size.height,
                        scale: 1.0,
                    })
                } else if let Some(metrics) = &viewport.metrics {
                    let layout = layout_metrics(&transport, &session_id).await?;
                    Some(PageViewport {
                        x: layout.css_visual_viewport.page_x,
                        y: layout.css_visual_viewport.page_y,
                        width: f64::from(metrics.width),
                        height: f64::from(metrics.height),
                        scale: 1.0,
                    })
                } else {
                    None
                };
                let value = capture(
                    transport,
                    &session_id,
                    target_id.as_str(),
                    &PageCaptureScreenshot {
                        format: Some(options.format),
                        quality: options.quality,
                        clip,
                        capture_beyond_viewport: options.extent != ScreenshotExtent::Viewport,
                    },
                )
                .await?;
                // Chrome's actual reply or session/transport teardown, not a local
                // timeout, releases the coordinator after native capture restoration.
                drop(viewport);
                let result: PageCaptureScreenshotResult = serde_json::from_value(value)?;
                base64::engine::general_purpose::STANDARD
                    .decode(&result.data)
                    .map_err(|error| Error::decode(error.to_string()))
            },
        )
        .await
    }

    pub(crate) async fn get_frame_tree(&self) -> Result<FrameTree> {
        let result: PageGetFrameTreeResult = self.send("Page.getFrameTree", &Empty {}).await?;
        Ok(result.frame_tree)
    }

    /// [`Self::get_frame_tree`] of an iframe that its page can do without; see
    /// [`Transport::ask_frame`]. One that is `used` is waited for like a page.
    pub(crate) async fn ask_frame_tree(
        &self,
        used: bool,
    ) -> Result<std::result::Result<FrameTree, OpenQuestion>> {
        self.target.headers.wait().await?;
        let session = self.session_id().as_str();
        let patience = if used {
            self.transport.probe
        } else {
            ProbeTiming::IFRAME
        };
        let asked = self.transport.ask_frame::<PageGetFrameTreeResult>(
            session,
            "Page.getFrameTree",
            patience,
        );
        Ok(asked.await?.map(|result| result.frame_tree))
    }

    /// Whether this is a session on an iframe that hangs.
    pub(crate) fn is_silent(&self) -> bool {
        self.transport.is_silent(self.session_id().as_str())
    }
}

/// The child setup of one of this browser's contexts by `browserContextId`
/// (`None`: not one of its contexts), for the shared workers and popups its
/// pages start.
pub(crate) type ContextChildSetups = Arc<dyn Fn(&str) -> Option<Arc<ChildSetup>> + Send + Sync>;

/// Popups the browser-level listener gave an identity when they opened: the
/// session holding that setup, by target id, so attaching to one later adds
/// no second evasion script.
pub(crate) type PopupTargets = Arc<Mutex<HashMap<String, String>>>;

/// Contexts that clients of eoka's CDP proxy created, by `browserContextId`.
/// Their pages get the browser's identity once the client attaches.
pub(crate) type ClientContexts = Arc<Mutex<HashSet<String>>>;

/// What eoka sends to a page's out-of-process iframes, dedicated workers and
/// service workers.
pub(crate) struct ChildSetup {
    /// Commands for an iframe session, in order.
    pub(crate) frame: Vec<(&'static str, serde_json::Value)>,
    /// Whether the page's context has its own proxy, whose credentials
    /// (`proxy_auth`) its iframe sessions answer challenges with.
    pub(crate) own_proxy: bool,
    /// Credentials of that proxy (`None`: it needs none).
    pub(crate) proxy_auth: Option<(String, String)>,
    /// Commands for a dedicated or service worker session, in order.
    pub(crate) worker: Vec<(&'static str, serde_json::Value)>,
}

/// The child targets a page or iframe session attaches to.
const PAGE_CHILDREN: &[&str] = &["worker", "service_worker", "iframe"];

fn auto_attach(kinds: &[&str]) -> serde_json::Value {
    let filter: Vec<_> = kinds
        .iter()
        .map(|kind| serde_json::json!({ "type": kind }))
        .chain([serde_json::json!({ "exclude": true })])
        .collect();
    serde_json::json!({
        "autoAttach": true,
        "waitForDebuggerOnStart": true,
        "flatten": true,
        "filter": filter,
    })
}

type Parents = Arc<Mutex<HashSet<String>>>;

/// An out-of-process iframe and the session that shows it.
pub(crate) struct HeldFrame {
    pub(crate) session: Session,
    /// The frame its owner element is in.
    pub(crate) parent_frame: String,
    /// The session that owns `parent_frame`'s document.
    pub(crate) parent: Session,
}

/// The out-of-process iframes and the workers a page's child setup is attached
/// to, and what the page was told to pass on to them.
#[derive(Default)]
pub(crate) struct Children {
    /// The iframes, by target id.
    frames: HashMap<String, ChildFrame>,
    /// Every child that takes settings, by session.
    sessions: HashMap<String, Child>,
    settings: PageSettings,
    /// How many listeners attach to this page's children.
    listeners: usize,
}

struct Child {
    parent: String,
    kind: ChildKind,
    /// It has the current settings; one that is not told yet gets them with
    /// its setup.
    told: bool,
    /// It left the last setting unanswered.
    silent: bool,
}

/// Settings of a page that Chrome applies to one session, and so not to the
/// iframes and workers that have their own: by command, with its parameters.
type PageSettings = BTreeMap<&'static str, Arc<serde_json::Value>>;

struct ChildFrame {
    session: String,
    parent_session: String,
    parent_frame: Option<String>,
    /// Its setup is done, so it runs and answers.
    ready: bool,
}

const SCRIPTS_OFF: &str = "Emulation.setScriptExecutionDisabled";
#[cfg(feature = "cdp-proxy")]
const TIMEZONE: &str = "Emulation.setTimezoneOverride";
const USER_AGENT: &str = "Emulation.setUserAgentOverride";

/// How long a page setting waits for an iframe or worker that hangs. The
/// command is on its way then.
const CHILD_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// The same for one that hung at the setting before.
const SILENT_CHILD_PATIENCE: std::time::Duration = std::time::Duration::from_millis(250);

/// Send a page setting to a child, if its kind has that.
async fn tell_child(
    transport: &Transport,
    session: &str,
    kind: ChildKind,
    method: &'static str,
    params: &serde_json::Value,
) {
    let method = match (kind, method) {
        (ChildKind::Worker, USER_AGENT) => "Network.setUserAgentOverride",
        (ChildKind::Iframe, _) => method,
        _ => return,
    };
    if let Err(error) = transport
        .send_to_session_str::<_, serde_json::Value>(session, method, params)
        .await
    {
        tracing::debug!("{} did not take {method}: {error}", kind.name());
    }
}

impl Children {
    fn attached(&mut self, session: &str, parent: &str, kind: ChildKind) {
        if kind == ChildKind::Other {
            return;
        }
        let child = Child {
            parent: parent.to_owned(),
            kind,
            told: false,
            silent: false,
        };
        self.sessions.insert(session.to_owned(), child);
    }

    /// The setup of `session` is done, with the settings in `sent`. Returns
    /// what has changed since, which it does not have yet.
    fn set_up(&mut self, session: &str, sent: &PageSettings) -> Option<PageSettings> {
        for frame in self.frames.values_mut().filter(|f| f.session == session) {
            frame.ready = true;
        }
        let child = self.sessions.get_mut(session)?;
        let changed: PageSettings = self
            .settings
            .iter()
            .filter(|(method, params)| sent.get(*method) != Some(params))
            .map(|(method, params)| (*method, Arc::clone(params)))
            .collect();
        child.told = changed.is_empty();
        (!child.told).then_some(changed)
    }

    /// Forget `session` and the sessions attached through it, which end with it.
    fn detached(&mut self, session: &str) {
        let mut gone = vec![session.to_owned()];
        while let Some(session) = gone.pop() {
            self.frames.retain(|_, frame| frame.session != session);
            self.sessions.remove(&session);
            self.sessions.retain(|child, Child { parent, .. }| {
                if *parent == session {
                    gone.push(child.clone());
                }
                *parent != session
            });
        }
    }
}

/// The auto-attached child kinds that get setup; anything else is resumed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildKind {
    Worker,
    Iframe,
    Other,
}

impl ChildKind {
    fn parse(kind: &str) -> Self {
        match kind {
            "worker" | "service_worker" => Self::Worker,
            "iframe" => Self::Iframe,
            _ => Self::Other,
        }
    }

    /// The CDP target type, for logs. Other kinds run no setup commands.
    fn name(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Iframe => "iframe",
            Self::Other => "other",
        }
    }
}

/// Set up each child that attaches to the root session or one of its
/// iframes, until the root detaches.
pub(super) async fn child_listener(
    mut events: tokio::sync::mpsc::UnboundedReceiver<Arc<crate::cdp::CdpEvent>>,
    transport: Weak<Transport>,
    root: String,
    setup: Arc<ChildSetup>,
    frames: Arc<Mutex<Children>>,
) {
    use crate::cdp::CdpEvent;
    let parents: Parents = Arc::new(Mutex::new(HashSet::from([root.clone()])));
    loop {
        match events.recv().await.as_deref() {
            Some(CdpEvent {
                method,
                params,
                session_id: Some(source),
            }) if method == "Target.attachedToTarget"
                && parents.lock_unpoisoned().contains(source.as_str()) =>
            {
                let Some(child) = params["sessionId"].as_str().map(str::to_owned) else {
                    continue;
                };
                let info = &params["targetInfo"];
                let kind = ChildKind::parse(info["type"].as_str().unwrap_or_default());
                let Some(transport) = transport.upgrade() else {
                    break;
                };
                if let (ChildKind::Iframe, Some(target)) = (kind, info["targetId"].as_str()) {
                    frames.lock_unpoisoned().frames.insert(
                        target.to_owned(),
                        ChildFrame {
                            session: child.clone(),
                            parent_session: source.as_str().to_owned(),
                            parent_frame: info["parentFrameId"].as_str().map(str::to_owned),
                            ready: false,
                        },
                    );
                }
                frames
                    .lock_unpoisoned()
                    .attached(&child, source.as_str(), kind);
                let (setup, parents) = (Arc::clone(&setup), Arc::clone(&parents));
                let frames = Arc::clone(&frames);
                tokio::spawn(async move {
                    let mut sent = frames.lock_unpoisoned().settings.clone();
                    set_up_child(
                        Arc::clone(&transport),
                        child.clone(),
                        kind,
                        setup,
                        parents,
                        &sent,
                    )
                    .await;
                    loop {
                        let changed = frames.lock_unpoisoned().set_up(&child, &sent);
                        let Some(changed) = changed else { break };
                        for (method, params) in changed {
                            tell_child(&transport, &child, kind, method, &params).await;
                            sent.insert(method, params);
                        }
                    }
                });
            }
            Some(CdpEvent { method, params, .. }) if method == "Target.detachedFromTarget" => {
                let Some(session) = params["sessionId"].as_str() else {
                    continue;
                };
                if session == root {
                    break;
                }
                parents.lock_unpoisoned().remove(session);
                frames.lock_unpoisoned().detached(session);
            }
            Some(_) => {}
            None => break,
        }
    }
    let mut frames = frames.lock_unpoisoned();
    frames.detached(&root);
    frames.listeners = frames.listeners.saturating_sub(1);
}

/// Ignore TLS certificate errors in the whole browser, for as long as this
/// connection lasts.
pub(crate) async fn ignore_cert_errors_everywhere(transport: &Transport) -> Result<()> {
    transport
        .send::<_, serde_json::Value>(
            "Security.setIgnoreCertificateErrors",
            &SecuritySetIgnoreCertificateErrors { ignore: true },
        )
        .await?;
    Ok(())
}

/// Give every shared worker in the browser the worker identity. Shared
/// workers belong to no page, so only browser-level auto-attach reaches
/// them; it pauses each one until its setup is sent.
///
/// With browser-level auto-attach on, Chrome also holds every new page (a
/// click-opened popup included, whatever `waitForDebuggerOnStart` says)
/// until an attached client resumes it, and a filter that excludes pages
/// leaves nobody to do so: the opener's click never completes. Pages are
/// therefore attached too. A popup (a page with an opener: `window.open`, a
/// `target=_blank` link) gets its context's identity on that session before
/// it resumes, as an out-of-process iframe would: nothing else sets it up, and
/// it would otherwise report the host's languages, timezone and CPU count.
/// Other pages are resumed at once (eoka sets up the pages it opens); the
/// extra session stays idle and ends with the page.
///
/// A target in a context another client created gets its identity from that
/// client, and must not run before. Chrome does not always wait for its owner
/// (`tests/integration/shared_chrome.rs` checks each case):
///
/// - A page that cannot reach its opener starts once every client holding it
///   has resumed it, so it is resumed at once.
/// - A popup that can reach its opener starts as soon as the *first* client
///   resumes it, so it is left to its owner ([`leave_unclaimed`]).
/// - A shared worker waits for every client attached to it, but one resumed
///   early enough starts at once, so it is let go ([`leave_shared_worker`]).
///
/// No session is kept on another client's page. With N clients those would be
/// N * N sessions, which Chrome goes through whenever a page opens or closes.
pub(crate) async fn set_up_shared_workers(
    transport: &Arc<Transport>,
    setup: Arc<ChildSetup>,
    (contexts, client_contexts): (ContextChildSetups, ClientContexts),
    popups: PopupTargets,
) -> Result<()> {
    // Subscribe first: attach events can arrive before the reply.
    let events = transport.subscribe_attachments();
    // Sent together, so a remote Chrome costs one round trip.
    let nothing = serde_json::json!({});
    let auto_attach = auto_attach(&["shared_worker", "page"]);
    let (known, attached) = futures_util::future::join(
        transport.send::<_, serde_json::Value>("Target.getBrowserContexts", &nothing),
        transport.send::<_, serde_json::Value>("Target.setAutoAttach", &auto_attach),
    )
    .await;
    let default_context = known?["defaultBrowserContextId"]
        .as_str()
        .map(str::to_owned);
    attached?;
    let owner = TargetOwner {
        browser: setup,
        default_context,
        contexts,
        client_contexts,
    };
    // Chrome attached to the pages that were open before it replied.
    let open_before = events.len();
    tokio::spawn(shared_worker_listener(
        events,
        open_before,
        Arc::downgrade(transport),
        owner,
        popups,
    ));
    Ok(())
}

/// Which of this browser's identities a new target gets, by its context.
struct TargetOwner {
    browser: Arc<ChildSetup>,
    /// Chrome's default context (`None` when Chrome does not name it: then
    /// every context but this browser's own gets the browser's identity).
    default_context: Option<String>,
    contexts: ContextChildSetups,
    client_contexts: ClientContexts,
}

impl TargetOwner {
    /// The setup for the target `info` describes, or `None` when it is in
    /// a context another client created.
    fn setup_for(&self, info: &serde_json::Value) -> Option<Arc<ChildSetup>> {
        let Some(context) = info["browserContextId"].as_str() else {
            return Some(Arc::clone(&self.browser));
        };
        if let Some(setup) = (self.contexts)(context) {
            return Some(setup);
        }
        match &self.default_context {
            Some(default) if default != context => None,
            _ => Some(Arc::clone(&self.browser)),
        }
    }

    /// The setup for a popup without access to its opener in a context that a
    /// client of the CDP proxy created. It answers no command before it is
    /// resumed, so setting it up on another session than the one that resumes
    /// it is a race its first document can win.
    fn setup_for_client_popup(&self, info: &serde_json::Value) -> Option<Arc<ChildSetup>> {
        let context = info["browserContextId"].as_str()?;
        (info["canAccessOpener"] != true
            && self.client_contexts.lock_unpoisoned().contains(context))
        .then(|| Arc::clone(&self.browser))
    }
}

async fn shared_worker_listener(
    mut events: tokio::sync::mpsc::UnboundedReceiver<Arc<crate::cdp::CdpEvent>>,
    mut open_before: usize,
    transport: Weak<Transport>,
    owner: TargetOwner,
    popups: PopupTargets,
) {
    use crate::cdp::CdpEvent;
    let parents: Parents = Arc::default();
    loop {
        let event = events.recv().await;
        let was_open = open_before > 0;
        open_before = open_before.saturating_sub(1);
        match event.as_deref() {
            Some(CdpEvent {
                method,
                params,
                session_id: None,
            }) if method == "Target.attachedToTarget"
                && params["targetInfo"]["type"] == "shared_worker" =>
            {
                let Some(child) = params["sessionId"].as_str().map(str::to_owned) else {
                    continue;
                };
                let Some(transport) = transport.upgrade() else {
                    break;
                };
                let info = &params["targetInfo"];
                // A worker of a context with its own identity gets that one.
                if let Some(setup) = owner.setup_for(info) {
                    let parents = Arc::clone(&parents);
                    tokio::spawn(async move {
                        let none = PageSettings::new();
                        set_up_child(transport, child, ChildKind::Worker, setup, parents, &none)
                            .await;
                    });
                } else if let (true, Some(target)) = (
                    // Not for the session `leave_shared_worker` itself attaches.
                    params["waitingForDebugger"] == true,
                    info["targetId"].as_str().map(str::to_owned),
                ) {
                    tokio::spawn(leave_shared_worker(transport, child, target));
                }
            }
            Some(CdpEvent {
                method,
                params,
                session_id: None,
            }) if method == "Target.attachedToTarget" && params["targetInfo"]["type"] == "page" => {
                let Some(page) = params["sessionId"].as_str().map(str::to_owned) else {
                    continue;
                };
                let Some(transport) = transport.upgrade() else {
                    break;
                };
                // Every Target.attachToTarget eoka sends reports here too, for
                // a page that is already running: only a paused new page is
                // set up, or its live document runs the evasions again.
                let info = &params["targetInfo"];
                if params["waitingForDebugger"] != true {
                    if was_open && owner.setup_for(info).is_none() {
                        tokio::spawn(leave(transport, page));
                    }
                    continue;
                }
                let popup = info["openerId"]
                    .as_str()
                    .is_some_and(|opener| !opener.is_empty());
                let setup = owner
                    .setup_for(info)
                    .or_else(|| owner.setup_for_client_popup(info));
                match (setup, info["targetId"].as_str()) {
                    (Some(setup), Some(target)) if popup => {
                        popups
                            .lock_unpoisoned()
                            .insert(target.to_owned(), page.clone());
                        tokio::spawn(set_up_popup(transport, page, setup));
                    }
                    (None, _) if popup && info["canAccessOpener"] == true => {
                        tokio::spawn(leave_unclaimed(Arc::downgrade(&transport), page));
                    }
                    (None, _) => {
                        tokio::spawn(resume_and_leave(transport, page));
                    }
                    _ => {
                        tokio::spawn(resume(transport, page));
                    }
                }
            }
            Some(CdpEvent {
                method,
                params,
                session_id: None,
            }) if method == "Target.detachedFromTarget" => {
                // Only the setup session's detach ends the popup's identity;
                // another session's leaves its evasion script in place.
                if let (Some(target), Some(session)) =
                    (params["targetId"].as_str(), params["sessionId"].as_str())
                {
                    let mut popups = popups.lock_unpoisoned();
                    if popups.get(target).is_some_and(|setup| setup == session) {
                        popups.remove(target);
                    }
                }
            }
            Some(_) => {}
            None => break,
        }
    }
}

/// How long another client has to set up its own popup or shared worker. One
/// that is running takes milliseconds.
const CLAIM: std::time::Duration = std::time::Duration::from_secs(2);

/// Resume another client's popup once that client would have, and leave it: the
/// click that opened it waits until someone does, and not every client attaches
/// to its popups.
async fn leave_unclaimed(transport: Weak<Transport>, session: String) {
    tokio::time::sleep(CLAIM).await;
    if let Some(transport) = transport.upgrade() {
        resume_and_leave(transport, session).await;
    }
}

async fn resume_and_leave(transport: Arc<Transport>, session: String) {
    resume(Arc::clone(&transport), session.clone()).await;
    leave(transport, session).await;
}

/// End the session on another client's page. Fails for one that has closed.
async fn leave(transport: Arc<Transport>, session: String) {
    if let Err(error) = transport.detach_session(&session).await {
        tracing::debug!("leaving a page failed: {error}");
    }
}

/// Leave another client's shared worker to it: detached from here, the worker
/// waits for its owner alone. With no owner attached nobody would start it, so
/// that is done, through a new session, once an owner would have. A worker
/// that already runs is unaffected.
async fn leave_shared_worker(transport: Arc<Transport>, session: String, target: String) {
    if let Err(error) = transport.detach_session(&session).await {
        tracing::debug!("leaving a shared worker failed: {error}");
    }
    let waiting = Arc::downgrade(&transport);
    drop(transport);
    tokio::time::sleep(CLAIM).await;
    let Some(transport) = waiting.upgrade() else {
        return;
    };
    // Fails for a worker that has already gone.
    if let Ok(session) = transport.attach_to_target(&target).await {
        resume(Arc::clone(&transport), session.clone()).await;
        let _ = transport.detach_session(&session).await;
    }
}

/// Let a paused target run. A target that waits for every client holding it
/// still waits for its own client's setup.
async fn resume(transport: Arc<Transport>, session: String) {
    let _ = transport
        .send_to_session_str::<_, serde_json::Value>(
            &session,
            "Runtime.runIfWaitingForDebugger",
            &serde_json::json!({}),
        )
        .await;
}

/// Give a paused popup its context's identity the way an iframe gets it, and
/// set up its own iframes and workers, then resume it.
async fn set_up_popup(transport: Arc<Transport>, session: String, setup: Arc<ChildSetup>) {
    // Subscribe before the popup's auto-attach is sent, as set_up_children does.
    let events = transport.subscribe_attachments();
    tokio::spawn(child_listener(
        events,
        Arc::downgrade(&transport),
        session.clone(),
        Arc::clone(&setup),
        // The page eoka attaches to later looks its frames up itself.
        Arc::default(),
    ));
    set_up_child(
        transport,
        session,
        ChildKind::Iframe,
        setup,
        Parents::default(),
        &PageSettings::new(),
    )
    .await;
}

async fn set_up_child(
    transport: Arc<Transport>,
    child: String,
    kind: ChildKind,
    setup: Arc<ChildSetup>,
    parents: Parents,
    settings: &PageSettings,
) {
    let commands: &[(&'static str, serde_json::Value)] = match kind {
        ChildKind::Worker => &setup.worker,
        ChildKind::Iframe => {
            parents.lock_unpoisoned().insert(child.clone());
            if setup.own_proxy {
                transport.set_session_proxy_auth(&child, setup.proxy_auth.clone());
            }
            &setup.frame
        }
        ChildKind::Other => &[],
    };
    let attach_grandchildren = auto_attach(PAGE_CHILDREN);
    let nothing = serde_json::json!({});
    let mut last: Vec<(&str, &serde_json::Value)> = Vec::new();
    if kind == ChildKind::Iframe {
        last.push(("Target.setAutoAttach", &attach_grandchildren));
    }
    // Always resume, or the child never starts.
    last.push(("Runtime.runIfWaitingForDebugger", &nothing));
    let send = |(method, params)| {
        let (transport, child) = (&transport, &child);
        async move {
            if let Err(error) = transport
                .send_to_session_str::<_, serde_json::Value>(child, method, params)
                .await
            {
                tracing::debug!("{} setup {method} failed: {error}", kind.name());
            }
        }
    };
    // Chrome hands this one to the renderer by another way than the rest, so it
    // can come after the resume: the iframe's first scripts ran. Once it is
    // answered it holds. An iframe answers it while it is paused.
    if let (ChildKind::Iframe, Some(off)) = (kind, settings.get(SCRIPTS_OFF)) {
        let told = tell_child(&transport, &child, kind, SCRIPTS_OFF, off);
        if tokio::time::timeout(CHILD_PATIENCE, told).await.is_err() {
            tracing::debug!("an iframe is resumed without an answer to {SCRIPTS_OFF}");
        }
    }
    // Every other command is queued before any reply is awaited, in order. A paused
    // service worker answers nothing until it is resumed, then runs the queued
    // commands before its own script, so awaiting each reply would deadlock.
    join3(
        join_all(
            commands
                .iter()
                .map(|(method, params)| send((*method, params))),
        ),
        // What the page was told goes over its identity.
        join_all(
            settings
                .iter()
                .filter(|(method, _)| **method != SCRIPTS_OFF)
                .map(|(method, params)| tell_child(&transport, &child, kind, method, params)),
        ),
        join_all(last.into_iter().map(send)),
    )
    .await;
}
