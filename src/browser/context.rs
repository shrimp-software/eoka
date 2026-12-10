//! Isolated browser contexts: separate cookies, storage and cache inside
//! one Chrome, each optionally with its own proxy and geo identity.

use std::future::{Future, IntoFuture};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::geo::{self, Geolocation};
use super::{discard_target, open_blank_page, Browser, ContextSetups, ProxyRoute, SessionSetup};
use crate::cdp::Connection;
use crate::error::{Error, ErrorCode, Result};
use crate::page::Page;
use crate::util::LockExt;
use crate::{BrowserContextId, Proxy};

/// A context's timezone, languages and geolocation, replacing the browser's.
#[derive(Debug, Clone)]
pub(super) struct Identity {
    pub(super) timezone: String,
    pub(super) languages: Vec<String>,
    pub(super) geolocation: Option<Geolocation>,
}

/// A new [`BrowserContext`], created when awaited. Built by
/// [`Browser::new_context`].
///
/// With nothing set, the context shares the browser's identity and proxy.
/// [`proxy`](Self::proxy) sends its traffic through another proxy, and a
/// stealth browser then matches the context's timezone, `Intl` locale,
/// `navigator.languages`, `Accept-Language` and geolocation to where that
/// proxy exits: from [`Proxy::country`] (or [`country`](Self::country)) when
/// known, else by looking up the context's exit IP through the proxy (one
/// request to ipwho.is, falling back to Cloudflare's trace). Explicit
/// [`timezone`](Self::timezone), [`languages`](Self::languages) and
/// [`geolocation`](Self::geolocation) override what was derived.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// // WebRTC stays behind proxies browser-wide, as context proxies need.
/// let browser = eoka::Browser::launch_with(|config| {
///     config.launch.extra_args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
/// })
/// .await?;
/// let pool = eoka::ProxyPool::parse(
///     "http://user:pass@203.0.113.7:8080 DE\nhttp://user:pass@198.51.100.4:8080 JP",
/// )?;
/// let berlin = browser.new_context().proxy(pool.sticky("alice")?).await?;
/// let page = berlin.new_page("https://example.com").await?;
/// # drop(page);
/// # Ok(()) }
/// ```
#[must_use = "a context is created only when awaited"]
pub struct NewContext<'a> {
    browser: &'a Browser,
    proxy: Option<Proxy>,
    proxy_bypass: Option<String>,
    country: Option<String>,
    timezone: Option<String>,
    languages: Option<Vec<String>>,
    geolocation: Option<Geolocation>,
    lookup: bool,
}

impl std::fmt::Debug for NewContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewContext")
            .field("proxy", &self.proxy)
            .field("proxy_bypass", &self.proxy_bypass)
            .field("country", &self.country)
            .field("timezone", &self.timezone)
            .field("languages", &self.languages)
            .field("geolocation", &self.geolocation)
            .field("lookup", &self.lookup)
            .finish_non_exhaustive()
    }
}

impl<'a> NewContext<'a> {
    pub(super) fn new(browser: &'a Browser) -> Self {
        Self {
            browser,
            proxy: None,
            proxy_bypass: None,
            country: None,
            timezone: None,
            languages: None,
            geolocation: None,
            lookup: true,
        }
    }

    /// Send this context's traffic through `proxy` instead of the browser's,
    /// answering its `Proxy` auth challenges with its own credentials.
    pub fn proxy(mut self, proxy: Proxy) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Hosts that skip the context's proxy, in Chrome's `--proxy-bypass-list`
    /// syntax (`"*.internal;10.0.0.0/8"`). Chrome always bypasses loopback
    /// unless the list holds `<-loopback>`.
    pub fn proxy_bypass(mut self, list: impl Into<String>) -> Self {
        self.proxy_bypass = Some(list.into());
        self
    }

    /// Match the timezone, languages and geolocation to this two-letter
    /// country without an IP lookup (overrides [`Proxy::country`]).
    pub fn country(mut self, country: impl Into<String>) -> Self {
        self.country = Some(country.into().to_ascii_uppercase());
        self
    }

    /// IANA timezone such as `Europe/Berlin`.
    pub fn timezone(mut self, timezone: impl Into<String>) -> Self {
        self.timezone = Some(timezone.into());
        self
    }

    /// `navigator.languages`, most preferred first; also `Accept-Language`
    /// and the `Intl` locale (the first).
    pub fn languages<I, S>(mut self, languages: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.languages = Some(languages.into_iter().map(Into::into).collect());
        self
    }

    /// Coordinates `navigator.geolocation` reports once a page is granted the
    /// permission.
    pub fn geolocation(mut self, geolocation: Geolocation) -> Self {
        self.geolocation = Some(geolocation);
        self
    }

    /// Whether a proxy without a known country is located by looking up its
    /// exit IP (default true). Without the lookup such a context keeps the
    /// browser's timezone and languages, which then disagree with its IP.
    pub fn lookup_geo(mut self, lookup: bool) -> Self {
        self.lookup = lookup;
        self
    }

    fn sets_identity(&self) -> bool {
        self.country.is_some()
            || self.timezone.is_some()
            || self.languages.is_some()
            || self.geolocation.is_some()
    }

    fn validate(&self) -> Result<()> {
        let invalid = |message: &str| Err(Error::coded(ErrorCode::InvalidArgument, message));
        if self.sets_identity() && self.browser.setup.config.is_plain() {
            return invalid("A plain browser has no identity to change; set only a proxy");
        }
        if let Some(country) = self.country.as_deref() {
            if geo::country_defaults(country).is_none() {
                return Err(unknown_country(country));
            }
        }
        if self.languages.as_ref().is_some_and(|languages| {
            languages.is_empty() || languages.iter().any(|language| language.trim().is_empty())
        }) {
            return invalid("Context languages must be a non-empty list of language tags");
        }
        if self
            .timezone
            .as_ref()
            .is_some_and(|timezone| timezone.trim().is_empty())
        {
            return invalid("Context timezone must be an IANA name such as Europe/Berlin");
        }
        if self
            .geolocation
            .is_some_and(|geolocation| !geolocation.is_valid())
        {
            return invalid("Geolocation needs latitude -90..=90, longitude -180..=180 and a non-negative accuracy");
        }
        if let Some(proxy) = &self.proxy {
            if proxy.server.trim().is_empty() {
                return invalid("Context proxy server is empty");
            }
            // WebRTC's IP policy is browser-wide: without it, a page in this
            // context sends UDP from the host, and STUN or any peer learns
            // the host's IP behind the context's proxy. A Chrome eoka did not
            // launch keeps its own flags, which eoka cannot see.
            if !self.browser.reused
                && !super::launch::webrtc_proxied_only(&self.browser.setup.config)
            {
                return invalid(
                    "A context proxy needs WebRTC kept behind proxies, or pages leak the host IP over UDP: launch with `config.proxy`, or add `--webrtc-ip-handling-policy=disable_non_proxied_udp` to `LaunchOptions::extra_args`",
                );
            }
        }
        Ok(())
    }

    async fn create(self) -> Result<BrowserContext> {
        self.validate()?;
        let browser = self.browser;
        let connection = &browser.connection;
        let id: BrowserContextId = connection
            .create_browser_context(
                self.proxy.as_ref().map(|proxy| proxy.server.as_str()),
                self.proxy_bypass.as_deref(),
            )
            .await?
            .into();
        let route = match &self.proxy {
            Some(proxy) => ProxyRoute::Own(proxy.credentials()),
            None => ProxyRoute::Browser(browser.setup.config.proxy_credentials()),
        };
        let base = browser.setup.for_context(route.clone(), None);
        let worker_setups = Arc::clone(&browser.contexts);
        // Registered at once, so the browser resumes the geo lookup's page.
        worker_setups
            .lock_unpoisoned()
            .insert(id.as_str().to_owned(), base.clone());
        // Disposed if this future is dropped before the context is handed
        // over (a caller's timeout during the geo lookup).
        let mut pending = PendingContext {
            connection,
            setups: &browser.contexts,
            id: Some(id.as_str().to_owned()),
        };
        let identity = match self.identity(&base, &id).await {
            Ok(identity) => identity,
            Err(error) => {
                pending.id = None;
                worker_setups.lock_unpoisoned().remove(id.as_str());
                if let Err(dispose) = connection.dispose_browser_context(id.as_str()).await {
                    tracing::debug!("Failed to dispose context {id} after setup failed: {dispose}");
                }
                return Err(error);
            }
        };
        pending.id = None;
        let setup = match identity {
            Some(identity) => browser.setup.for_context(route, Some(identity)),
            None => base,
        };
        worker_setups
            .lock_unpoisoned()
            .insert(id.as_str().to_owned(), setup.clone());
        Ok(BrowserContext {
            id,
            connection: connection.clone(),
            setup,
            proxy: self.proxy,
            worker_setups,
            download_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            disposed: AtomicBool::new(false),
            shells: super::shells::Shells::default(),
        })
    }

    /// The context's own identity, or `None` to keep the browser's.
    async fn identity(
        &self,
        base: &SessionSetup,
        id: &BrowserContextId,
    ) -> Result<Option<Identity>> {
        let Some(fp) = base.fingerprint.as_ref() else {
            return Ok(None);
        };
        let country = self
            .country
            .clone()
            .or_else(|| self.proxy.as_ref().and_then(|proxy| proxy.country.clone()));
        let explicit = self.timezone.is_some() && self.languages.is_some();
        let mut derived: Option<Identity> = match country {
            Some(country) => Some(country_identity(&country)?),
            None if self.proxy.is_some() && self.lookup && !explicit => {
                Some(self.look_up(base, id).await?)
            }
            None => None,
        };
        if derived.is_none() && !self.sets_identity() {
            return Ok(None);
        }
        let identity = derived.get_or_insert_with(|| Identity {
            timezone: fp.timezone.clone(),
            languages: fp.languages.clone(),
            geolocation: base.geolocation,
        });
        if let Some(timezone) = &self.timezone {
            identity.timezone.clone_from(timezone);
        }
        if let Some(languages) = &self.languages {
            identity.languages.clone_from(languages);
        }
        if let Some(geolocation) = self.geolocation {
            identity.geolocation = Some(geolocation);
        }
        Ok(derived)
    }

    /// Locate the context's exit IP with a page that has the context's proxy.
    async fn look_up(&self, base: &SessionSetup, id: &BrowserContextId) -> Result<Identity> {
        let connection = &self.browser.connection;
        let page = open_blank_page(connection, base, Some(id.as_str())).await?;
        let lookup = geo::lookup(&page).await;
        discard_target(connection, page.target_id().as_str()).await;
        let info = lookup.map_err(|error| {
            Error::coded(
                ErrorCode::ProxyUnavailable,
                format!(
                    "Could not locate the context's proxy exit: {}",
                    error.message()
                ),
            )
        })?;
        let defaults = geo::country_defaults(&info.country);
        let timezone = info
            .timezone
            .or_else(|| defaults.map(|(timezone, _)| timezone.to_owned()))
            .ok_or_else(|| unknown_country(&info.country))?;
        tracing::info!("Context proxy exits in {} ({timezone})", info.country);
        Ok(Identity {
            timezone,
            languages: geo::languages_for_country(&info.country),
            geolocation: info
                .geolocation
                .or(defaults.map(|(_, geolocation)| geolocation)),
        })
    }
}

/// A created context not yet handed over; dropping it while it holds the id
/// disposes of the context in the background.
struct PendingContext<'c> {
    connection: &'c Connection,
    setups: &'c ContextSetups,
    id: Option<String>,
}

impl Drop for PendingContext<'_> {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else {
            return;
        };
        self.setups.lock_unpoisoned().remove(&id);
        if self.connection.transport().is_closed() {
            return;
        }
        let connection = self.connection.clone();
        crate::util::spawn_detached(async move {
            if let Err(error) = connection.dispose_browser_context(&id).await {
                tracing::debug!("Failed to dispose abandoned browser context {id}: {error}");
            }
        });
    }
}

impl<'a> IntoFuture for NewContext<'a> {
    type Output = Result<BrowserContext>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<BrowserContext>> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.create())
    }
}

/// A country's identity from the built-in table.
pub(super) fn country_identity(country: &str) -> Result<Identity> {
    let (timezone, geolocation) =
        geo::country_defaults(country).ok_or_else(|| unknown_country(country))?;
    Ok(Identity {
        timezone: timezone.to_owned(),
        languages: geo::languages_for_country(country),
        geolocation: Some(geolocation),
    })
}

fn unknown_country(country: &str) -> Error {
    Error::coded(
        ErrorCode::InvalidArgument,
        format!(
            "No timezone known for country {country:?}; set the context's timezone and languages explicitly"
        ),
    )
}

/// An isolated browser context, created by [`Browser::new_context`]
/// (Chrome's `Target.createBrowserContext`).
///
/// Its pages share nothing stored with the browser's other pages or other
/// contexts: cookies, `localStorage`, `IndexedDB`, cache and service workers
/// are its own, and are discarded when the context closes. They share the
/// browser's identity (fingerprint, user agent, timezone, proxy) and its
/// Chrome process, so many agents can run side by side for the memory of
/// one browser plus a renderer each.
///
/// A context is held in memory, like an incognito window, but pages cannot
/// tell: probes on Chrome 158 found the same storage quota, `IndexedDB`,
/// service workers and third-party cookie behaviour as the default context.
///
/// [`close`](Self::close) disposes of the context and closes its pages;
/// dropping it without closing disposes of it in the background.
/// Its downloads are watched with [`watch_downloads`](Self::watch_downloads).
///
/// [`Browser::new_context`]: crate::Browser::new_context
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let browser = eoka::Browser::launch().await?;
/// let context = browser.new_context().await?;
/// let page = context.new_page("data:text/html,<p>isolated cookies</p>").await?;
/// # drop(page);
/// context.close().await?; // its pages close, its storage is discarded
/// browser.close().await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Dropping an open context schedules `Target.disposeBrowserContext` on a
/// background task (needs a Tokio runtime; failures are logged at debug level),
/// which closes its pages. Nothing is sent once the browser's connection has
/// closed. Use [`close`](Self::close) to learn whether disposal succeeded.
pub struct BrowserContext {
    id: BrowserContextId,
    connection: Connection,
    setup: SessionSetup,
    proxy: Option<Proxy>,
    /// The browser's per-context setups; this context's entry is removed
    /// when it is disposed.
    worker_setups: ContextSetups,
    download_slot: Arc<tokio::sync::Semaphore>,
    disposed: AtomicBool,
    /// Hidden pages [`fetch`](Self::fetch) sends requests from.
    shells: super::shells::Shells,
}

impl BrowserContext {
    /// Chrome's id for this context (`browserContextId`).
    pub fn id(&self) -> &BrowserContextId {
        &self.id
    }

    /// The context's own proxy, if it has one (`None`: the browser's).
    pub fn proxy(&self) -> Option<&Proxy> {
        self.proxy.as_ref()
    }

    /// The IANA timezone its pages report (`None` for a plain browser).
    pub fn timezone(&self) -> Option<&str> {
        self.setup
            .fingerprint
            .as_ref()
            .map(|fp| fp.timezone.as_str())
    }

    /// The `navigator.languages` its pages report (empty for a plain browser).
    pub fn languages(&self) -> &[String] {
        self.setup
            .fingerprint
            .as_ref()
            .map_or(&[], |fp| fp.languages.as_slice())
    }

    /// The coordinates its pages report to `navigator.geolocation`, if set.
    pub fn geolocation(&self) -> Option<Geolocation> {
        self.setup.geolocation
    }

    /// Create a page in this context and navigate to `url`, verified as
    /// [`Page::goto`] is. When setup or navigation fails, the new tab is
    /// closed before the error is returned.
    pub async fn new_page(&self, url: &str) -> Result<Page> {
        let page = self.new_blank_page().await?;
        if let Err(error) = page.goto(url).await {
            discard_target(&self.connection, page.target_id().as_str()).await;
            return Err(error);
        }
        page.forget_blank_entry().await;
        Ok(page)
    }

    /// Create a page in this context without navigation (at about:blank).
    pub async fn new_blank_page(&self) -> Result<Page> {
        open_blank_page(&self.connection, &self.setup, Some(self.id.as_str())).await
    }

    /// [`Browser::fetch`](crate::Browser::fetch) with this context's
    /// cookies, proxy and identity.
    pub async fn fetch(&self, request: &crate::FetchRequest) -> Result<crate::FetchResponse> {
        self.shells
            .fetch(
                &self.connection,
                &self.setup,
                Some(self.id.as_str()),
                request,
            )
            .await
    }

    /// The context's open tabs, as [`Browser::tabs`] lists the browser's.
    ///
    /// [`Browser::tabs`]: crate::Browser::tabs
    pub async fn tabs(&self) -> Result<Vec<crate::TabInfo>> {
        let targets = self.connection.get_targets().await?;
        Ok(targets
            .into_iter()
            .filter(|t| {
                t.r#type == "page"
                    && t.browser_context_id.as_deref() == Some(self.id.as_str())
                    && !self.shells.contains(&t.target_id)
            })
            .map(|t| crate::TabInfo {
                id: t.target_id.into(),
                title: t.title,
                url: t.url,
            })
            .collect())
    }

    /// Reserve this context's download settings and subscribe before
    /// triggering a download, as [`Browser::watch_downloads`] does for the
    /// default context. Works on a connected browser too: the settings are
    /// the context's own. The directory must already exist.
    ///
    /// [`Browser::watch_downloads`]: crate::Browser::watch_downloads
    pub async fn watch_downloads(&self, directory: &Path) -> Result<crate::DownloadWatch> {
        crate::DownloadWatch::begin(
            self.connection.transport().clone(),
            Arc::clone(&self.download_slot),
            Some(self.id.as_str().to_owned()),
            directory,
        )
        .await
    }

    /// Dispose of the context: its pages close and its storage is discarded.
    pub async fn close(self) -> Result<()> {
        self.disposed.store(true, Ordering::Release);
        self.worker_setups
            .lock_unpoisoned()
            .remove(self.id.as_str());
        self.connection
            .dispose_browser_context(self.id.as_str())
            .await
    }
}

impl std::fmt::Debug for BrowserContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserContext")
            .field("id", &self.id)
            .field("proxy", &self.proxy)
            .field("timezone", &self.timezone())
            .finish_non_exhaustive()
    }
}

impl Drop for BrowserContext {
    fn drop(&mut self) {
        self.worker_setups
            .lock_unpoisoned()
            .remove(self.id.as_str());
        if self.disposed.load(Ordering::Acquire) || self.connection.transport().is_closed() {
            return;
        }
        let connection = self.connection.clone();
        let id = std::mem::replace(&mut self.id, String::new().into()).into_string();
        crate::util::spawn_detached(async move {
            if let Err(error) = connection.dispose_browser_context(&id).await {
                tracing::debug!("Failed to dispose dropped browser context {id}: {error}");
            }
        });
    }
}
