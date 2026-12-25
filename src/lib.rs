//! # Eoka
//!
//! Stealth browser automation for Rust — a Puppeteer/Playwright alternative that bypasses bot detection.
//!
//! Eoka is a minimal, fast headless Chrome library built from scratch. Unlike Selenium or
//! chromiumoxide, it uses a custom CDP implementation with stealth filtering to avoid detection
//! by Cloudflare, `DataDome`, `PerimeterX`, and other anti-bot systems.
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! use eoka::{Browser, Expectation};
//!
//! #[tokio::main]
//! async fn main() -> eoka::Result<()> {
//!     // Launch browser (applies evasions)
//!     let browser = Browser::launch().await?;
//!
//!     // Create page and navigate
//!     let page = browser.new_page("data:text/html,<input id=name><button onclick=\"document.body.dataset.done=1\">Save</button>").await?;
//!
//!     // Every action is one builder: .expect(..), .human(), .timeout(..), then .await.
//!     page.locator("#name").fill("hello world").await?;
//!     let receipt = page
//!         .locator("button")
//!         .click()
//!         .expect(Expectation::visible("body[data-done]"))
//!         .await?;
//!     assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
//!
//!     browser.close().await?;
//!     Ok(())
//! }
//! ```
//!
//! ## Find your way
//!
//! | Task | Start with | Guide |
//! |------|------------|-------|
//! | Launch, connect, configure | [`Browser::launch`], [`Browser::launch_with`], [`Browser::connect`], [`BrowserConfig`], [`BrowserPool`], [`BrowserContext`] | `docs/browser.md`, `docs/configuration.md` |
//! | Open and read pages | [`Browser::new_page`], [`Page`], [`Page::eval`] ([`Eval`]), [`Frame`] | `docs/pages.md` |
//! | Locate and act | [`Page::locator`] ([`Locator`], [`LocatorSpec`]) and its action methods ([`ActionCall`]), [`Expectation`], [`ActionReceipt`], [`Page::act`] ([`Action`]) | `docs/actions.md` |
//! | Network, cookies, downloads | [`Page::capture_requests`] ([`RequestCapture`]), [`BrowserSession`], [`SessionCookie`], [`Browser::watch_downloads`] ([`DownloadWatch`]) | `docs/network.md` |
//! | Capture and recording | [`FrameResponseCapture`], `NativeRecording` (feature `recording`) | `docs/pages.md` |
//! | Errors | [`Error`], [`ErrorCode`], [`Detail`], [`Error::receipt`] | `docs/actions.md` |
//! | Raw CDP | [`cdp::Command`], [`cdp::Session::execute`], [`Browser::execute`] | `docs/browser.md` |
//! | Stealth details | [`Fingerprint`], [`HumanSpeed`], [`stealth`] | `docs/configuration.md` |
//!
//! ## Configuration
//!
//! ```rust,no_run
//! use eoka::Browser;
//!
//! # #[tokio::main]
//! # async fn main() -> eoka::Result<()> {
//! // The default launch path is stealthy and headless.
//! let browser = Browser::launch().await?;
//! browser.close().await?;
//!
//! // For one-off tweaks, mutate the default stealth config inline.
//! let browser = Browser::launch_with(|config| {
//!     config.proxy = Some(eoka::Proxy::new("http://127.0.0.1:8080"));
//! }).await?;
//! browser.close().await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Cargo features
//!
//! | Feature | Default | Enables |
//! |---------|---------|---------|
//! | `patcher` | on | `LaunchOptions::patch_binary` and `stealth::ChromePatcher`; pulls in `aho-corasick` and `memmap2`. Without it, a launch with `patch_binary = true` fails with a `launch` error. |
//! | `cdp-proxy` | on | `Browser::serve_cdp` and `cdp::{CdpProxy, CdpProxyOptions, ProxyMode, RuntimeMode}` |
//! | `recording` | on | `Page::start_recording`, `NativeRecording`, `NativeRecordingOptions`, `RecordingChunk` |
//! | `schema` | off | `schemars::JsonSchema` for the action types |
//! | `test-util` | off | `eoka::testing` error and receipt fixtures (unsupported) |
//!
//! `default-features = false` drops the three subsystems; their API disappears
//! rather than failing at run time.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
// Every public type must be nameable from the crate's public paths.
#![deny(unnameable_types)]
// `pub` means public: items only the crate uses are `pub(crate)`.
#![deny(unreachable_pub)]

mod action;
mod browser;
pub mod cdp;
mod config;
mod download;
mod element;
mod error;
mod fetch;
mod ids;
mod keyboard;
mod network;
mod page;
mod proxy_pool;
#[cfg(feature = "recording")]
mod recording;
// Without the feature, the per-target recording slot and its cleanup hooks
// compile to no-ops, so the connection code needs no cfg of its own.
#[cfg(not(feature = "recording"))]
#[path = "recording/disabled.rs"]
mod recording;
mod session;
pub mod stealth;
#[cfg(feature = "test-util")]
#[doc(hidden)]
pub mod testing;
mod util;

// Static assertions: core types are Send + Sync for use across async tasks.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<browser::Browser>();
    assert_send_sync::<browser::BrowserContext>();
    assert_send_sync::<browser::BrowserPool>();
    assert_send_sync::<proxy_pool::ProxyPool>();
    assert_send_sync::<page::Page>();
    assert_send_sync::<ActionCall>();
};

// The public surface, grouped by task. Beyond it: `eoka::cdp` (raw CDP and the
// typed `Command` escape hatch) and `eoka::stealth`.

// Launch, connect and configure.
pub use browser::{
    Browser, BrowserContext, BrowserPool, Connect, Geolocation, Launch, NewContext, TabInfo,
};
pub use config::{
    BrowserConfig, Endpoint, LaunchOptions, Mode, Profile, Proxy, Stealth, Timezone, Viewport,
};
pub use proxy_pool::{ProxyPool, Rotation};
pub use stealth::{Fingerprint, HumanSpeed};

// Chrome identifiers: one type per kind, so they cannot be mixed up.
pub use ids::{
    BackendNodeId, BrowserContextId, DownloadId, FrameId, NodeId, RequestId, SessionId, TargetId,
};

// Pages, frames and JavaScript.
pub use element::{BoundingBox, Element};
pub use page::{
    with_retry, DialogKind, DialogResponse, Eval, Frame, FrameInfo, FrameSession, JavaScriptDialog,
    Keyboard, Mouse, MouseButton, Page, PointCheck, WaitUntil,
};

// Locate and act.
pub use action::{
    Action, ActionCall, ActionDefaults, ActionKind, ActionOptions, ActionOutcome, ActionReceipt,
    ClickCount, ClickEffect, ControlState, Destination, DispatchObserver, DispatchPhase,
    DispatchState, Evidence, Expectation, InputMode, Locator, LocatorQuery, LocatorSpec,
    ObserverFuture, OptionMatch, Pace, TargetWait, TextMatch, MAX_ACTION_TIMEOUT_MS,
};

// Network, cookies, fetch and downloads.
pub use download::{
    DownloadBeginning, DownloadEvent, DownloadProgress, DownloadWatch, NativeDownloadState,
};
pub use fetch::{
    FetchCredentials, FetchRedirect, FetchRequest, FetchResponse, MAX_TEXT_FETCH_BYTES,
};
pub use network::{
    CapturedRequest, RequestCapture, RequestCaptureOptions, RequestCaptureStats, ResponseBody,
};
pub use session::{BrowserSession, BrowserState, CookiePartitionKey, SessionCookie};

// Capture and recording.
pub use page::{
    CaptureBodyError, CapturedFrameResponse, FrameResponseCapture, FrameResponseCaptureOptions,
    FrameResponseCaptureReport,
};
pub use page::{Screenshot, ScreenshotClip, ScreenshotExtent, ScreenshotFormat};
#[cfg(feature = "recording")]
pub use recording::{NativeRecording, NativeRecordingOptions, RecordingChunk};

// Errors.
pub use error::{Detail, Error, ErrorCode, Result};

/// The README's examples compile as doctests, so the front page keeps up with
/// the API.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// The `docs/` guides' snippets compile as doctests too (see `src/guides.rs`).
#[cfg(doctest)]
#[doc = include_str!("../tests/guide_snippets.md")]
struct GuideSnippets;

#[cfg(test)]
mod guides;

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod readme_tests {
    #[test]
    fn the_readme_install_line_names_this_minor_version() {
        let version = env!("CARGO_PKG_VERSION");
        let minor = version.rsplit_once('.').map_or(version, |(minor, _)| minor);
        assert!(
            include_str!("../README.md").contains(&format!("eoka = \"{minor}\"")),
            "README.md should install eoka = \"{minor}\""
        );
    }
}
