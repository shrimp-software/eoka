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
    /// Custom user agent: a desktop Chrome one (Windows, macOS or Linux),
    /// whose platform the identity then claims. Others fail the launch with
    /// `invalid_argument`. `None` claims the running Chrome's version on
    /// the host's platform.
    pub user_agent: Option<String>,
    /// Where the timezone comes from (default [`Timezone::Host`]).
    pub timezone: Timezone,
}

/// Where a stealth identity's timezone comes from.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Timezone {
    /// The host's own zone (`TZ` or `/etc/localtime`) when it names a
    /// region, else a US zone chosen from the machine's id, so one machine
    /// (one IP) keeps one zone across launches. Behind a launch proxy with no
    /// [`Proxy::country`], it aligns with the proxy's IP as `GeoAligned`
    /// does.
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
    /// The parent is preserved; only eoka's owned child is removed, on close
    /// or drop, or by the next launch if the owning process was killed.
    pub runtime_dir: Option<PathBuf>,
    /// Enable Chrome's sandbox. Defaults to true, or to false when the
    /// environment sets `EOKA_NO_SANDBOX` to anything but `0` or `false`
    /// (containers that run as root, where Chrome refuses its sandbox).
    /// Unsupported sandbox environments fail without an unsandboxed retry.
    pub sandbox: bool,
    /// Ephemeral (default) or durable profile.
    pub profile: Profile,
    /// Extra Chrome command-line arguments appended after eoka's, such as
    /// `--use-fake-ui-for-media-stream` to auto-grant the camera. A
    /// `--remote-debugging-port` here gives the browser a `DevTools` port
    /// even where eoka would use its pipe (an ephemeral stealth launch on
    /// Linux or macOS); any local user can drive Chrome through that port.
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
            sandbox: !no_sandbox_requested(),
            profile: Profile::Ephemeral,
            extra_args: Vec::new(),
            patch_binary: false,
        }
    }
}

/// `EOKA_NO_SANDBOX`, read the way eoka-tools' CLI and MCP server read it.
fn no_sandbox_requested() -> bool {
    std::env::var_os("EOKA_NO_SANDBOX").is_some_and(|value| value != "0" && value != "false")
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
        self.proxy.as_ref()?.credentials()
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

/// A proxy server, optionally with credentials and the country it exits in.
/// `Debug` redacts the credentials, including any embedded in `server`.
///
/// Set it on [`BrowserConfig::proxy`] for a whole browser, or give each
/// [`BrowserContext`](crate::BrowserContext) its own through
/// [`NewContext::proxy`](crate::NewContext::proxy); a
/// [`ProxyPool`](crate::ProxyPool) hands them out in rotation.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    /// Proxy server URL (e.g. "http://host:port"), passed to `--proxy-server`.
    pub server: String,
    /// Username answered to explicit `Proxy` auth challenges.
    pub username: Option<String>,
    /// Password answered to explicit `Proxy` auth challenges.
    pub password: Option<String>,
    /// Two-letter country the proxy exits in, uppercase (`"DE"`). A launched
    /// stealth browser (without an explicit `timezone`) or a context on this
    /// proxy takes its timezone, languages and geolocation from it without
    /// looking up its IP; an unknown country fails with `invalid_argument`.
    pub country: Option<String>,
}

impl Proxy {
    /// A proxy without credentials.
    pub fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            username: None,
            password: None,
            country: None,
        }
    }

    /// Parse one line of a proxy list: a URL such as
    /// `http://user:pass@host:8080` or `socks5://host:1080` (credentials
    /// percent-decoded), a bare `host:port` (HTTP), or a provider's
    /// `host:port:user:pass`.
    ///
    /// Fails with `invalid_argument` on anything else, and on a SOCKS proxy
    /// with credentials: Chrome cannot authenticate to SOCKS proxies.
    ///
    /// # Examples
    ///
    /// ```
    /// let proxy = eoka::Proxy::parse("http://me:p%40ss@203.0.113.7:8080")?;
    /// assert_eq!(proxy.server, "http://203.0.113.7:8080");
    /// assert_eq!(proxy.password.as_deref(), Some("p@ss"));
    ///
    /// let proxy = eoka::Proxy::parse("203.0.113.7:8080:me:secret")?;
    /// assert_eq!(proxy.username.as_deref(), Some("me"));
    /// # Ok::<(), eoka::Error>(())
    /// ```
    pub fn parse(line: &str) -> crate::Result<Self> {
        let line = line.trim();
        let invalid = |why: &str| {
            crate::Error::coded(
                crate::ErrorCode::InvalidArgument,
                format!("Invalid proxy ({why}); expected scheme://[user:pass@]host:port, host:port or host:port:user:pass"),
            )
        };
        let (scheme, rest) = match line.split_once("://") {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
            None => ("http".to_owned(), line),
        };
        if !matches!(scheme.as_str(), "http" | "https" | "socks4" | "socks5") {
            return Err(invalid("unsupported scheme"));
        }
        let rest = rest.trim_end_matches('/');
        // In `host:port:user:pass` an `@` may be part of the password, so
        // `user:pass@host:port` is read only when a port follows the `@`.
        let has_port = |address: &str| {
            address
                .rsplit_once(':')
                .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
        };
        let (credentials, address) = match rest
            .rsplit_once('@')
            .filter(|(_, address)| line.contains("://") || has_port(address))
        {
            Some((userinfo, address)) => {
                let (user, pass) = userinfo
                    .split_once(':')
                    .ok_or_else(|| invalid("credentials need user:pass"))?;
                (Some((percent_decode(user), percent_decode(pass))), address)
            }
            None if !line.contains("://")
                && !rest.starts_with('[')
                && rest.matches(':').count() >= 3 =>
            {
                let mut parts = rest.splitn(4, ':');
                let host = parts.next().unwrap_or_default();
                let port = parts.next().unwrap_or_default();
                let user = parts.next().unwrap_or_default();
                let pass = parts.next().unwrap_or_default();
                return Self::from_parts(
                    &scheme,
                    &format!("{host}:{port}"),
                    Some((user.to_owned(), pass.to_owned())),
                )
                .map_err(invalid);
            }
            None => (None, rest),
        };
        Self::from_parts(&scheme, address, credentials).map_err(invalid)
    }

    fn from_parts(
        scheme: &str,
        address: &str,
        credentials: Option<(String, String)>,
    ) -> std::result::Result<Self, &'static str> {
        let (host, port) = address.rsplit_once(':').ok_or("missing port")?;
        if host.is_empty() || host.contains(['/', '@', ' ']) {
            return Err("bad host");
        }
        port.parse::<u16>().map_err(|_| "bad port")?;
        let proxy = Self::new(format!("{scheme}://{address}"));
        match credentials {
            None => Ok(proxy),
            Some(_) if scheme.starts_with("socks") => {
                Err("Chrome cannot authenticate to SOCKS proxies")
            }
            Some((user, pass)) if user.is_empty() => Err(if pass.is_empty() {
                "empty credentials"
            } else {
                "empty username"
            }),
            Some((user, pass)) => Ok(proxy.with_credentials(user, pass)),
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

    /// Record the two-letter country this proxy exits in (stored uppercase),
    /// so a context on it matches that country without an IP lookup.
    #[must_use]
    pub fn with_country(mut self, country: impl Into<String>) -> Self {
        self.country = Some(country.into().to_ascii_uppercase());
        self
    }

    /// The credentials, when both halves are set.
    pub(crate) fn credentials(&self) -> Option<(String, String)> {
        self.username.clone().zip(self.password.clone())
    }
}

/// Decode `%XX` escapes in a URL's userinfo; anything malformed stays as is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(value) = escaped {
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            server,
            username,
            password,
            country,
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
            .field("country", country)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserConfig, Mode, Profile, Proxy};

    #[test]
    fn proxy_parse_accepts_list_formats() {
        let proxy = Proxy::parse(" HTTP://us%3Aer:p%40ss@proxy.test:8080/ ").unwrap();
        assert_eq!(proxy.server, "http://proxy.test:8080");
        assert_eq!(proxy.username.as_deref(), Some("us:er"));
        assert_eq!(proxy.password.as_deref(), Some("p@ss"));
        let bare = Proxy::parse("10.0.0.1:3128").unwrap();
        assert_eq!(bare, Proxy::new("http://10.0.0.1:3128"));
        let listed = Proxy::parse("10.0.0.1:3128:user:pa:ss").unwrap();
        assert_eq!(listed.server, "http://10.0.0.1:3128");
        assert_eq!(listed.password.as_deref(), Some("pa:ss"));
        let at_sign = Proxy::parse("10.0.0.1:3128:user:p@ss").unwrap();
        assert_eq!(at_sign.server, "http://10.0.0.1:3128");
        assert_eq!(at_sign.password.as_deref(), Some("p@ss"));
        let schemeless = Proxy::parse("user:pass@10.0.0.1:3128").unwrap();
        assert_eq!(schemeless.server, "http://10.0.0.1:3128");
        assert_eq!(schemeless.username.as_deref(), Some("user"));
        assert_eq!(
            Proxy::parse("socks5://[::1]:1080").unwrap().server,
            "socks5://[::1]:1080"
        );
        assert_eq!(
            Proxy::new("http://a:1")
                .with_country("de")
                .country
                .as_deref(),
            Some("DE")
        );
    }

    #[test]
    fn proxy_parse_rejects_what_chrome_cannot_use() {
        for line in [
            "",
            "proxy.test",
            "ftp://proxy.test:21",
            "http://proxy.test:http",
            "http://user@proxy.test:8080",
            "socks5://user:secret@proxy.test:1080",
            "http://:pass@proxy.test:8080",
        ] {
            let error = Proxy::parse(line).unwrap_err();
            assert_eq!(error.code(), crate::ErrorCode::InvalidArgument, "{line}");
            assert!(!error.message().contains("secret"), "{}", error.message());
        }
    }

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
                input_mode: None,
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
