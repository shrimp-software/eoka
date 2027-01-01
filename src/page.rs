//! Page Abstraction
//!
//! High-level API for interacting with a browser page.

mod diagnostics;
mod elements;
mod evaluate;
mod frames;
mod input;
pub(crate) mod memory;
mod navigation;
mod network;
mod response_capture;
mod wait;

pub(crate) use diagnostics::ScreenshotOptions;
pub use diagnostics::{Screenshot, ScreenshotClip, ScreenshotExtent, ScreenshotFormat};
pub use evaluate::{Eval, Frame};
pub use input::{Keyboard, Mouse};
pub use navigation::{DialogKind, DialogResponse, JavaScriptDialog};
pub use wait::{with_retry, WaitUntil};

pub use response_capture::{
    CaptureBodyError, CapturedFrameResponse, FrameResponseCapture, FrameResponseCaptureOptions,
    FrameResponseCaptureReport,
};

use std::sync::Arc;

use crate::cdp::Session;
use crate::error::Result;
use crate::{BrowserConfig, FrameId, TargetId};

pub(crate) use input::{
    coordinated_key_down, coordinated_key_press, coordinated_key_up, coordinated_mouse_down,
    coordinated_mouse_up, coordinated_mouse_wheel, coordinated_type_char, paced_moves, ActionInput,
    Area, DragInput, HeldInputState, HeldMoves, PathEnd, Sink, Tab, Typist, MOUSE_DRAG,
    REDRAWS_SOON,
};

pub(crate) use elements::upload_call;
pub(crate) use frames::{
    once_resized, AttachedFrame, FrameRoute, Outline, PathFrame, SilentFrames, Unmapped,
};
pub(crate) use navigation::{classify_navigation, NavigationStart};
pub(crate) use wait::poll;

/// A mouse button used by held pointer input methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MouseButton {
    /// Primary (usually left) mouse button.
    Left,
    /// Auxiliary (usually middle) mouse button.
    Middle,
    /// Secondary (usually right) mouse button.
    Right,
    /// Browser-back mouse button.
    Back,
    /// Browser-forward mouse button.
    Forward,
}

/// A browser page with stealth capabilities. Cheap to clone (`Arc`-backed
/// shared state) — clones refer to the same tab.
///
/// # Examples
///
/// ```no_run
/// use eoka::Expectation;
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let browser = eoka::Browser::launch().await?;
/// let page = browser
///     .new_page("data:text/html,<input id=q><p id=out></p><button onclick=\"out.textContent=q.value\">Go</button>")
///     .await?;
/// page.locator("#q").fill("rust").await?;
/// page.locator("button").click().expect(Expectation::text("#out", "rust")).await?;
/// let shown: String = page.eval("document.getElementById('out').textContent").await?;
/// assert_eq!(shown, "rust");
/// browser.close().await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Dropping a `Page` (or every clone of it) does not close the tab: it stays
/// open until [`Browser::close_tab`](crate::Browser::close_tab) or the browser
/// closes. Per-page state (held input, temporary headers, the action gate) is
/// shared by clones and released with the tab.
#[derive(Clone)]
pub struct Page {
    pub(crate) session: Session,
    pub(crate) action_defaults: crate::ActionDefaults,
    pub(crate) config: Arc<BrowserConfig>,
}

impl Page {
    /// Create a new Page wrapping a CDP session
    pub(crate) fn new(session: Session, config: Arc<BrowserConfig>) -> Self {
        Self {
            action_defaults: crate::ActionDefaults::default(),
            session,
            config,
        }
    }

    /// Return a page handle whose shorthand actions use these defaults, such as
    /// a longer deadline. Other handles retain their own. Elements found through
    /// the returned handle inherit them.
    pub fn with_action_defaults(&self, defaults: crate::ActionDefaults) -> Self {
        let mut page = self.clone();
        page.action_defaults = defaults;
        page
    }

    /// This handle's [`crate::ActionDefaults`] as [`crate::ActionOptions`], the
    /// options its shorthand actions run with. Set `expect` per call with [`ActionCall::expect`](crate::ActionCall::expect).
    pub fn action_options(&self) -> crate::ActionOptions {
        self.action_defaults.options()
    }

    /// Override this page's viewport in CSS pixels and its device scale
    /// factor, or with `None` clear the override.
    ///
    /// Dimensions must be positive and no greater than `i32::MAX`; the scale must
    /// be positive and finite. Invalid values fail before sending a CDP command.
    /// A 640 × 360 viewport at scale 2 produces a 1280 × 720 PNG screenshot.
    /// The override survives navigation and is shared by Eoka handles to this
    /// tab connected through the same browser endpoint in this process.
    /// Independent CDP clients and other processes are outside this coordinator;
    /// explicitly set the desired viewport after attachment before capturing
    /// a tab whose metrics were emulated by another client.
    /// Fractional native display scales can quantize layout dimensions to
    /// physical pixels; Chrome may also report DPR with renderer float precision.
    /// Captures retain Chrome's native rasterization at fractional boundaries,
    /// including quantization or partial coverage in the outermost pixels.
    ///
    /// `None` restores Chrome's native window content dimensions and device
    /// scale rather than the launch-configured override, without resizing the
    /// browser window. It waits for native surface/layout completion without
    /// activating the tab; a native capture can refresh Chrome's
    /// JavaScript-reported outer dimensions for a hidden tab independently of
    /// its unchanged browser-window bounds.
    /// A timeout or lost connection does not roll back a dispatched command.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// use eoka::Viewport;
    /// page.set_viewport(Some(Viewport::new(640, 360).scaled(2.0))).await?;
    /// page.set_viewport(None).await?;
    /// # Ok(()) }
    /// ```
    pub async fn set_viewport(&self, viewport: Option<crate::Viewport>) -> Result<()> {
        match viewport {
            Some(viewport) => {
                self.session
                    .set_viewport(
                        viewport.width,
                        viewport.height,
                        viewport.device_scale_factor,
                    )
                    .await
            }
            None => self.session.reset_viewport().await,
        }
    }

    /// This page's document count; see `Transport::document_epoch`.
    pub(crate) fn document(&self) -> u64 {
        self.session
            .transport()
            .document_epoch(self.session.session_id().as_str())
    }

    /// Get the underlying CDP session
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Get the target ID for this page (tab identifier)
    pub fn target_id(&self) -> &TargetId {
        self.session.target_id()
    }
}

/// Information about a frame/iframe
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FrameInfo {
    /// Frame ID
    pub id: FrameId,
    /// The parent frame's id; `None` for the page's main frame. Walk it
    /// through [`Page::frames`] for a frame's ancestors.
    pub parent_id: Option<FrameId>,
    /// Frame URL
    pub url: String,
    /// Frame name (if any)
    pub name: Option<String>,
}

/// How [`Page::frame_point_to_viewport`] checks a mapped point.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointCheck {
    /// Geometry only: owners must be visible and axis-aligned, and the point
    /// inside every ancestor viewport.
    #[default]
    Geometry,
    /// Geometry, and each parent document must hit the owning iframe at the
    /// mapped point (no overlay covers it): use before dispatching input.
    Input,
}

/// One frame of a page and the CDP session that owns its document; see
/// [`Page::frames`].
#[derive(Clone)]
pub struct FrameSession {
    /// The frame.
    pub info: FrameInfo,
    session: Session,
    attachment: Option<std::sync::Arc<frames::AttachedFrame>>,
}

impl FrameSession {
    /// The session that owns this frame's document.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Whether this frame lives in its own out-of-process iframe target
    /// (or a frame nested inside one).
    pub fn is_out_of_process(&self) -> bool {
        self.attachment.is_some()
    }

    /// What keeps [`Self::session`] attached when it is not the page's.
    pub(crate) fn into_attachment(self) -> Option<std::sync::Arc<frames::AttachedFrame>> {
        self.attachment
    }
}

impl std::fmt::Debug for FrameSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameSession")
            .field("info", &self.info)
            .field("target_id", &self.session.target_id())
            .finish()
    }
}
