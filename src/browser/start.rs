//! [`Launch`] and [`Connect`]: the builders `Browser::launch`,
//! `Browser::launch_with` and `Browser::connect` return, run when awaited.

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use super::Browser;
use std::path::PathBuf;
use std::time::Duration;

use crate::{BrowserConfig, Endpoint, Mode, Proxy, Result, Viewport};

type BrowserFuture = Pin<Box<dyn Future<Output = Result<Browser>> + Send>>;

/// A browser launch, run when awaited. Built by [`Browser::launch`] and
/// [`Browser::launch_with`].
#[must_use = "a launch does nothing until awaited"]
#[derive(Debug, Clone)]
pub struct Launch {
    pub(super) config: BrowserConfig,
}

impl Launch {
    /// Launch with `config` instead of the one built so far.
    pub fn config(mut self, config: BrowserConfig) -> Self {
        self.config = config;
        self
    }
}

impl IntoFuture for Launch {
    type Output = Result<Browser>;
    type IntoFuture = BrowserFuture;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(Browser::launch_configured(self.config))
    }
}

/// A connection to a running Chrome, made when awaited. Built by
/// [`Browser::connect`]. It starts as [`BrowserConfig::plain`]; the setters
/// cover every setting that applies to a browser eoka did not launch, so
/// launch options cannot be passed here.
///
/// ```no_run
/// # async fn demo() -> eoka::Result<()> {
/// use std::time::Duration;
///
/// let browser = eoka::Browser::connect(9222)
///     .mode(eoka::Mode::default()) // stealth on the attached pages
///     .proxy(eoka::Proxy::new("http://proxy:8080").with_credentials("user", "pass"))
///     .cdp_timeout(Duration::from_secs(60))
///     .await?;
/// # drop(browser); Ok(()) }
/// ```
#[must_use = "a connection does nothing until awaited"]
#[derive(Debug, Clone)]
pub struct Connect {
    pub(super) endpoint: Endpoint,
    pub(super) config: BrowserConfig,
}

impl Connect {
    /// Stealth or plain (the default, which leaves a user's own Chrome as it
    /// is). Launch-only stealth settings (`patch_binary`, `geo_align`) fail
    /// the connection with `invalid_argument`.
    pub fn mode(mut self, mode: Mode) -> Self {
        self.config.mode = mode;
        self
    }

    /// The viewport new pages get. Stealth mode only: a plain connection with
    /// a viewport fails with `invalid_argument`.
    pub fn viewport(mut self, viewport: Viewport) -> Self {
        self.config.viewport = viewport;
        self
    }

    /// Answer the browser's explicit `Proxy` challenges with these
    /// credentials. The server itself was chosen when Chrome started.
    pub fn proxy(mut self, proxy: Proxy) -> Self {
        self.config.proxy = Some(proxy);
        self
    }

    /// CDP command and WebSocket connection timeout (default 30s).
    pub fn cdp_timeout(mut self, timeout: Duration) -> Self {
        self.config.cdp_timeout = timeout;
        self
    }

    /// Ignore TLS certificate errors on every page eoka opens or attaches.
    pub fn ignore_cert_errors(mut self) -> Self {
        self.config.ignore_cert_errors = true;
        self
    }

    /// Directory for debug screenshots (defaults to the current directory).
    pub fn debug_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.debug_dir = Some(dir.into());
        self
    }
}

impl IntoFuture for Connect {
    type Output = Result<Browser>;
    type IntoFuture = BrowserFuture;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(Browser::connect_configured(self.endpoint, self.config))
    }
}
