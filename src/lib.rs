//! # Eoka
//!
//! Stealth browser automation for Rust — a Puppeteer/Playwright alternative that bypasses bot detection.
//!
//! Eoka is a minimal, fast headless Chrome library built from scratch. Unlike Selenium or
//! chromiumoxide, it uses a custom CDP implementation with stealth filtering to avoid detection
//! by Cloudflare, `DataDome`, `PerimeterX`, and other anti-bot systems.
//!
//! ## Features
//!
//! - **Stealth by Default** - Native-shaped JS evasions, isolated-world locators,
//!   CDP command filtering, human-like mouse/typing (binary patching is opt-in)
//! - **Puppeteer-like API** - `click()`, `type()`, `wait_for()`, `screenshot()`, etc.
//! - **Direct CDP Transport** - No separate `WebDriver` server or browser-driver dependency
//! - **Verified actions** - Strict locators, one deadline and receipts that say what was proven
//! - **Fast** - Lazy evasion scripts, one CDP writer task, cached isolated worlds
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
//!     page.fill("#name", "hello world").await?;
//!     let receipt = page
//!         .click("button")
//!         .expect(Expectation::visible("body[data-done]"))
//!         .await?;
//!     assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
//!
//!     // Screenshot
//!     let png = page.screenshot().await?;
//!     std::fs::write("screenshot.png", png)?;
//!
//!     browser.close().await?;
//!     Ok(())
//! }
//! ```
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
pub use action::{
    Action, ActionCall, ActionDefaults, ActionKind, ActionOptions, ActionOutcome, ActionReceipt,
    ClickCount, ClickEffect, ControlState, Destination, DispatchObserver, DispatchState, Evidence,
    Expectation, InputMode, Locator, LocatorQuery, LocatorSpec, ObserverFuture, OptionMatch, Pace,
    MAX_ACTION_TIMEOUT_MS,
};
mod error;
mod fetch;
mod keyboard;
mod network;
mod page;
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
    assert_send_sync::<page::Page>();
    assert_send_sync::<ActionCall>();
};

// Re-exports
pub use browser::{Browser, BrowserContext, BrowserPool, Connect, Launch, TabInfo};
pub use config::{BrowserConfig, Endpoint, LaunchOptions, Mode, Profile, Proxy, Stealth, Viewport};
pub use download::{
    DownloadBeginning, DownloadEvent, DownloadProgress, DownloadWatch, NativeDownloadState,
};
pub use element::{BoundingBox, Element};
pub use error::{Detail, Error, ErrorCode, Result};
pub use fetch::{
    BoundedFetchRequest, BoundedFetchResponse, BrowserFetchOutcome, BrowserFetchRequest,
    BrowserFetchResponse, MAX_TEXT_FETCH_BYTES,
};
pub use network::{
    CapturedRequest, RequestCapture, RequestCaptureOptions, RequestCaptureStats, ResponseBody,
};
pub use page::{
    with_retry, DialogResponse, Eval, Frame, FrameInfo, FrameSession, Keyboard, Mouse, MouseButton,
    Page, PageState, WaitUntil,
};
pub use page::{
    CaptureBodyError, CapturedFrameResponse, FrameResponseCapture, FrameResponseCaptureOptions,
    FrameResponseCaptureReport,
};
pub use page::{Screenshot, ScreenshotClip, ScreenshotExtent, ScreenshotFormat};
pub use recording::{NativeRecording, NativeRecordingOptions, RecordingChunk};
pub use session::{BrowserSession, BrowserState, CookiePartitionKey, SessionCookie};
pub use stealth::{Fingerprint, HumanSpeed};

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
