use std::collections::HashMap;

use super::Page;
use crate::error::{Error, Result};
use crate::session::{BrowserState, SessionCookie};

fn session_cookie(c: crate::cdp::types::Cookie) -> SessionCookie {
    SessionCookie {
        name: c.name,
        value: c.value,
        domain: c.domain,
        path: c.path,
        secure: c.secure,
        http_only: c.http_only,
        same_site: c.same_site,
        // Session cookies have no meaningful expiry.
        expires: if c.session { None } else { Some(c.expires) },
        partition_key: c
            .partition_key
            .map(|key| crate::session::CookiePartitionKey {
                top_level_site: key.top_level_site,
                has_cross_site_ancestor: key.has_cross_site_ancestor,
            }),
    }
}

/// Writes storage only when the page is on the saved URL's (non-opaque) origin.
/// Entries come as pairs: an object literal has no room for a `__proto__` key.
const RESTORE_STORAGE: &str = "(url, local, session, replace) => {
    const saved = new URL(url, location.href).origin;
    const actual = location.origin;
    if (saved === 'null' || saved !== actual) return { written: false, saved, actual };
    if (replace) { localStorage.clear(); sessionStorage.clear(); }
    for (const [key, value] of local) localStorage.setItem(key, value);
    for (const [key, value] of session) sessionStorage.setItem(key, value);
    return { written: true, saved, actual };
}";

/// A script in eoka's own world of each document the page loads, which has it
/// write storage before the page's scripts run. Removed when dropped.
struct StorageScript {
    session: crate::cdp::Session,
    identifier: Option<String>,
    /// What the script leaves in its world, so that no other one's counts.
    mark: String,
}

impl StorageScript {
    async fn install(session: &crate::cdp::Session, restore: &str) -> Result<Self> {
        let mark = format!("restored{:x}", fastrand::u64(..));
        // Without its mark the caller writes storage itself, and reports why not.
        let source = format!(
            "if (window === window.top) {{ try {{ globalThis.{mark} = ({restore}).written; }} catch {{}} }}"
        );
        let mut script = Self {
            session: session.clone(),
            identifier: None,
            mark,
        };
        script.identifier = Some(session.add_document_script(&source).await?);
        Ok(script)
    }

    /// Whether the script wrote storage in the current document.
    async fn has_run(&self) -> bool {
        let frame = self.session.target_id().as_str();
        let Ok(world) = self.session.create_isolated_world(frame).await else {
            return false;
        };
        let mark = format!("globalThis.{} === true", self.mark);
        self.session
            .evaluate(&mark, Some(world), false)
            .await
            .is_ok_and(|reply| reply.result.value == Some(true.into()))
    }

    async fn remove(mut self) -> Result<()> {
        match self.identifier.take() {
            Some(identifier) => self.session.remove_document_script(&identifier).await,
            None => Ok(()),
        }
    }
}

impl Drop for StorageScript {
    fn drop(&mut self) {
        if let Some(identifier) = self.identifier.take() {
            let session = self.session.clone();
            crate::util::spawn_detached(async move {
                if let Err(error) = session.remove_document_script(&identifier).await {
                    tracing::debug!(%error, "The script that restores storage stays");
                }
            });
        }
    }
}

#[derive(serde::Deserialize)]
struct StorageRestore {
    written: bool,
    saved: String,
    actual: String,
}

impl Page {
    /// Resolve the current page URL for cookie operations.
    /// Returns None for about:blank (Chrome silently rejects cookies without a URL).
    async fn cookie_url(&self) -> Result<Option<String>> {
        let url = self.url().await?;
        Ok(if url == "about:blank" {
            None
        } else {
            Some(url)
        })
    }

    /// Get the cookies that apply to the current page URL, including `HttpOnly` ones.
    /// Use [`all_cookies`](Self::all_cookies) for every site in the browser context.
    pub async fn cookies(&self) -> Result<Vec<SessionCookie>> {
        let cookies = self.session.get_cookies().await?;
        Ok(cookies.into_iter().map(session_cookie).collect())
    }

    /// Get every cookie in the browser context, for all sites, including `HttpOnly` ones.
    pub async fn all_cookies(&self) -> Result<Vec<SessionCookie>> {
        let cookies = self.session.get_all_cookies().await?;
        Ok(cookies.into_iter().map(session_cookie).collect())
    }

    /// Delete a cookie
    pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
        let url = self.cookie_url().await?;
        self.session
            .delete_cookies(name, url.as_deref(), domain)
            .await
    }

    /// Clear all browser cookies for this context.
    pub async fn clear_all_cookies(&self) -> Result<()> {
        self.session.clear_all_cookies().await
    }

    /// Set cookies, such as ones saved from [`all_cookies`](Self::all_cookies)
    /// or built with [`SessionCookie::new`].
    ///
    /// A `domain` without a leading dot stays host-only, and partitioned
    /// (CHIPS) cookies keep their partition. An empty `domain` scopes the
    /// cookie to the current page's URL (host-only), which fails with
    /// `invalid_argument` on `about:blank`.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// use eoka::SessionCookie;
    ///
    /// let saved = page.all_cookies().await?;
    /// page.set_cookies(saved).await?;
    /// page.set_cookies([SessionCookie::new("theme", "dark", "")]).await?;
    /// # Ok(()) }
    /// ```
    pub async fn set_cookies(
        &self,
        cookies: impl IntoIterator<Item = SessionCookie>,
    ) -> Result<()> {
        let mut page_url = None;
        let mut cdp_cookies = Vec::new();
        for c in cookies {
            let same_site = c.same_site.as_deref().map(same_site).transpose()?;
            if same_site == Some("None") && !c.secure {
                return Err(Error::invalid_argument(format!(
                    "cookie {:?} has SameSite=None without secure; Chrome drops such a cookie, so set secure = true",
                    c.name
                )));
            }
            let (url, domain) = if c.domain.is_empty() {
                if page_url.is_none() {
                    page_url = Some(self.cookie_url().await?.ok_or_else(|| {
                        Error::invalid_argument(
                            "a cookie without a domain needs a page URL, not about:blank",
                        )
                    })?);
                }
                (page_url.clone(), None)
            } else {
                (None, Some(c.domain))
            };
            cdp_cookies.push(crate::cdp::types::NetworkSetCookie {
                name: c.name,
                value: c.value,
                url,
                domain,
                path: (!c.path.is_empty()).then_some(c.path),
                secure: Some(c.secure),
                http_only: Some(c.http_only),
                same_site: same_site.map(str::to_owned),
                expires: c.expires,
                partition_key: c
                    .partition_key
                    .map(|key| crate::cdp::types::CookiePartitionKey {
                        top_level_site: key.top_level_site,
                        has_cross_site_ancestor: key.has_cross_site_ancestor,
                    }),
            });
        }
        self.session.set_cookies(cdp_cookies).await
    }

    /// Capture cookies and origin storage needed to restore an authenticated session.
    ///
    /// Like Playwright's `storageState`, cookies cover every site in this page's
    /// browser context, so the result is a credential for all of them. This includes
    /// a browser you attached to, such as a personal Chrome. Unlike `storageState`,
    /// storage covers only the current origin, and includes `sessionStorage`.
    /// A page without storage of its own, such as `about:blank` or a `data:` URL,
    /// captures empty storage.
    pub async fn capture_state(&self) -> Result<BrowserState> {
        let cookies = self.all_cookies().await?;
        let local_storage = self.storage_entries("localStorage").await?;
        let session_storage = self.storage_entries("sessionStorage").await?;
        let user_agent = self.eval("navigator.userAgent").await?;
        let url = self.url().await?;

        Ok(BrowserState {
            cookies,
            local_storage,
            session_storage,
            user_agent,
            url,
        })
    }

    /// Restore a captured browser state and load its saved URL.
    ///
    /// Cookies are restored first, so the first request to the saved URL already
    /// carries them. This replaces the browser context's whole cookie jar, so
    /// cookies added after the capture are removed. A [`Mode::Plain`](crate::Mode::Plain)
    /// browser is never wiped, because it may be someone else's: saved cookies and storage entries are added
    /// or overwritten, and its other cookies and storage entries stay.
    ///
    /// Storage is written before the page's own scripts run, and only when the saved URL loads on its own origin. If it
    /// redirects elsewhere (to a login page, say) and there is storage to restore,
    /// this fails after restoring cookies and writes no storage.
    ///
    /// A different saved user agent is applied with matching client hints and
    /// this page's languages. Values the launch evasions installed, such as
    /// `navigator.platform`, keep the launch fingerprint; launch with the saved
    /// `user_agent` for a fully consistent identity.
    pub async fn restore_state(&self, state: &BrowserState) -> Result<()> {
        self.restore_user_agent(&state.user_agent).await?;
        if !self.config.is_plain() {
            self.clear_all_cookies().await?;
        }
        self.set_cookies(state.cookies.clone()).await?;

        let has_storage = !state.local_storage.is_empty() || !state.session_storage.is_empty();
        let replace = !self.config.is_plain();
        if !has_storage && !replace {
            return self.goto(&state.url).await.map(drop);
        }
        // Inlined as JSON literals rather than function arguments, which are
        // capped at 1 MiB; origin storage can hold several megabytes.
        let arguments = serde_json::to_string(&serde_json::json!([
            state.url,
            state.local_storage.iter().collect::<Vec<_>>(),
            state.session_storage.iter().collect::<Vec<_>>(),
            replace,
        ]))?;
        let restore = format!("({RESTORE_STORAGE})(...{arguments})");

        // Before the page's own scripts, which may otherwise act on empty
        // storage, or write what they found there back when the page reloads.
        let script = StorageScript::install(&self.session, &restore).await?;
        self.goto(&state.url).await?;
        let mut written = script.has_run().await;
        if !written && state.url.contains('#') {
            // The page may have been there: Chrome then only scrolls to the hash.
            self.act(crate::Action::reload()).await?;
            written = script.has_run().await;
        }
        script.remove().await?;
        if written {
            return Ok(());
        }

        let landed: StorageRestore = self.eval(&restore).await?;
        match landed {
            StorageRestore { written: true, .. } => self.goto(&state.url).await.map(drop),
            StorageRestore { saved, actual, .. } if has_storage => Err(Error::navigation(format!(
                "restore_state restored cookies, but the saved URL (origin {saved}) loaded on origin {actual}; storage was not written"
            ))),
            _ => Ok(()),
        }
    }

    /// The entries of `storage`, none where the document has no storage of its
    /// own (an opaque origin such as `about:blank` throws `SecurityError`).
    /// Read by key: a property of a storage named `key` or `length` is its own.
    async fn storage_entries(&self, storage: &str) -> Result<HashMap<String, String>> {
        let entries: Vec<(String, String)> = self
            .eval(&format!(
                "(() => {{ try {{ const area = {storage}; return Array.from({{ length: area.length }}, (_, index) => [area.key(index), area.getItem(area.key(index))]); }} catch (e) {{ if (e instanceof DOMException && e.name === 'SecurityError') return []; throw e; }} }})()"
            ))
            .await?;
        Ok(entries.into_iter().collect())
    }

    /// Apply a saved user agent without discarding client-hint metadata.
    async fn restore_user_agent(&self, user_agent: &str) -> Result<()> {
        let current: String = self.eval("navigator.userAgent").await?;
        if current == user_agent || user_agent.is_empty() {
            return Ok(());
        }
        let languages: Vec<String> = self.eval("Array.from(navigator.languages)").await?;
        let mut fingerprint = crate::stealth::Fingerprint::resolve(Some(user_agent), None);
        if !languages.is_empty() {
            fingerprint.languages = languages;
        }
        self.session
            .set_user_agent_full(crate::browser::ua_override_for(&fingerprint, None))
            .await
    }

    /// Set extra HTTP headers sent with every subsequent request from this page.
    ///
    /// An empty map clears them, and also retries a failed cleanup of a
    /// navigation's temporary headers ([`ActionCall::headers`](crate::ActionCall::headers))
    /// on its original CDP session, which recovers the target.
    pub async fn set_extra_headers(&self, headers: HashMap<String, String>) -> Result<()> {
        crate::action::validate_headers(&headers)?;
        if headers.is_empty() {
            self.session.clear_extra_headers().await
        } else {
            self.session.set_extra_headers(headers).await
        }
    }

    /// Start recording this page's requests and responses. Subscribe before
    /// triggering the traffic you want; see [`RequestCapture`](crate::network::RequestCapture).
    ///
    /// Enables the CDP Network domain on this page (which advanced anti-bot
    /// scripts may be able to detect). For how long after the capture stops, see
    /// [`RequestCapture`](crate::network::RequestCapture).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let capture = page.capture_requests(eoka::RequestCaptureOptions::default()).await?;
    /// page.goto("https://example.com").await?;
    /// for request in capture.requests() {
    ///     println!("{} {} {:?}", request.method, request.url, request.status);
    /// }
    /// capture.stop().await;
    /// # Ok(()) }
    /// ```
    pub async fn capture_requests(
        &self,
        options: crate::network::RequestCaptureOptions,
    ) -> Result<crate::network::RequestCapture> {
        crate::network::RequestCapture::start(self, options).await
    }
}

/// Chrome's spelling of a `SameSite` value; it ignores any other spelling.
fn same_site(value: &str) -> Result<&'static str> {
    ["Strict", "Lax", "None"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(value.trim()))
        .ok_or_else(|| {
            Error::invalid_argument(format!(
                "same_site must be Strict, Lax or None, not {value:?}"
            ))
        })
}
