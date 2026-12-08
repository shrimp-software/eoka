//! The `Browser` API: launching or connecting, tabs, and the session setup
//! that gives each page eoka's identity.
//!
//! Chrome discovery lives in `discovery`, launch preparation in `launch`
//! (binary patching in `crate::stealth`), and IP geo alignment in `geo`.

mod context;
pub(crate) mod discovery;
mod geo;
mod launch;
mod pool;
mod start;

pub use context::BrowserContext;
pub use pool::BrowserPool;
pub use start::{Connect, Launch};

use launch::{prepare_browser_launch, LaunchCancellation};

use std::path::Path;
use std::sync::Arc;

use crate::cdp::types::{EmulationSetUserAgentOverride, UserAgentBrandVersion, UserAgentMetadata};
use crate::cdp::{Connection, Transport};
use crate::error::{Error, Result};
use crate::page::Page;
use crate::stealth::build_evasion_script_for;
use crate::stealth::fingerprint::Fingerprint;
use crate::{BrowserConfig, Endpoint, TargetId};

/// Info about an open tab
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TabInfo {
    /// Target ID of the tab.
    pub id: TargetId,
    /// Tab title.
    pub title: String,
    /// URL currently loaded in the tab.
    pub url: String,
}

/// Build the `Emulation.setUserAgentOverride` payload from the resolved fingerprint.
pub(crate) fn ua_override_for(fp: &Fingerprint) -> EmulationSetUserAgentOverride {
    let to_brands = |v: Vec<(String, String)>| -> Vec<UserAgentBrandVersion> {
        v.into_iter()
            .map(|(brand, version)| UserAgentBrandVersion { brand, version })
            .collect()
    };
    let architecture = fp.ch_architecture();
    EmulationSetUserAgentOverride {
        user_agent: fp.user_agent.clone(),
        // Chrome adds the quality values itself (`en-US,en` is sent as
        // `en-US,en;q=0.9`); passing them here would double them. The header
        // must match `navigator.languages` (filled from the same list).
        accept_language: Some(fp.languages.join(",")),
        platform: Some(fp.nav_platform().to_string()),
        user_agent_metadata: Some(UserAgentMetadata {
            brands: to_brands(fp.ch_brands()),
            full_version_list: to_brands(fp.ch_full_version_brands()),
            platform: fp.ch_platform().to_string(),
            platform_version: fp.platform_version.clone(),
            architecture: architecture.to_string(),
            model: String::new(),
            mobile: false,
            bitness: "64".to_string(),
            wow64: false,
        }),
    }
}

/// The page's identity for its out-of-process iframes and workers.
fn child_setup(
    config: &BrowserConfig,
    stealth: &crate::Stealth,
    fp: &Fingerprint,
    evasion_script: &str,
) -> crate::cdp::connection::ChildSetup {
    let concurrency = (
        "Emulation.setHardwareConcurrencyOverride",
        serde_json::json!({ "hardwareConcurrency": fp.hardware_concurrency }),
    );
    let user_agent = serde_json::json!(ua_override_for(fp));
    let mut frame = vec![
        ("Emulation.setUserAgentOverride", user_agent.clone()),
        (
            "Emulation.setTimezoneOverride",
            serde_json::json!({ "timezoneId": fp.timezone }),
        ),
        concurrency.clone(),
        // Init scripts are only injected on a session with Page enabled.
        ("Page.enable", serde_json::json!({})),
        (
            "Page.addScriptToEvaluateOnNewDocument",
            // The iframe's first document may already exist when it is
            // attached; runImmediately covers it, later ones run at start.
            serde_json::json!({ "source": evasion_script, "runImmediately": true }),
        ),
    ];
    if config.proxy_credentials().is_some() {
        frame.push((
            "Fetch.enable",
            serde_json::json!({ "handleAuthRequests": true }),
        ));
    }
    let worker_script = crate::stealth::evasions::build_worker_evasion_script(stealth, fp);
    crate::cdp::connection::ChildSetup {
        frame,
        worker: vec![
            concurrency,
            ("Network.setUserAgentOverride", user_agent),
            (
                "Runtime.evaluate",
                serde_json::json!({ "expression": worker_script }),
            ),
        ],
    }
}

/// Everything needed to give a page session eoka's identity: shared by the
/// browser's own pages and by pages a CDP-proxy client opens. Built once by
/// [`SessionSetup::new`]; nothing in it changes afterwards.
#[derive(Clone)]
pub(crate) struct SessionSetup {
    config: Arc<BrowserConfig>,
    fingerprint: Option<Fingerprint>,
    evasion_script: Arc<str>,
    /// The page's identity for its out-of-process iframes and workers; `None`
    /// without a fingerprint.
    children: Option<Arc<crate::cdp::connection::ChildSetup>>,
}

impl SessionSetup {
    /// Build the evasion script and child setup for `fingerprint` (none
    /// without one).
    fn new(config: Arc<BrowserConfig>, fingerprint: Option<Fingerprint>) -> Self {
        let stealth = config.stealth().zip(fingerprint.as_ref());
        let evasion_script: Arc<str> = stealth.map_or_else(
            || Arc::from(""),
            |(stealth, fp)| build_evasion_script_for(stealth, fp).into(),
        );
        let children = stealth
            .map(|(stealth, fp)| Arc::new(child_setup(&config, stealth, fp, &evasion_script)));
        Self {
            config,
            fingerprint,
            evasion_script,
            children,
        }
    }

    /// Set up a session with evasion scripts, viewport emulation and proxy
    /// auth: new pages, attached pages and pages a CDP-proxy client opens.
    /// Live sessions retain existing viewport metrics and skip evasion injection.
    pub(crate) async fn apply(&self, session: &crate::cdp::Session, fresh: bool) -> Result<()> {
        session.monitor_network(fresh).await?;
        session.page_enable().await?;

        // Intercept only to answer configured proxy auth challenges.
        let proxy_auth = self.config.proxy_credentials().is_some();
        if proxy_auth {
            session.fetch_enable_auth().await?;
        }

        if self.config.ignore_cert_errors {
            session.set_ignore_cert_errors(true).await?;
        }

        if !self.config.is_plain() {
            let viewport = self.config.viewport;
            session
                .set_viewport(
                    viewport.width,
                    viewport.height,
                    viewport.device_scale_factor,
                )
                .await?;
            if let (Some(fp), Some(children)) = (&self.fingerprint, &self.children) {
                session.set_user_agent_full(ua_override_for(fp)).await?;
                session
                    .held_input()
                    .lock()
                    .await
                    .claim_platform(fp.platform);
                // Native ICU override: makes `Date.toString()`, `getHours()` and
                // friends consistent with the claimed timezone (a JS shim alone
                // leaves them reporting the host timezone).
                // There is no script fallback: a page that kept the host
                // timezone would contradict the identity, so failing is safer.
                session.set_timezone_override(&fp.timezone).await?;
                session
                    .set_hardware_concurrency_override(fp.hardware_concurrency)
                    .await?;
                session.set_up_children(Arc::clone(children)).await?;
            }
            session
                .add_script_to_evaluate_on_new_document(&self.evasion_script)
                .await?;
        }

        Ok(())
    }

    /// Give a page a CDP-proxy client opened eoka's identity; see
    /// [`crate::cdp::proxy::Adopter`].
    #[cfg(feature = "cdp-proxy")]
    async fn adopt(self, connection: Connection, target_id: String, fresh: bool) -> Result<()> {
        if (connection.target_lookup())(&target_id) {
            return Ok(());
        }
        // Only pages: an iframe or worker a client attaches by hand must not
        // get a page's setup.
        let info = connection.transport().target_info(&target_id).await?;
        if info["targetInfo"]["type"] != "page" {
            return Ok(());
        }
        let session = connection.attach_to_target(&target_id).await?;
        if let Err(error) = self.apply(&session, fresh).await {
            // Leave no half-set-up page behind: detaching drops the session's
            // overrides and scripts, and forgetting the target lets a later
            // attach retry.
            let _ = session.detach().await;
            connection.forget_target(&target_id).await;
            return Err(error);
        }
        Ok(())
    }
}

/// Connect to an existing `DevTools` endpoint with `config`'s proxy
/// credentials, CDP timeout and command filter. Without these credentials,
/// [`SessionSetup::apply`] would enable auth interception that nothing
/// answers, stalling proxied requests.
async fn connect_transport(ws_url: &str, config: &BrowserConfig) -> Result<Transport> {
    Transport::connect_with_proxy_auth(
        ws_url,
        config.proxy_credentials(),
        config.cdp_timeout,
        !config.is_plain(),
    )
    .await
}

/// Discover the browser's `DevTools` URL on `127.0.0.1:<port>` off the async
/// runtime.
async fn discover_browser_ws(port: u16) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        crate::cdp::discover::discover_browser_ws("127.0.0.1", port)
    })
    .await
    .map_err(|error| Error::transport(format!("Browser discovery worker failed: {error}")))?
}

/// Open an about:blank page (in `browser_context` when given) and give it
/// `setup`'s identity. When setup fails, the new tab is closed before the
/// error is returned.
async fn open_blank_page(
    connection: &Connection,
    setup: &SessionSetup,
    browser_context: Option<&str>,
) -> Result<Page> {
    // Each page eoka opens in a browser it set up gets its own window, so
    // pages driven side by side all render; a user's own browser keeps tabs.
    let new_window = setup.config.stealth().is_some();
    let target_id = connection
        .create_target("about:blank", browser_context, new_window)
        .await?;
    let opened = async {
        let session = connection.attach_to_target(&target_id).await?;
        setup.apply(&session, true).await?;
        Ok::<_, Error>(session)
    }
    .await;
    match opened {
        Ok(session) => Ok(Page::new(session, Arc::clone(&setup.config))),
        Err(error) => {
            discard_target(connection, &target_id).await;
            Err(error)
        }
    }
}

/// Best-effort close of a tab eoka just created for its own use (a failed
/// open, or geo alignment); the caller's result is unaffected.
async fn discard_target(connection: &Connection, target_id: &str) {
    if let Err(error) = connection.close_target(target_id).await {
        tracing::warn!("Failed to close temporary tab {target_id}: {error}");
    }
}

/// The main stealth browser
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let browser = eoka::Browser::launch().await?;
/// let page = browser.new_page("data:text/html,<h1>Hi</h1>").await?;
/// println!("{} tab(s) on {}", browser.tabs().await?.len(), browser.version().await?);
/// # drop(page);
/// browser.close().await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Prefer [`close`](Self::close) (or [`disconnect`](Self::disconnect) for a
/// Chrome eoka did not start): it sends `Browser.close`, waits up to 5s for
/// the process to exit and reports cleanup errors. Dropping a `Browser` that
/// owns its Chrome kills that process at once (synchronously, waiting for it to
/// exit) and removes its ephemeral profile directory; failures are only
/// logged, and native recordings get no `Browser.close`-time cleanup. Dropping
/// a `Browser` connected to someone else's Chrome leaves that Chrome running;
/// the `DevTools` socket closes once the last [`Page`] of it is dropped too.
pub struct Browser {
    connection: Connection,
    download_slot: Arc<tokio::sync::Semaphore>,
    /// True when we attached to a Chrome we didn't spawn (see
    /// `try_attach_existing`). `close()` must never send `Browser.close` to
    /// a process we don't own, regardless of `config.mode`.
    reused: bool,
    /// Config, fingerprint (None in `Mode::Plain`) and evasion script
    /// every page of this browser is set up with.
    setup: SessionSetup,
}

impl Browser {
    /// Serve a loopback CDP endpoint for other clients (Playwright,
    /// Puppeteer, Browser Use) to drive this browser. Experimental.
    ///
    /// Needs the `cdp-proxy` cargo feature (on by default).
    #[cfg(feature = "cdp-proxy")]
    pub async fn serve_cdp(
        &self,
        options: crate::cdp::CdpProxyOptions,
    ) -> Result<crate::cdp::CdpProxy> {
        let endpoint = self
            .connection
            .transport()
            .browser_endpoint()
            .ok_or_else(|| Error::invalid_argument("this browser has no DevTools endpoint"))?;
        let adopter = (!self.setup.config.is_plain()).then(|| {
            let connection = self.connection.clone();
            let setup = self.setup.clone();
            let adopt: crate::cdp::proxy::Adopter =
                Arc::new(move |target_id: String, fresh: bool| {
                    Box::pin(setup.clone().adopt(connection.clone(), target_id, fresh))
                });
            adopt
        });
        crate::cdp::proxy::serve(endpoint, options, adopter).await
    }

    /// Whether the connection to Chrome is still open. `false` once Chrome
    /// exits or crashes, the `DevTools` socket drops, or the browser is closed;
    /// every later call then fails with [`ErrorCode::Transport`](crate::ErrorCode::Transport).
    /// A closed connection never reopens: launch or connect a new `Browser`.
    pub fn is_connected(&self) -> bool {
        !self.connection.transport().is_closed()
    }

    /// Whether this handle owns the Chrome process, rather than borrowing it.
    pub fn owns_process(&self) -> bool {
        !self.reused
    }

    /// Reserve native download settings and subscribe before triggering a download.
    /// Only supported for owned processes. The directory must already exist.
    pub async fn watch_downloads(&self, directory: &Path) -> Result<crate::DownloadWatch> {
        if !self.owns_process() {
            return Err(Error::coded(
                crate::ErrorCode::DownloadUnsupported,
                "attached browsers are not supported",
            ));
        }
        crate::DownloadWatch::begin(
            self.connection.transport().clone(),
            self.download_slot.clone(),
            directory,
        )
        .await
    }

    /// Launch Chrome with the default stealth config: headless, ephemeral
    /// profile. Await it, or set a whole config first with
    /// [`Launch::config`].
    ///
    /// ```no_run
    /// # async fn run() -> eoka::Result<()> {
    /// let browser = eoka::Browser::launch().await?;
    /// browser.close().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn launch() -> Launch {
        Launch {
            config: BrowserConfig::default(),
        }
    }

    /// Launch with the default stealth config after applying inline changes.
    ///
    /// ```no_run
    /// # async fn run() -> eoka::Result<()> {
    /// let browser = eoka::Browser::launch_with(|config| {
    ///     config.launch.headless = false;
    ///     if let Some(stealth) = config.stealth_mut() {
    ///         stealth.timezone = Some("Europe/Berlin".into());
    ///     }
    /// })
    /// .await?;
    /// # browser.close().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn launch_with(configure: impl FnOnce(&mut BrowserConfig)) -> Launch {
        let mut config = BrowserConfig::default();
        configure(&mut config);
        Launch { config }
    }

    /// Connect to a running Chrome at a `DevTools` port on `127.0.0.1` or a
    /// browser WebSocket URL. Defaults to [`BrowserConfig::plain`], so a
    /// user's own browser keeps its tabs untouched (no evasion scripts, full
    /// CDP access); the [`Connect`] setters change mode, proxy credentials and the rest.
    ///
    /// ```no_run
    /// # async fn run() -> eoka::Result<()> {
    /// let browser = eoka::Browser::connect(9222).await?;
    /// browser.disconnect().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn connect(endpoint: impl Into<Endpoint>) -> Connect {
        Connect {
            endpoint: endpoint.into(),
            config: BrowserConfig::plain(),
        }
    }

    async fn launch_configured(config: BrowserConfig) -> Result<Self> {
        let mut config = Arc::new(config);
        let launch_config = Arc::clone(&config);
        let cancellation = LaunchCancellation::new();
        let cancelled = cancellation.flag();
        let mut prepared =
            tokio::task::spawn_blocking(move || prepare_browser_launch(&launch_config, &cancelled))
                .await
                .map_err(|error| {
                    Error::launch(format!("Browser launch worker failed: {error}"))
                })??;

        let spawned = prepared.child.is_some();
        if !spawned {
            let config = Arc::make_mut(&mut config);
            config.mode = crate::Mode::Plain;
        }
        let geo_align = config
            .stealth()
            .is_some_and(|stealth| stealth.geo_align && stealth.timezone.is_none());
        let transport = match prepared.child.take() {
            Some(child) => {
                Transport::new_with_runtime_options(
                    child,
                    &prepared.ws_url,
                    config.proxy_credentials(),
                    config.cdp_timeout,
                    !config.is_plain(),
                    prepared.runtime.take(),
                )
                .await?
            }
            None => connect_transport(&prepared.ws_url, &config).await?,
        };
        let fingerprint = prepared.fingerprint.clone();
        let mut browser =
            Self::from_transport(transport, config, Some(fingerprint), !spawned).await?;
        if spawned && geo_align {
            browser.align_geo().await;
        }
        if spawned && !browser.setup.config.is_plain() {
            if let Some(children) = &browser.setup.children {
                crate::cdp::connection::set_up_shared_workers(
                    browser.connection.transport(),
                    Arc::clone(children),
                )
                .await?;
            }
        }
        Ok(browser)
    }

    /// Finish a launch or connect: log the Chrome version and build the
    /// session setup for `fingerprint` (none without one).
    async fn from_transport(
        transport: Transport,
        config: Arc<BrowserConfig>,
        fingerprint: Option<Fingerprint>,
        reused: bool,
    ) -> Result<Self> {
        let connection = Connection::new(transport);
        let version = connection.version().await?;
        tracing::info!("Connected to Chrome: {}", version.product);
        Ok(Self {
            connection,
            download_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            reused,
            setup: SessionSetup::new(config, fingerprint),
        })
    }

    /// Align timezone and languages with the browser's apparent public IP.
    /// Lookup failure preserves the current fingerprint.
    async fn align_geo(&mut self) {
        let outcome = async {
            let page = self.new_blank_page().await?;
            let result = geo::lookup(&page).await;
            self.discard_target(page.target_id().as_str()).await;
            result
        }
        .await;

        match outcome {
            Ok(geo) => {
                if let Some(mut fp) = self.setup.fingerprint.take() {
                    if let Some(timezone) = geo.timezone {
                        fp.timezone = timezone;
                    }
                    fp.languages = geo::languages_for_country(&geo.country);
                    self.setup = SessionSetup::new(Arc::clone(&self.setup.config), Some(fp));
                }
                tracing::info!(
                    "Geo-aligned languages/timezone (IP country {})",
                    geo.country
                );
            }
            Err(error) => {
                tracing::warn!("Geo alignment failed, keeping random timezone: {}", error);
            }
        }
    }

    async fn connect_configured(endpoint: Endpoint, config: BrowserConfig) -> Result<Self> {
        if let Some(stealth) = config.stealth() {
            if stealth.patch_binary || stealth.geo_align {
                return Err(Error::invalid_argument(
                    "patch_binary and geo_align apply only when eoka launches Chrome",
                ));
            }
        } else if config.viewport != crate::Viewport::default() {
            return Err(Error::invalid_argument(
                "a plain connection keeps each page's own viewport; set Mode::Stealth to override it",
            ));
        }
        let ws_url = match endpoint {
            Endpoint::Port(port) => discover_browser_ws(port).await?,
            Endpoint::WebSocket(url) => url,
        };
        let config = Arc::new(config);
        let transport = connect_transport(&ws_url, &config).await?;
        // Skip the evasion script and fingerprint for plain sessions.
        let fingerprint = config.stealth().map(|stealth| {
            Fingerprint::resolve(stealth.user_agent.as_deref(), stealth.timezone.as_deref())
        });
        Self::from_transport(transport, config, fingerprint, true).await
    }

    /// Create a new page and navigate to URL. Navigation is verified the
    /// same way as [`Page::goto`]. When setup or navigation fails, the new
    /// tab is closed before the error is returned.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(browser: eoka::Browser) -> eoka::Result<()> {
    /// let page = browser.new_page("https://example.com").await?;
    /// println!("{}", page.title().await?);
    /// # Ok(()) }
    /// ```
    pub async fn new_page(&self, url: &str) -> Result<Page> {
        let page = self.new_blank_page().await?;
        if let Err(error) = page.goto(url).await {
            self.discard_target(page.target_id().as_str()).await;
            return Err(error);
        }
        Ok(page)
    }

    /// Create a new page without navigation (at about:blank). When setup
    /// fails, the new tab is closed before the error is returned.
    pub async fn new_blank_page(&self) -> Result<Page> {
        open_blank_page(&self.connection, &self.setup, None).await
    }

    /// Create an isolated [`BrowserContext`] in this browser: its own
    /// cookies, storage and cache, like a separate profile, but opened in
    /// about 0.1s and without another Chrome process. Its pages get the same
    /// identity (fingerprint, user agent, timezone, proxy) as the browser's.
    ///
    /// # Examples
    ///
    /// Two sessions with separate cookies in one Chrome:
    ///
    /// ```no_run
    /// # #[tokio::main] async fn main() -> eoka::Result<()> {
    /// let browser = eoka::Browser::launch().await?;
    /// let alice = browser.new_context().await?;
    /// let bob = browser.new_context().await?;
    /// let alice_page = alice.new_page("https://example.com/login").await?;
    /// let bob_page = bob.new_page("https://example.com/login").await?;
    /// # drop((alice_page, bob_page));
    /// # Ok(()) }
    /// ```
    pub async fn new_context(&self) -> Result<BrowserContext> {
        let id = self.connection.create_browser_context().await?.into();
        Ok(BrowserContext::new(
            id,
            self.connection.clone(),
            self.setup.clone(),
        ))
    }

    /// Best-effort close of a tab this browser just created for its own use
    /// (a failed open, or geo alignment); the caller's result is unaffected.
    async fn discard_target(&self, target_id: &str) {
        discard_target(&self.connection, target_id).await;
    }

    /// Send a typed browser-level [`Command`](crate::cdp::Command) (no
    /// page session), such as `Browser.getVersion` or `SystemInfo.getInfo`.
    /// Page-level commands go through
    /// [`Session::execute`](crate::cdp::Session::execute) on
    /// [`Page::session`]. A stealth browser still refuses detectable commands.
    pub async fn execute<C: crate::cdp::Command + Sync>(&self, command: &C) -> Result<C::Response> {
        self.connection.transport().execute(command).await
    }

    /// Get the browser version
    pub async fn version(&self) -> Result<String> {
        let v = self.connection.version().await?;
        Ok(v.product)
    }

    /// List all open tabs
    pub async fn tabs(&self) -> Result<Vec<TabInfo>> {
        let targets = self.connection.get_targets().await?;
        Ok(targets
            .into_iter()
            .filter(|t| t.r#type == "page")
            .map(|t| TabInfo {
                id: t.target_id.into(),
                title: t.title,
                url: t.url,
            })
            .collect())
    }

    /// Attach to an existing browser target (e.g., a popup opened by `window.open()`).
    /// Use `tabs()` to discover popup target IDs, then call this to get a Page handle.
    pub async fn attach_page(&self, target_id: &TargetId) -> Result<Page> {
        let session = self.connection.attach_to_target(target_id.as_str()).await?;
        self.setup.apply(&session, false).await?;
        Ok(Page::new(session, Arc::clone(&self.setup.config)))
    }

    /// Activate (focus) a tab by target ID
    pub async fn activate_tab(&self, target_id: &TargetId) -> Result<()> {
        self.connection.activate_target(target_id.as_str()).await
    }

    /// Close a specific tab by target ID
    pub async fn close_tab(&self, target_id: &TargetId) -> Result<()> {
        self.connection.close_target(target_id.as_str()).await?;
        Ok(())
    }

    /// Gracefully close an owned browser, including [`Mode::Plain`](crate::Mode::Plain) launches.
    /// Attached browsers are only disconnected, regardless of configuration.
    /// Chrome has a bounded opportunity to flush state before forced termination.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(_unused: ()) -> eoka::Result<()> {
    /// let browser = eoka::Browser::launch().await?;
    /// // ... drive pages ...
    /// browser.close().await?;
    /// # Ok(()) }
    /// ```
    pub async fn close(self) -> Result<()> {
        if self.reused {
            self.connection.disconnect().await
        } else {
            self.connection.close().await
        }
    }

    /// Drop the WebSocket without sending `Browser.close`. Use this when
    /// connected to a user-owned browser to disconnect without killing it.
    pub async fn disconnect(self) -> Result<()> {
        self.connection.disconnect().await
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if self.owns_process() {
            if let Err(error) = self.connection.transport().cleanup_owned() {
                tracing::warn!(
                    "Failed to clean up owned browser while dropping handle: {}",
                    error
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Audit regression: the Accept-Language header used to be hardcoded
    // en-US while navigator.languages followed the fingerprint/geo align —
    // a header-vs-JS mismatch any server can compare.
    #[test]
    fn accept_language_matches_fingerprint_languages() {
        // Chrome appends the quality values itself (en-US,en becomes
        // en-US,en;q=0.9), so the override carries the bare list. Sending
        // q-values here produced a doubled `en;q=0.9;q=0.9` header.
        let fp = Fingerprint::random();
        let override_payload = ua_override_for(&fp);
        let accept_language = override_payload.accept_language.unwrap();
        assert_eq!(accept_language, fp.languages.join(","));
        assert!(!accept_language.contains(";q="), "{accept_language}");
    }
}
