//! Browser configuration: [`BrowserConfig`], with [`Mode`] (and its
//! [`Stealth`] settings), [`LaunchOptions`], [`Profile`], [`Viewport`],
//! [`Proxy`] and the [`Endpoint`] a connection reaches.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::util::Redacted;

/// How eoka drives a browser. Only [`Mode::Stealth`] carries identity
/// settings, so a plain session cannot hold a fingerprint it would ignore.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Fingerprint, evasion scripts and viewport on every page, and the
    /// transport refuses detectable CDP commands such as `Runtime.enable`.
    Stealth(Stealth),
    /// A plain attached session: no fingerprint, evasions or viewport
    /// override, full CDP access, and `restore_state` merges cookies and
    /// storage. Used for a Chrome eoka did not spawn.
    Plain,
}

impl Default for Mode {
    fn default() -> Self {
        Self::Stealth(Stealth::default())
    }
}

/// Identity settings of [`Mode::Stealth`].
///
/// Non-exhaustive: start from [`Stealth::default`] and set fields, or change
/// a config's own through [`BrowserConfig::stealth_mut`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stealth {
    /// Report the identity's WebGL vendor/renderer. Defaults to true.
    pub fingerprint_spoofing: bool,
    /// Add per-identity noise to canvas readback/export and audio buffers.
    /// Defaults to false: detectors such as `CreepJS` catch the noise and count
    /// it as a lie, while the unnoised values are those of every browser on
    /// the same hardware.
    pub fingerprint_noise: bool,
    /// Custom user agent (`None`: the installed Chrome's, else a realistic one).
    pub user_agent: Option<String>,
    /// Where the timezone comes from (default [`Timezone::Host`]).
    pub timezone: Timezone,
}

/// Where a stealth identity's timezone comes from.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Timezone {
    /// The host's own zone (`TZ` or `/etc/localtime`) when it names a
    /// region, else a random US zone (a durable profile keeps the one it
    /// drew first). Behind a proxy or on a UTC server, use `Fixed` or
    /// `GeoAligned`.
    #[default]
    Host,
    /// This IANA timezone, such as `America/New_York`.
    Fixed(String),
    /// Resolve timezone and interface language from the browser's apparent
    /// public IP, through a one-shot navigation to Cloudflare's trace
    /// endpoint before any real page is created. Keeps `Date`/`Intl` and the
    /// injected `navigator.languages` consistent with IP geolocation. A
    /// failed lookup keeps the `Host` choice.
    GeoAligned,
}

impl Timezone {
    /// The fixed IANA name, if any.
    pub(crate) fn fixed(&self) -> Option<&str> {
        match self {
            Self::Fixed(name) => Some(name),
            Self::Host | Self::GeoAligned => None,
        }
    }
}

impl Default for Stealth {
    fn default() -> Self {
        Self {
            fingerprint_spoofing: true,
            fingerprint_noise: false,
            user_agent: None,
            timezone: Timezone::Host,
        }
    }
}

/// Where a launched Chrome keeps its profile.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Profile {
    /// A fresh profile inside the launch's runtime directory, deleted when
    /// the browser closes.
    #[default]
    Ephemeral,
    /// A user-data directory kept across launches, with its full fingerprint
    /// identity (`.eoka-fingerprint.json`).
    ///
    /// A running instance may be borrowed only without explicit
    /// executable/runtime paths, since those cannot be applied to another
    /// process. With `sandbox` enabled, it is borrowed only when its argv is
    /// readable and carries no sandbox-disabling flag.
    Durable {
        /// Chrome's `--user-data-dir`; created when missing.
        user_data_dir: PathBuf,
        /// Named profile inside it (Chrome's `--profile-directory`, such as
        /// "Profile 1"); `None` is Chrome's "Default". Chrome's singleton
        /// lock covers the whole `user_data_dir`, so a second profile of a
        /// directory a Chrome already runs on attaches to that instance.
        profile: Option<String>,
    },
}

impl Profile {
    /// A durable profile in `user_data_dir`, using Chrome's default profile.
    pub fn durable(user_data_dir: impl Into<PathBuf>) -> Self {
        Self::Durable {
            user_data_dir: user_data_dir.into(),
            profile: None,
        }
    }

    /// The durable user-data directory, if any.
    pub fn user_data_dir(&self) -> Option<&Path> {
        match self {
            Self::Ephemeral => None,
            Self::Durable { user_data_dir, .. } => Some(user_data_dir),
        }
    }
}

/// How eoka starts a Chrome process. Ignored when connecting. `Debug`
/// prints only the number of extra arguments.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Headless mode. Defaults to true.
    pub headless: bool,
    /// Absolute path to Chrome/Chromium. Invalid explicit paths never fall back.
    pub chrome_path: Option<PathBuf>,
    /// Absolute parent directory for a unique private browser runtime.
    /// The parent is preserved; only eoka's owned child is removed.
    pub runtime_dir: Option<PathBuf>,
    /// Enable Chrome's sandbox. Defaults to true. Unsupported sandbox
    /// environments (some containers/CI) fail without an unsandboxed retry;
    /// set this to false there explicitly.
    pub sandbox: bool,
    /// Ephemeral (default) or durable profile.
    pub profile: Profile,
    /// Extra Chrome command-line arguments appended after eoka's, such as
    /// `--use-fake-ui-for-media-stream` to auto-grant the camera.
    pub extra_args: Vec<String>,
    /// Opt-in: rewrite `ChromeDriver` automation markers in a cached private
    /// copy of Chrome. Defaults to false; stock Chrome has none, so it then
    /// launches the original binary unchanged. Like `chrome_path`, it asks
    /// for a Chrome eoka starts, so a durable profile's running Chrome is not
    /// borrowed. See `stealth::ChromePatcher`.
    pub patch_binary: bool,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            headless: true,
            chrome_path: None,
            runtime_dir: None,
            sandbox: true,
            profile: Profile::Ephemeral,
            extra_args: Vec::new(),
            patch_binary: false,
        }
    }
}

impl std::fmt::Debug for LaunchOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Exhaustive, so that adding a field forces a decision about printing it.
        let Self {
            headless,
            chrome_path,
            runtime_dir,
            sandbox,
            profile,
            extra_args,
            patch_binary,
        } = self;
        f.debug_struct("LaunchOptions")
            .field("headless", headless)
            .field("chrome_path", chrome_path)
            .field("runtime_dir", runtime_dir)
            .field("sandbox", sandbox)
            .field("profile", profile)
            // Arguments can embed credentials, such as --proxy-server=user:pass@host.
            .field("extra_args", &extra_args.len())
            .field("patch_binary", patch_binary)
            .finish()
    }
}

/// Page viewport. In [`Mode::Stealth`] every page is emulated at this size;
/// a launch sizes its window to it in either mode.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Width in CSS pixels.
    pub width: u32,
    /// Height in CSS pixels.
    pub height: u32,
    /// Physical pixels per CSS pixel. Must be finite and positive.
    pub device_scale_factor: f64,
}

impl Viewport {
    /// A `width` x `height` viewport at scale factor 1.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            device_scale_factor: 1.0,
        }
    }

    /// This viewport at `device_scale_factor` physical pixels per CSS pixel.
    #[must_use]
    pub fn scaled(mut self, device_scale_factor: f64) -> Self {
        self.device_scale_factor = device_scale_factor;
        self
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(1920, 1080)
    }
}

/// Configuration for launching or connecting a [`crate::Browser`]. `Debug`
/// omits proxy credentials and extra arguments.
///
/// Non-exhaustive, so a new setting is not a breaking change: start from
/// [`BrowserConfig::default`] (or a preset) and set fields, or configure
/// inside [`crate::Browser::launch_with`].
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let mut config = eoka::BrowserConfig::default();
/// config.launch.headless = false;
/// config.cdp_timeout = Duration::from_secs(60);
/// if let Some(stealth) = config.stealth_mut() {
///     stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
/// }
/// let browser = eoka::Browser::launch().config(config).await?;
/// browser.close().await?;
/// # Ok(()) }
/// ```
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    /// Stealth (default, with its identity settings) or a plain session.
    pub mode: Mode,
    /// How a launch starts Chrome.
    pub launch: LaunchOptions,
    /// Page viewport.
    pub viewport: Viewport,
    /// Proxy server and optional credentials. A launch passes the server to
    /// Chrome; launches and connections answer explicit `Proxy` challenges
    /// with the credentials. `Debug` redacts them.
    pub proxy: Option<Proxy>,
    /// CDP command, automatic-reply write, and WebSocket connection timeout
    /// (default: 30s, increase for slow proxies). Used as given, without rounding.
    pub cdp_timeout: Duration,
    /// Ignore TLS certificate errors on every page from creation, before the
    /// first navigation, such as self-signed certificates on the very first
    /// load. Defaults to false.
    pub ignore_cert_errors: bool,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            launch: LaunchOptions::default(),
            viewport: Viewport::default(),
            proxy: None,
            cdp_timeout: crate::cdp::transport::DEFAULT_CDP_TIMEOUT,
            ignore_cert_errors: false,
        }
    }
}

impl BrowserConfig {
    /// The default stealth config with a visible window.
    pub fn visible() -> Self {
        let mut config = Self::default();
        config.launch.headless = false;
        config
    }

    /// A plain session: no fingerprint, evasions or viewport override and
    /// full CDP access. The default of [`crate::Browser::connect`], which
    /// leaves a user's own Chrome as it is.
    pub fn plain() -> Self {
        Self {
            mode: Mode::Plain,
            ..Self::default()
        }
    }

    /// The stealth settings, or `None` in [`Mode::Plain`].
    pub fn stealth(&self) -> Option<&Stealth> {
        match &self.mode {
            Mode::Stealth(stealth) => Some(stealth),
            Mode::Plain => None,
        }
    }

    /// The stealth settings to change, or `None` in [`Mode::Plain`].
    pub fn stealth_mut(&mut self) -> Option<&mut Stealth> {
        match &mut self.mode {
            Mode::Stealth(stealth) => Some(stealth),
            Mode::Plain => None,
        }
    }

    /// Proxy credentials the transport answers `Proxy` challenges with.
    pub(crate) fn proxy_credentials(&self) -> Option<(String, String)> {
        let proxy = self.proxy.as_ref()?;
        proxy.username.clone().zip(proxy.password.clone())
    }

    /// [`Mode::Plain`]: no fingerprint, evasions or viewport override, and
    /// shared-browser semantics (cookies merge on restore, a fixed debugging port).
    pub(crate) fn is_plain(&self) -> bool {
        self.mode == Mode::Plain
    }

    /// The configured user agent and timezone (none in plain mode).
    pub(crate) fn identity(&self) -> (Option<&str>, Option<&str>) {
        self.stealth().map_or((None, None), |stealth| {
            (stealth.user_agent.as_deref(), stealth.timezone.fixed())
        })
    }
}

/// Where [`crate::Browser::connect`] finds a running Chrome: a port number
/// or a WebSocket URL converts into one.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A `DevTools` port on `127.0.0.1`, discovered through `/json/version`.
    Port(u16),
    /// A browser WebSocket URL, such as `ws://127.0.0.1:9222/devtools/browser/<id>`.
    WebSocket(String),
}

impl From<u16> for Endpoint {
    fn from(port: u16) -> Self {
        Self::Port(port)
    }
}

impl From<&str> for Endpoint {
    fn from(url: &str) -> Self {
        Self::WebSocket(url.to_owned())
    }
}

impl From<&String> for Endpoint {
    fn from(url: &String) -> Self {
        Self::WebSocket(url.clone())
    }
}

impl From<String> for Endpoint {
    fn from(url: String) -> Self {
        Self::WebSocket(url)
    }
}

/// A proxy server, optionally with credentials. `Debug` redacts the
/// credentials, including any embedded in `server`.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    /// Proxy server URL (e.g. "http://host:port"), passed to `--proxy-server`.
    pub server: String,
    /// Username answered to explicit `Proxy` auth challenges.
    pub username: Option<String>,
    /// Password answered to explicit `Proxy` auth challenges.
    pub password: Option<String>,
}

impl Proxy {
    /// A proxy without credentials.
    pub fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            username: None,
            password: None,
        }
    }

    /// Answer `Proxy` auth challenges with these credentials.
    #[must_use]
    pub fn with_credentials(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }
}

impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            server,
            username,
            password,
        } = self;
        let mut output = f.debug_struct("Proxy");
        // A proxy URL can embed credentials.
        if server.contains('@') {
            output.field("server", &Redacted);
        } else {
            output.field("server", server);
        }
        output
            .field("username", &username.as_ref().map(|_| Redacted))
            .field("password", &password.as_ref().map(|_| Redacted))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserConfig, Mode, Profile, Proxy};

    #[test]
    fn debug_output_omits_proxy_credentials() {
        let printed = format!(
            "{:?}",
            BrowserConfig {
                proxy: Some(
                    Proxy::new("http://embedded-user:embedded-pass@proxy.test:8080")
                        .with_credentials("named-user", "named-pass"),
                ),
                launch: super::LaunchOptions {
                    extra_args: vec!["--proxy-server=arg-user:arg-pass@proxy.test".into()],
                    ..Default::default()
                },
                ..Default::default()
            }
        );
        for secret in [
            "embedded-user",
            "embedded-pass",
            "named-user",
            "named-pass",
            "arg-user",
            "arg-pass",
        ] {
            assert!(!printed.contains(secret), "{secret} leaked: {printed}");
        }
        assert!(printed.contains("password: Some(<redacted>)"));

        let plain = BrowserConfig {
            proxy: Some(Proxy::new("http://proxy.test:8080")),
            ..Default::default()
        };
        let printed = format!("{plain:?}");
        assert!(printed.contains("http://proxy.test:8080"), "{printed}");
        assert!(printed.contains("password: None"), "{printed}");
        assert!(format!("{:?}", BrowserConfig::default()).contains("proxy: None"));
    }

    #[test]
    fn debug_output_omits_values_from_actions_and_network_types() {
        use crate::{Action, CapturedRequest, Expectation, FetchRequest, LocatorSpec};
        let headers = std::collections::HashMap::from([("Cookie".into(), "header-secret".into())]);
        let printed = format!(
            "{:?} {:?} {:?} {:?} {:?} {:?}",
            Action::Fill {
                target: LocatorSpec::css("#pw"),
                value: "value-secret".into(),
                input_mode: crate::InputMode::default(),
            },
            Action::Navigate {
                url: "https://x.test/?t=url-secret".into(),
                referrer: None,
                headers: headers.clone(),
            },
            Expectation::Value {
                target: LocatorSpec::css("#pw"),
                value: "value-secret".into(),
            },
            CapturedRequest {
                request_id: "1".into(),
                url: "https://x.test/?t=url-secret".into(),
                method: "POST".into(),
                headers: headers.clone(),
                post_data: Some("body-secret".into()),
                resource_type: None,
                status: None,
                status_text: None,
                response_headers: Some(headers.clone()),
                mime_type: None,
                timestamp: 0.0,
                complete: false,
            },
            FetchRequest {
                headers,
                body: Some("body-secret".into()),
                ..FetchRequest::get("https://x.test/?t=url-secret")
            },
            crate::ResponseBody::Text("body-secret".into()),
        );
        for secret in ["value-secret", "url-secret", "header-secret", "body-secret"] {
            assert!(!printed.contains(secret), "{secret} leaked: {printed}");
        }
        assert!(printed.contains("Cookie"), "header names stay useful");
    }

    #[test]
    fn default_config_is_headless_stealth_with_an_ephemeral_profile() {
        let config = BrowserConfig::default();
        assert!(config.launch.headless);
        assert!(config.stealth().is_some());
        assert_eq!(config.launch.profile, Profile::Ephemeral);
        assert!(!BrowserConfig::visible().launch.headless);
    }

    #[test]
    fn binary_patching_is_opt_in() {
        assert!(!BrowserConfig::default().launch.patch_binary);
        assert!(!BrowserConfig::visible().launch.patch_binary);
    }

    #[test]
    fn plain_mode_carries_no_identity() {
        let mut config = BrowserConfig::plain();
        assert_eq!(config.mode, Mode::Plain);
        assert!(config.stealth_mut().is_none());
        assert_eq!(config.identity(), (None, None));
    }
}
