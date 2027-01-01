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
#[cfg(test)]
mod setup_tests;
mod shells;
mod start;

pub use context::{BrowserContext, NewContext};
pub use geo::Geolocation;
pub use pool::BrowserPool;
pub use start::{Connect, Launch};

use launch::{prepare_browser_launch, LaunchCancellation, PreparedChrome};

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::{join, join_all};

use crate::cdp::types::{EmulationSetUserAgentOverride, UserAgentBrandVersion, UserAgentMetadata};
use crate::cdp::{Connection, Transport};
use crate::error::{Error, Result};
use crate::page::Page;
use crate::stealth::build_evasion_script_for;
use crate::stealth::fingerprint::Fingerprint;
use crate::util::LockExt;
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

/// Build the `Emulation.setUserAgentOverride` payload from the resolved
/// fingerprint. `native_languages` are the languages Chrome already sends
/// itself (`--accept-lang`); when they are the fingerprint's, the payload
/// leaves `Accept-Language` to Chrome, which keeps the header last as a real
/// browser does (the override moves it right after `User-Agent`).
pub(crate) fn ua_override_for(
    fp: &Fingerprint,
    native_languages: Option<&[String]>,
) -> EmulationSetUserAgentOverride {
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
        accept_language: (native_languages != Some(fp.languages.as_slice()))
            .then(|| fp.languages.join(",")),
        platform: Some(fp.nav_platform().to_string()),
        user_agent_metadata: Some(UserAgentMetadata {
            brands: to_brands(fp.ch_brands()),
            full_version_list: to_brands(fp.ch_full_version_brands()),
            full_version: fp.chrome_full_version.clone(),
            platform: fp.ch_platform().to_string(),
            platform_version: fp.platform_version.clone(),
            architecture: architecture.to_string(),
            model: String::new(),
            mobile: false,
            bitness: "64".to_string(),
            wow64: false,
            // eoka claims desktop identities only; Chrome on a desktop
            // reports `["Desktop"]`, and an empty list is a tell.
            form_factors: vec!["Desktop".to_string()],
        }),
    }
}

/// The country of the configured proxy when it decides the identity's
/// timezone and languages (stealth without a fixed timezone).
fn proxy_country(config: &BrowserConfig) -> Option<String> {
    config
        .stealth()
        .filter(|stealth| stealth.timezone.fixed().is_none())
        .and(config.proxy.as_ref())
        .and_then(|proxy| proxy.country.clone())
}

/// Proxy credentials a session answers challenges with (`None`: none).
type ProxyAuth = Option<(String, String)>;

/// Whose proxy a session's traffic goes through, with its credentials.
#[derive(Debug, Clone)]
pub(crate) enum ProxyRoute {
    /// The browser's (`BrowserConfig::proxy`, or none).
    Browser(ProxyAuth),
    /// A context's own, replacing the browser's.
    Own(ProxyAuth),
}

/// `Emulation.setLocaleOverride` for a fingerprint whose first language is
/// not the `--lang` Chrome runs with, so `Intl` formats like the claimed
/// languages; `None` when they already agree.
fn locale_override(fp: &Fingerprint) -> Option<&str> {
    fp.languages
        .first()
        .map(String::as_str)
        .filter(|locale| *locale != launch::CHROME_LANG)
}

/// The languages a connected Chrome sends by itself (its `Accept-Language`,
/// which `navigator.languages` mirrors), read once from a blank background
/// tab (a hidden target has no profile languages). Knowing them lets the
/// user-agent override leave the header to Chrome: an override that names
/// languages moves `Accept-Language` from last to right after `User-Agent`,
/// an order no browser sends and one Akamai refuses. `None` when the probe
/// fails; the override then names them.
/// Also returns the tab, for [`close_probe`].
async fn running_languages(transport: &Transport) -> (Option<Arc<[String]>>, Option<String>) {
    let created = transport
        .send::<_, serde_json::Value>(
            "Target.createTarget",
            &serde_json::json!({"url": "about:blank", "background": true}),
        )
        .await;
    let Some(target) = created
        .ok()
        .and_then(|created| created["targetId"].as_str().map(str::to_owned))
    else {
        return (None, None);
    };
    let languages = async {
        let session = transport.attach_to_target(&target).await.ok()?;
        let reply: serde_json::Value = transport
            .send_to_session_str(
                &session,
                "Runtime.evaluate",
                &serde_json::json!({"expression": "navigator.languages", "returnByValue": true}),
            )
            .await
            .ok()?;
        serde_json::from_value::<Vec<String>>(reply["result"]["value"].clone()).ok()
    }
    .await;
    let languages = languages.filter(|list| !list.is_empty()).map(Arc::from);
    (languages, Some(target))
}

/// Close the tab [`running_languages`] opened.
async fn close_probe(transport: &Transport, target: Option<String>) {
    if let Some(target) = target {
        let _ = transport
            .send::<_, serde_json::Value>(
                "Target.closeTarget",
                &serde_json::json!({"targetId": target}),
            )
            .await;
    }
}

/// The `Emulation.setGeolocationOverride` payload.
fn geolocation_params(geolocation: geo::Geolocation) -> serde_json::Value {
    serde_json::json!({
        "latitude": geolocation.latitude,
        "longitude": geolocation.longitude,
        "accuracy": geolocation.accuracy,
    })
}

/// The page's identity for its out-of-process iframes and workers.
fn child_setup(
    setup: &SessionSetup,
    stealth: &crate::Stealth,
    fp: &Fingerprint,
) -> crate::cdp::connection::ChildSetup {
    let user_agent = serde_json::json!(ua_override_for(fp, setup.native_languages.as_deref()));
    let mut frame = vec![
        ("Emulation.setUserAgentOverride", user_agent.clone()),
        (
            "Emulation.setTimezoneOverride",
            serde_json::json!({ "timezoneId": fp.timezone }),
        ),
    ];
    if let Some(locale) = locale_override(fp) {
        frame.push((
            "Emulation.setLocaleOverride",
            serde_json::json!({ "locale": locale }),
        ));
    }
    if let Some(geolocation) = setup.geolocation {
        frame.push((
            "Emulation.setGeolocationOverride",
            geolocation_params(geolocation),
        ));
    }
    if !setup.evasion_script.is_empty() {
        frame.extend([
            // Init scripts are only injected on a session with Page enabled.
            ("Page.enable", serde_json::json!({})),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                // The iframe's first document may already exist when it is
                // attached; runImmediately covers it, later ones run at start.
                serde_json::json!({ "source": &*setup.evasion_script, "runImmediately": true }),
            ),
        ]);
    }
    if setup.proxy_auth.is_some() {
        frame.push((
            "Fetch.enable",
            serde_json::json!({ "handleAuthRequests": true }),
        ));
    }
    let worker_script = if setup.native_identity {
        crate::stealth::evasions::build_native_worker_evasion_script(stealth, fp)
    } else {
        crate::stealth::evasions::build_worker_evasion_script(stealth, fp)
    };
    let mut worker = vec![("Network.setUserAgentOverride", user_agent)];
    if !worker_script.is_empty() {
        worker.push((
            "Runtime.evaluate",
            serde_json::json!({ "expression": worker_script }),
        ));
    }
    crate::cdp::connection::ChildSetup {
        frame,
        own_proxy: setup.own_proxy,
        proxy_auth: setup.proxy_auth.clone(),
        worker,
    }
}

/// Everything needed to give a page session eoka's identity: shared by the
/// browser's own pages and by pages a CDP-proxy client opens. A context with
/// its own proxy or geo identity has its own. Built once by
/// [`SessionSetup::build`]; nothing in it changes afterwards.
#[derive(Clone)]
pub(crate) struct SessionSetup {
    config: Arc<BrowserConfig>,
    fingerprint: Option<Fingerprint>,
    /// Whether the session's context has its own proxy rather than the
    /// browser's.
    own_proxy: bool,
    /// Credentials the session answers proxy challenges with.
    proxy_auth: ProxyAuth,
    /// Coordinates `navigator.geolocation` reports; `None` leaves Chrome's.
    geolocation: Option<geo::Geolocation>,
    evasion_script: Arc<str>,
    /// Chrome is an eoka Chromium build that takes the identity as launch
    /// switches, so only opt-in noise is left as script.
    native_identity: bool,
    /// The languages Chrome sends by itself (`--accept-lang` of a launch, or
    /// what a connected Chrome reports); `None` when unknown.
    native_languages: Option<Arc<[String]>>,
    /// The page's identity for its out-of-process iframes and workers; `None`
    /// without a fingerprint.
    children: Option<Arc<crate::cdp::connection::ChildSetup>>,
}

impl SessionSetup {
    /// Build the evasion script and child setup for `fingerprint` (none
    /// without one).
    fn build(
        config: Arc<BrowserConfig>,
        fingerprint: Option<Fingerprint>,
        route: ProxyRoute,
        geolocation: Option<geo::Geolocation>,
        (native_identity, native_languages): (bool, Option<Arc<[String]>>),
    ) -> Self {
        let (own_proxy, proxy_auth) = match route {
            ProxyRoute::Browser(auth) => (false, auth),
            ProxyRoute::Own(auth) => (true, auth),
        };
        let evasion_script: Arc<str> = config.stealth().zip(fingerprint.as_ref()).map_or_else(
            || Arc::from(""),
            |(stealth, fp)| {
                if native_identity {
                    crate::stealth::evasions::build_native_evasion_script(stealth, fp).into()
                } else {
                    build_evasion_script_for(stealth, fp).into()
                }
            },
        );
        let mut setup = Self {
            config,
            fingerprint,
            own_proxy,
            proxy_auth,
            geolocation,
            evasion_script,
            native_identity,
            native_languages,
            children: None,
        };
        setup.children = setup
            .config
            .stealth()
            .zip(setup.fingerprint.as_ref())
            .map(|(stealth, fp)| Arc::new(child_setup(&setup, stealth, fp)));
        setup
    }

    /// This setup with another proxy route and identity: a context's, or the
    /// browser's once its country is known.
    fn for_context(&self, route: ProxyRoute, identity: Option<context::Identity>) -> Self {
        let mut fingerprint = self.fingerprint.clone();
        let mut geolocation = self.geolocation;
        if let (Some(fp), Some(identity)) = (fingerprint.as_mut(), identity) {
            fp.timezone = identity.timezone;
            fp.languages = identity.languages;
            geolocation = identity.geolocation;
        }
        Self::build(
            Arc::clone(&self.config),
            fingerprint,
            route,
            geolocation,
            (self.native_identity, self.native_languages.clone()),
        )
    }

    /// Attach to a page and set it up, starting its network monitor alongside:
    /// new pages, attached pages and pages a CDP-proxy client opens. Returns
    /// once every setup command succeeded. A failure detaches the session,
    /// which drops whatever setup did apply, and reports the first command
    /// that failed in the order they were sent.
    async fn attach(
        &self,
        connection: &Connection,
        target_id: &str,
        fresh: bool,
        preset: bool,
    ) -> Result<crate::cdp::Session> {
        self.attach_and_tell(connection, target_id, (fresh, preset), None)
            .await
    }

    /// [`Self::attach`]. `sent` hears when Chrome has every setup command, which
    /// a page paused before its first document answers only once it runs.
    async fn attach_and_tell(
        &self,
        connection: &Connection,
        target_id: &str,
        (fresh, preset): (bool, bool),
        sent: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<crate::cdp::Session> {
        let attached = async {
            let session = connection.attach_to_target(target_id).await?;
            let told = async {
                let Some(sent) = sent else { return };
                // Chrome's browser process answers this one for a paused page.
                let window = session
                    .transport()
                    .send_to_session_str::<_, serde_json::Value>(
                        session.session_id().as_str(),
                        "Browser.getWindowForTarget",
                        &serde_json::json!({}),
                    )
                    .await;
                if let Err(error) = window {
                    tracing::debug!("no window for a client's popup: {error}");
                }
                let _ = sent.send(());
            };
            // `apply` is polled first, so its commands are queued first.
            let (applied, ()) = join(self.apply(&session, fresh, preset), told).await;
            Ok::<_, Error>((session, applied))
        };
        let (attached, monitored) =
            join(attached, connection.monitor_network(target_id, fresh)).await;
        let (session, applied) = attached?;
        if let Err(error) = monitored.and(applied) {
            let _ = session.detach().await;
            return Err(error);
        }
        Ok(session)
    }

    /// Give a session evasion scripts, viewport emulation and proxy auth.
    /// Live sessions retain existing viewport metrics and skip evasion injection.
    /// `preset` marks a popup the browser-level listener already set up, whose
    /// evasion script and child setup must not be added a second time.
    ///
    /// The commands do not depend on each other's replies, so all are sent at
    /// once: a remote Chrome costs one round trip, not one per command.
    async fn apply(&self, session: &crate::cdp::Session, fresh: bool, preset: bool) -> Result<()> {
        let mut commands: Vec<SetupCommand<'_>> = vec![Box::pin(session.page_enable())];

        // Intercept only to answer configured proxy auth challenges.
        if self.own_proxy {
            session
                .transport()
                .set_session_proxy_auth(session.session_id().as_str(), self.proxy_auth.clone());
        }
        if self.proxy_auth.is_some() {
            commands.push(Box::pin(
                session
                    .transport()
                    .set_request_interception(session.session_id(), None),
            ));
        }

        if self.config.ignore_cert_errors {
            commands.push(Box::pin(session.set_ignore_cert_errors(true)));
        }

        if !self.config.is_plain() {
            let viewport = self.config.viewport;
            commands.push(Box::pin(session.set_viewport(
                viewport.width,
                viewport.height,
                viewport.device_scale_factor,
            )));
            if let (Some(fp), Some(children)) = (&self.fingerprint, &self.children) {
                commands.push(Box::pin(async move {
                    session
                        .set_user_agent_full(ua_override_for(fp, self.native_languages.as_deref()))
                        .await?;
                    session
                        .held_input()
                        .lock()
                        .await
                        .claim_platform(fp.platform);
                    Ok(())
                }));
                // Native ICU override: makes `Date.toString()`, `getHours()` and
                // friends consistent with the claimed timezone (a JS shim alone
                // leaves them reporting the host timezone).
                // There is no script fallback: a page that kept the host
                // timezone would contradict the identity, so failing is safer.
                commands.push(Box::pin(session.set_timezone_override(&fp.timezone)));
                if let Some(locale) = locale_override(fp) {
                    commands.push(Box::pin(async move {
                        match session.set_locale_override(locale).await {
                            // Attaching to a page eoka already set up (with this
                            // context's locale) from another session.
                            Err(error)
                                if !fresh
                                    && crate::error::classify::locale_override_in_effect(
                                        &error,
                                    ) =>
                            {
                                Ok(())
                            }
                            result => result,
                        }
                    }));
                }
                if let Some(geolocation) = self.geolocation {
                    commands.push(Box::pin(async move {
                        session
                            .set_geolocation_override(&geolocation_params(geolocation))
                            .await
                    }));
                }
                if !preset {
                    commands.push(Box::pin(session.set_up_children(Arc::clone(children))));
                }
            }
            if !preset && !self.evasion_script.is_empty() {
                commands.push(Box::pin(async {
                    session
                        .add_script_to_evaluate_on_new_document(&self.evasion_script)
                        .await
                        .map(drop)
                }));
            }
        }

        // Every reply is awaited even after a failure: dropping `set_up_children`
        // midway would leave children paused with no listener to resume them.
        join_all(commands).await.into_iter().collect()
    }
}

/// One command of [`SessionSetup::apply`].
type SetupCommand<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

/// Which setup a page gets: its context's, else the browser's.
#[derive(Clone)]
struct PageSetups {
    browser: SessionSetup,
    contexts: ContextSetups,
    popups: crate::cdp::connection::PopupTargets,
}

impl PageSetups {
    /// The setup for the target `info` describes (`Target.getTargetInfo`'s
    /// `targetInfo`), and whether it is a popup already given that identity
    /// when it opened.
    fn for_target(&self, info: &serde_json::Value) -> (SessionSetup, bool) {
        let setup = info["browserContextId"]
            .as_str()
            .and_then(|context| self.contexts.lock_unpoisoned().get(context).cloned())
            .unwrap_or_else(|| self.browser.clone());
        let preset = info["targetId"]
            .as_str()
            .is_some_and(|target| self.popups.lock_unpoisoned().contains_key(target));
        (setup, preset)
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
        let (setup, preset) = self.for_target(&info["targetInfo"]);
        // A popup without access to its opener (`target=_blank`) has no document
        // until the client resumes it, and answers the setup only then. Waiting
        // for that holds the client's resume: be content that Chrome has it all.
        let info = &info["targetInfo"];
        let paused = fresh
            && info["canAccessOpener"] != true
            && info["openerId"].as_str().is_some_and(|id| !id.is_empty());
        let (sent, all_sent) = tokio::sync::oneshot::channel();
        let sent = paused.then_some(sent);
        let setting_up = tokio::spawn(async move {
            let attached = setup.attach_and_tell(&connection, &target_id, (fresh, preset), sent);
            if let Err(error) = attached.await {
                // Forgetting the target lets a later attach retry.
                connection.forget_target(&target_id).await;
                return Err(error);
            }
            Ok(())
        });
        if all_sent.await.is_ok() {
            return Ok(());
        }
        setting_up
            .await
            .map_err(|_| Error::transport("the setup of a client's page stopped"))?
    }

    /// Give eoka's session on a client's page the metrics the client set, or
    /// eoka's own viewport when it cleared them; see
    /// [`crate::cdp::proxy::ViewportMirror`].
    #[cfg(feature = "cdp-proxy")]
    async fn mirror_viewport(
        self,
        connection: Connection,
        target_id: String,
        metrics: Option<serde_json::Value>,
    ) -> Result<()> {
        let metrics = if let Some(metrics) = metrics {
            metrics
        } else {
            let info = connection.transport().target_info(&target_id).await?;
            let viewport = self.for_target(&info["targetInfo"]).0.config.viewport;
            serde_json::json!({
                "width": viewport.width,
                "height": viewport.height,
                "deviceScaleFactor": viewport.device_scale_factor,
                "mobile": false,
            })
        };
        connection.mirror_viewport(&target_id, metrics).await
    }

    /// Give a client's page the timezone the client asked for, or eoka's own
    /// when it cleared it; see [`crate::cdp::proxy::TimezoneSetter`].
    #[cfg(feature = "cdp-proxy")]
    async fn set_timezone(
        self,
        connection: Connection,
        target_id: String,
        timezone: Option<String>,
    ) -> Result<()> {
        let timezone = if let Some(timezone) = timezone {
            timezone
        } else {
            let info = connection.transport().target_info(&target_id).await?;
            let setup = self.for_target(&info["targetInfo"]).0;
            let Some(fingerprint) = setup.fingerprint else {
                return Ok(());
            };
            fingerprint.timezone
        };
        // A popup's timezone is held by the session that set it up first.
        let popup = self.popups.lock_unpoisoned().get(&target_id).cloned();
        connection
            .replace_timezone(&target_id, popup.as_deref(), &timezone)
            .await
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
        .create_target("about:blank", browser_context, new_window, false)
        .await?;
    match setup.attach(connection, &target_id, true, false).await {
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
/// owns its Chrome blocks the current thread while Chrome closes: on Linux and
/// macOS it closes Chrome's `DevTools` pipe, which shuts Chrome down cleanly
/// (flushing a durable profile), and kills it after 5s; on Windows it kills
/// it at once. It then removes the ephemeral profile directory. Failures are
/// only logged, and native recordings get no `Browser.close`-time cleanup. Dropping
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
    /// Setups of open contexts by `browserContextId`, for their popups,
    /// shared workers and [`attach_page`](Self::attach_page).
    contexts: ContextSetups,
    /// Popups set up when they opened (see `set_up_shared_workers`).
    popups: crate::cdp::connection::PopupTargets,
    /// Contexts that clients of [`Browser::serve_cdp`] opened.
    client_contexts: crate::cdp::connection::ClientContexts,
    /// Hidden pages [`fetch`](Self::fetch) sends requests from.
    shells: shells::Shells,
}

/// Each open [`BrowserContext`]'s setup, by `browserContextId`.
pub(crate) type ContextSetups =
    Arc<std::sync::Mutex<std::collections::HashMap<String, SessionSetup>>>;

impl Browser {
    /// Serve a loopback CDP endpoint for other clients (Playwright,
    /// Puppeteer, Browser Use) to drive this browser. Experimental.
    ///
    /// The proxy reaches Chrome through its `DevTools` port, which a default
    /// (ephemeral, stealth) launch does not open: launch with
    /// `--remote-debugging-port=0` in [`LaunchOptions::extra_args`](crate::LaunchOptions::extra_args),
    /// or this fails with `invalid_argument`.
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
            .ok_or_else(|| {
                Error::invalid_argument(
                    "serve_cdp needs a DevTools port, and this Chrome was launched over its \
                     DevTools pipe: add \"--remote-debugging-port=0\" to LaunchOptions::extra_args",
                )
            })?;
        let pages = (!self.setup.config.is_plain()).then(|| {
            let (connection, setups) = (self.connection.clone(), self.page_setups());
            let adopt: crate::cdp::proxy::Adopter = {
                let (connection, setups) = (connection.clone(), setups.clone());
                Arc::new(move |target_id: String, fresh: bool| {
                    Box::pin(setups.clone().adopt(connection.clone(), target_id, fresh))
                })
            };
            let viewport: crate::cdp::proxy::ViewportMirror = Arc::new(
                move |target_id: String, metrics: Option<serde_json::Value>| {
                    Box::pin(
                        setups
                            .clone()
                            .mirror_viewport(connection.clone(), target_id, metrics),
                    )
                },
            );
            let timezone: crate::cdp::proxy::TimezoneSetter = {
                let (connection, setups) = (self.connection.clone(), self.page_setups());
                Arc::new(move |target_id: String, timezone: Option<String>| {
                    let (setups, connection) = (setups.clone(), connection.clone());
                    Box::pin(setups.set_timezone(connection, target_id, timezone))
                })
            };
            let client_contexts = Arc::clone(&self.client_contexts);
            let context: crate::cdp::proxy::ContextTracker = Arc::new(move |id: &str, open| {
                let mut contexts = client_contexts.lock_unpoisoned();
                if open {
                    contexts.insert(id.to_owned());
                } else {
                    contexts.remove(id);
                }
            });
            crate::cdp::proxy::PageHooks {
                adopt,
                viewport,
                timezone,
                context,
            }
        });
        crate::cdp::proxy::serve(endpoint, options, pages).await
    }

    /// Whether the connection to Chrome is still open. `false` once Chrome
    /// exits or crashes, the `DevTools` socket drops, or the browser is closed;
    /// every later call then fails with [`ErrorCode::Transport`](crate::ErrorCode::Transport).
    /// A closed connection never reopens: launch or connect a new `Browser`.
    pub fn is_connected(&self) -> bool {
        !self.connection.transport().is_closed()
    }

    /// The browser's `DevTools` WebSocket URL, for another process to
    /// [`connect`](Self::connect) to this Chrome (each client then works in
    /// its own [`BrowserContext`]). `None` for a Chrome eoka drives over its
    /// `DevTools` pipe (an ephemeral stealth launch on Linux or macOS):
    /// launch with `--remote-debugging-port=0` in
    /// [`LaunchOptions::extra_args`](crate::LaunchOptions::extra_args) to
    /// share it.
    pub fn endpoint(&self) -> Option<&str> {
        self.connection.transport().browser_endpoint()
    }

    /// The languages Chrome sends by itself, most preferred first, for a later
    /// [`Connect::native_languages`]. `None` for a plain connection, and when
    /// Chrome did not tell.
    pub fn native_languages(&self) -> Option<&[String]> {
        self.setup.native_languages.as_deref()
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
            None,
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
    ///         stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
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
            native_languages: None,
        }
    }

    async fn launch_configured(config: BrowserConfig) -> Result<Self> {
        // A proxy with a known country gives the identity its timezone and
        // languages without the geo lookup.
        let proxy_country = proxy_country(&config);
        if let Some(country) = &proxy_country {
            context::country_identity(country)?;
        }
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

        let spawned = matches!(prepared.chrome, Some(PreparedChrome::Spawned { .. }));
        if !spawned {
            let config = Arc::make_mut(&mut config);
            config.mode = crate::Mode::Plain;
        }
        // Behind a proxy whose country is unknown, the host's zone would
        // contradict the IP every detector geolocates, so `Host` aligns too.
        let geo_align = config.stealth().is_some_and(|stealth| {
            stealth.timezone == crate::Timezone::GeoAligned
                || (stealth.timezone == crate::Timezone::Host
                    && config.proxy.is_some()
                    && proxy_country.is_none())
        });
        let transport = match prepared.chrome.take() {
            Some(PreparedChrome::Spawned { child, devtools }) => {
                Transport::new_with_runtime_options(
                    child,
                    devtools,
                    config.proxy_credentials(),
                    config.cdp_timeout,
                    !config.is_plain(),
                    prepared.runtime.take(),
                )
                .await?
            }
            Some(PreparedChrome::Running { ws_url }) => connect_transport(&ws_url, &config).await?,
            None => return Err(Error::launch("Browser launch was already used")),
        };
        let fingerprint = prepared.fingerprint.clone();
        let connection = Connection::new(transport);
        let version = connection.version().await?;
        let mut browser = Self::from_connection(
            connection,
            &version,
            config,
            Some(fingerprint),
            !spawned,
            (
                prepared.native_identity,
                prepared.accept_languages.take().map(Arc::from),
            ),
        );
        if let (true, Some(country)) = (spawned, proxy_country) {
            browser.adopt_country(&country)?;
        } else if geo_align {
            browser.align_geo().await;
        }
        if spawned && browser.setup.config.ignore_cert_errors {
            // Popups load before eoka reaches their session, and service
            // workers are on none. A Chrome that others use is left alone.
            crate::cdp::connection::ignore_cert_errors_everywhere(browser.connection.transport())
                .await?;
        }
        if spawned {
            browser.set_up_new_targets().await?;
        }
        Ok(browser)
    }

    /// Give shared workers and popups their context's identity as they
    /// start (see `set_up_shared_workers`). Plain browsers set up nothing.
    async fn set_up_new_targets(&self) -> Result<()> {
        let Some(children) = &self.setup.children else {
            return Ok(());
        };
        let contexts = Arc::clone(&self.contexts);
        crate::cdp::connection::set_up_shared_workers(
            self.connection.transport(),
            Arc::clone(children),
            (
                Arc::new(move |context: &str| {
                    contexts
                        .lock_unpoisoned()
                        .get(context)
                        .and_then(|setup| setup.children.clone())
                }),
                Arc::clone(&self.client_contexts),
            ),
            Arc::clone(&self.popups),
        )
        .await
    }

    /// Finish a launch or connect: log the Chrome version and build the
    /// session setup for `fingerprint` (none without one).
    fn from_connection(
        connection: Connection,
        version: &crate::cdp::types::BrowserGetVersionResult,
        config: Arc<BrowserConfig>,
        mut fingerprint: Option<Fingerprint>,
        reused: bool,
        (native_identity, native_languages): (bool, Option<Arc<[String]>>),
    ) -> Self {
        tracing::info!("Connected to Chrome: {}", version.product);
        // An identity that follows the installed Chrome claims the version
        // actually running, also when it could not be read before launch.
        if let (Some(fp), Some(stealth)) = (fingerprint.as_mut(), config.stealth()) {
            if stealth.user_agent.is_none() {
                if let Some(running) = version
                    .product
                    .rsplit('/')
                    .next()
                    .filter(|v| Fingerprint::native_chrome_user_agent(v).is_some())
                {
                    fp.follow_chrome_version(running);
                }
            }
        }
        let route = ProxyRoute::Browser(config.proxy_credentials());
        Self {
            connection,
            download_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            reused,
            setup: SessionSetup::build(
                config,
                fingerprint,
                route,
                None,
                (native_identity, native_languages),
            ),
            contexts: Arc::default(),
            popups: Arc::default(),
            client_contexts: Arc::default(),
            shells: shells::Shells::default(),
        }
    }

    /// Take timezone, languages and geolocation from `country` (the
    /// configured proxy's).
    fn adopt_country(&mut self, country: &str) -> Result<()> {
        let identity = context::country_identity(country)?;
        let route = ProxyRoute::Browser(self.setup.config.proxy_credentials());
        self.setup = self.setup.for_context(route, Some(identity));
        Ok(())
    }

    /// Align timezone and languages with the browser's apparent public IP.
    /// Lookup failure preserves the current fingerprint.
    async fn align_geo(&mut self) {
        match geo::lookup(&self.connection, &self.setup, None).await {
            Ok(geo) => {
                if let Some(fp) = &self.setup.fingerprint {
                    let defaults = geo::country_defaults(&geo.country);
                    let identity = context::Identity {
                        timezone: geo.timezone.unwrap_or_else(|| fp.timezone.clone()),
                        languages: geo::languages_for_country(&geo.country),
                        geolocation: geo
                            .geolocation
                            .or(defaults.map(|(_, geolocation)| geolocation)),
                    };
                    let route = ProxyRoute::Browser(self.setup.config.proxy_credentials());
                    self.setup = self.setup.for_context(route, Some(identity));
                }
                tracing::info!(
                    "Geo-aligned languages/timezone (IP country {})",
                    geo.country
                );
            }
            Err(error) => {
                tracing::warn!(
                    "Geo alignment failed, keeping the default timezone: {}",
                    error
                );
            }
        }
    }

    async fn connect_configured(
        endpoint: Endpoint,
        config: BrowserConfig,
        known_languages: Option<Vec<String>>,
    ) -> Result<Self> {
        let ws_url = match endpoint {
            Endpoint::Port(port) => discover_browser_ws(port).await?,
            Endpoint::WebSocket(url) => url,
        };
        if let Some(user_agent) = config.stealth().and_then(|s| s.user_agent.as_deref()) {
            crate::stealth::fingerprint::check_user_agent(user_agent)?;
        }
        let config = Arc::new(config);
        let connection = Connection::new(connect_transport(&ws_url, &config).await?);
        // Without a configured agent, the identity follows the Chrome being
        // driven: its own user agent names the platform it really runs on.
        let known_languages = known_languages.filter(|list| !list.is_empty());
        let languages = async {
            match known_languages {
                _ if config.stealth().is_none() => (None, None),
                Some(languages) => (Some(languages.into()), None),
                None => running_languages(connection.transport()).await,
            }
        };
        // Asked together, so a remote Chrome costs fewer round trips.
        let (version, (native_languages, probe)) = join(connection.version(), languages).await;
        let version = version?;
        let running_user_agent = config
            .stealth()
            .filter(|stealth| stealth.user_agent.is_none())
            .map(|_| version.user_agent.replace("HeadlessChrome/", "Chrome/"))
            .filter(|agent| agent.contains("Chrome/"));
        // Skip the evasion script and fingerprint for plain sessions. The
        // identity takes the running Chrome's languages: overriding them
        // moves `Accept-Language` out of Chrome's header order.
        let fingerprint = config.stealth().map(|stealth| {
            let mut fingerprint = Fingerprint::resolve(
                stealth
                    .user_agent
                    .as_deref()
                    .or(running_user_agent.as_deref()),
                stealth.timezone.fixed(),
            );
            if let Some(languages) = &native_languages {
                fingerprint.languages = languages.to_vec();
            }
            fingerprint
        });
        let geo_align = config
            .stealth()
            .is_some_and(|stealth| stealth.timezone == crate::Timezone::GeoAligned);
        let mut browser = Self::from_connection(
            connection,
            &version,
            config,
            fingerprint,
            true,
            (false, native_languages),
        );
        // Polled first, so it is sent first: no later command finds the tab.
        let transport = Arc::clone(browser.connection.transport());
        let set_up = async {
            if geo_align {
                browser.align_geo().await;
            }
            browser.set_up_new_targets().await
        };
        join(close_probe(&transport, probe), set_up).await.1?;
        Ok(browser)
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
            discard_target(&self.connection, page.target_id().as_str()).await;
            return Err(error);
        }
        page.forget_blank_entry().await;
        Ok(page)
    }

    /// Create a new page without navigation (at about:blank). When setup
    /// fails, the new tab is closed before the error is returned.
    pub async fn new_blank_page(&self) -> Result<Page> {
        open_blank_page(&self.connection, &self.setup, None).await
    }

    /// Send a request through Chrome's own network stack without opening a
    /// page of the site: TLS, HTTP/2 and headers are this Chrome's, and the
    /// browser's cookies go with it (responses set them too).
    ///
    /// The request leaves from a hidden tab at the origin of
    /// [`FetchRequest::referrer`](crate::FetchRequest::referrer), or of the
    /// URL itself: a document eoka serves to that tab, so the site sees no
    /// page load and nothing renders. The first request to an origin opens
    /// its tab; later ones reuse it while it is among the 16 origins used last
    /// (up to 64 when requests keep returning to more).
    /// These tabs are not in [`tabs`](Self::tabs).
    /// The request is otherwise as [`Page::fetch`] sends it, including its
    /// limits and CORS when the referrer's origin differs from the URL's.
    /// `url` must be an absolute `http(s)` URL.
    ///
    /// ```no_run
    /// # async fn demo(browser: &eoka::Browser) -> eoka::Result<()> {
    /// let mut request = eoka::FetchRequest::get("https://api.example.com/v1/items?page=2");
    /// request.referrer = Some("https://www.example.com/items".into());
    /// let response = browser.fetch(&request).await?;
    /// println!("{} {}", response.status, response.body);
    /// # Ok(()) }
    /// ```
    pub async fn fetch(&self, request: &crate::FetchRequest) -> Result<crate::FetchResponse> {
        self.shells
            .fetch(&self.connection, &self.setup, None, request)
            .await
    }

    /// Create an isolated [`BrowserContext`] in this browser: its own
    /// cookies, storage and cache, like a separate profile, but opened in
    /// about 0.1s and without another Chrome process. Await the returned
    /// [`NewContext`] as is to share the browser's identity and proxy, or
    /// give the context its own proxy and geo identity first.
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
    ///
    /// A context in Tokyo through its own proxy:
    ///
    /// ```no_run
    /// # #[tokio::main] async fn main() -> eoka::Result<()> {
    /// // WebRTC stays behind proxies browser-wide, as context proxies need.
    /// let browser = eoka::Browser::launch_with(|config| {
    ///     config.launch.extra_args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
    /// })
    /// .await?;
    /// let proxy = eoka::Proxy::parse("http://user:pass@198.51.100.4:8080")?.with_country("JP");
    /// let tokyo = browser.new_context().proxy(proxy).await?;
    /// assert_eq!(tokyo.timezone(), Some("Asia/Tokyo"));
    /// # Ok(()) }
    /// ```
    pub fn new_context(&self) -> NewContext<'_> {
        NewContext::new(self)
    }

    fn page_setups(&self) -> PageSetups {
        PageSetups {
            browser: self.setup.clone(),
            contexts: Arc::clone(&self.contexts),
            popups: Arc::clone(&self.popups),
        }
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
        let targets = self.shells.other_targets(&self.connection).await?;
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
    ///
    /// The page gets the identity of the [`BrowserContext`] it belongs to.
    pub async fn attach_page(&self, target_id: &TargetId) -> Result<Page> {
        let id = target_id.as_str();
        let info = self
            .connection
            .transport()
            .target_info(id)
            .await
            .map_err(|error| no_such_tab(error, target_id))?;
        let (setup, preset) = self.page_setups().for_target(&info["targetInfo"]);
        let session = setup.attach(&self.connection, id, false, preset).await?;
        Ok(Page::new(session, Arc::clone(&setup.config)))
    }

    /// Activate (focus) a tab by target ID
    pub async fn activate_tab(&self, target_id: &TargetId) -> Result<()> {
        self.connection
            .activate_target(target_id.as_str())
            .await
            .map_err(|error| no_such_tab(error, target_id))
    }

    /// Close a specific tab by target ID
    pub async fn close_tab(&self, target_id: &TargetId) -> Result<()> {
        self.connection
            .close_target(target_id.as_str())
            .await
            .map_err(|error| no_such_tab(error, target_id))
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
            self.disconnect().await
        } else {
            let profile = &self.setup.config.launch.profile;
            let durable = profile.user_data_dir().is_some();
            self.connection.close(durable).await
        }
    }

    /// Drop the WebSocket without sending `Browser.close`. Use this when
    /// connected to a user-owned browser to disconnect without killing it.
    pub async fn disconnect(self) -> Result<()> {
        self.shells.close(&self.connection).await;
        self.connection.disconnect().await
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !self.owns_process() && !self.connection.transport().is_closed() {
            let (shells, connection) = (self.shells.clone(), self.connection.clone());
            crate::util::spawn_detached(async move { shells.close(&connection).await });
        }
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

/// A tab command for a target Chrome does not know is `target_closed`: the
/// tab was closed or the id never named one. Chrome said so only in text.
fn no_such_tab(error: crate::Error, target_id: &TargetId) -> crate::Error {
    if !crate::error::classify::is(&error, crate::error::classify::CdpFailure::SessionGone) {
        return error;
    }
    // The code that makes it `target_closed`; Chrome's own was "invalid params".
    crate::Error::cdp_parts(
        None,
        Some(crate::error::SESSION_NOT_FOUND),
        format!(
            "no tab {target_id}: it was closed or never existed; Browser::tabs lists the open ones"
        ),
    )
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
        let fp = Fingerprint::random("156.0.8078.80");
        let override_payload = ua_override_for(&fp, None);
        let accept_language = override_payload.accept_language.unwrap();
        assert_eq!(accept_language, fp.languages.join(","));
        assert!(!accept_language.contains(";q="), "{accept_language}");
    }

    // Chrome reports `uaFullVersion` only from the override's `fullVersion`;
    // left out, pages read an empty string where real Chrome has its version.
    #[test]
    fn ua_override_carries_the_full_version() {
        let fp = Fingerprint::random("156.0.8078.80");
        let metadata = ua_override_for(&fp, None).user_agent_metadata.unwrap();
        assert_eq!(metadata.full_version, "156.0.8078.80");
    }

    // Chrome sends the overridden header right after User-Agent; its own
    // `--accept-lang` header comes last, as a real browser's does. So the
    // override names languages only when they differ from the launch's.
    #[test]
    fn accept_language_is_left_to_chrome_when_it_already_sends_it() {
        let fp = Fingerprint::random("156.0.8078.80");
        assert_eq!(
            ua_override_for(&fp, Some(&fp.languages)).accept_language,
            None
        );
        let other = vec!["de-DE".to_string(), "de".to_string()];
        assert_eq!(
            ua_override_for(&fp, Some(&other)).accept_language,
            Some(fp.languages.join(","))
        );
    }
}
