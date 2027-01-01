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

/// How long a page may take to leave by itself, its `pagehide` handlers included.
const LEAVE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A script in eoka's own world of the first document the page loads next, which
/// has it write storage before the page's scripts run. Removed when dropped.
struct StorageScript {
    session: crate::cdp::Session,
    identifier: Option<String>,
    removing: bool,
    /// What the script leaves in its world, so that no other one's counts.
    mark: String,
}

impl StorageScript {
    async fn install(session: &crate::cdp::Session, restore: &str) -> Result<Self> {
        let mark = format!("restored{:x}", fastrand::u64(..));
        // Chrome runs it in every document until it is removed, but a page that
        // sends itself on, or reloads, may have changed what was restored. Only
        // the first one, which follows `about:blank`, comes from no other.
        let source = format!(
            "if (window === window.top) {{ \
             if (!globalThis.navigation?.activation?.from && !document.referrer) {{ \
             try {{ globalThis.{mark} = ({restore}).written; }} catch {{ globalThis.{mark} = false; }} }} }}"
        );
        let (sender, installed) = tokio::sync::oneshot::channel();
        let session = session.clone();
        // On its own, so that a caller that gives up cannot leave it behind.
        crate::util::spawn_detached(async move {
            let script = session.add_document_script(&source).await.map(|id| Self {
                session,
                identifier: Some(id),
                removing: false,
                mark,
            });
            drop(sender.send(script));
        });
        installed.await.map_err(|_| Error::transport("closed"))?
    }

    async fn in_world(session: &crate::cdp::Session, source: &str) -> Option<serde_json::Value> {
        let frame = session.target_id().as_str();
        let world = session.create_isolated_world(frame).await.ok()?;
        let reply = session.evaluate(source, Some(world), false).await.ok()?;
        reply.result.value
    }

    /// Whether the script wrote storage in the current document; `None` when it
    /// has not run there.
    async fn wrote(&self) -> Option<bool> {
        Self::in_world(&self.session, &format!("globalThis.{}", self.mark))
            .await?
            .as_bool()
    }

    /// Removes the script once the page has loaded a document, whose origin it
    /// returns.
    async fn remove_after_first(
        &mut self,
        mut events: tokio::sync::broadcast::Receiver<
            std::sync::Arc<crate::cdp::transport::CdpEvent>,
        >,
    ) -> Result<String> {
        use tokio::sync::broadcast::error::RecvError;
        let origin = loop {
            match events.recv().await {
                Ok(event)
                    if event.method == "Page.frameNavigated"
                        && event.session_id.as_ref() == Some(self.session.session_id())
                        && event.params["frame"]["parentId"].is_null() =>
                {
                    let origin = &event.params["frame"]["securityOrigin"];
                    break origin.as_str().unwrap_or_default().to_owned();
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return Ok(String::new()),
            }
        };
        self.remove().await?;
        Ok(origin)
    }

    async fn remove(&mut self) -> Result<()> {
        if let Some(identifier) = &self.identifier {
            let again = std::mem::replace(&mut self.removing, true);
            let removed = self.session.remove_document_script(identifier).await;
            // One given up while it waited, as the load ended, may be done:
            // Chrome then knows no such script.
            if !again {
                removed?;
            }
            self.identifier = None;
        }
        Ok(())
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
        let (cookies, local_storage, session_storage, user_agent, url) =
            futures_util::future::try_join5(
                self.all_cookies(),
                self.storage_entries("localStorage"),
                self.storage_entries("sessionStorage"),
                std::future::IntoFuture::into_future(self.eval("navigator.userAgent")),
                self.url(),
            )
            .await?;

        Ok(BrowserState {
            cookies,
            local_storage,
            session_storage,
            user_agent,
            url,
        })
    }

    /// Have a page of the origin of `url`, or one whose iframes may be of it, leave
    /// for `about:blank` by itself.
    ///
    /// On eoka's own navigation Chrome shows the blank page from another process
    /// while the old page still runs its `pagehide` handlers, for up to half a
    /// second. What they store could land on top of what is restored. A page that
    /// leaves by itself stays in its process, which ends its scripts first.
    /// One that does not go in time is left by the navigation that follows.
    ///
    /// It runs in eoka's own world: a page may have an `origin` or `URL` of its own.
    /// Fails when the page asks whether to leave, as the navigation would.
    async fn leave_by_script(&self, url: &str) -> Result<()> {
        use futures_util::future::{select, Either};
        const LEAVE: &str = "url => { \
             const same = new URL(url, location.href).origin === origin || length > 0; \
             const leaves = same && origin !== 'null'; \
             if (leaves) location.href = 'about:blank'; return leaves; }";
        let args = [url.into()];
        let left = async {
            let leaves = crate::action::call_in_top_world(&self.session, LEAVE, &args).await?;
            if leaves == true {
                let gone = self.wait_until(crate::Expectation::url("about:blank"));
                gone.timeout(LEAVE_LIMIT).await?;
            }
            Ok::<_, Error>(())
        };
        let session = self.session.session_id().as_str();
        let asked = self.session.transport().dialog_opened(session);
        let (left, asked) = (std::pin::pin!(left), std::pin::pin!(asked));
        match select(left, asked).await {
            Either::Left((left, _)) => {
                if let Err(error) = left {
                    tracing::debug!(%error, "The page to restore into did not leave by itself");
                }
                Ok(())
            }
            Either::Right((dialog, _)) => Err(dialog.blocks(true)),
        }
    }

    /// Loads `url`, with `restore` run first in its document. Returns whether that wrote
    /// storage, or `None` if no document was loaded.
    async fn load_restoring(&self, restore: &str, url: &str) -> Result<Option<bool>> {
        use futures_util::future::{select, Either};
        let mut script = StorageScript::install(&self.session, restore).await?;
        let mut first = None;
        {
            let events = self.session.transport().events();
            let removed = script.remove_after_first(events);
            let load = std::future::IntoFuture::into_future(self.goto(url));
            match select(std::pin::pin!(removed), std::pin::pin!(load)).await {
                Either::Left((origin, load)) => {
                    first = Some(origin?);
                    load.await?;
                }
                Either::Right((loaded, _)) => {
                    loaded?;
                }
            }
        }
        let wrote = script.wrote().await;
        script.remove().await?;
        // The page has since gone on by itself if its document has no answer.
        let there = |origin: &String| {
            let rest = url.strip_prefix(origin.as_str());
            !origin.is_empty()
                && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
        };
        Ok(wrote.or_else(|| first.as_ref().map(there)))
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
    /// A page that is still open in this tab is left for `about:blank` first.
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
        //
        // From an empty page: one still open may move on or change its URL
        // meanwhile, and Chrome only scrolls where it has the saved URL already.
        // One that a page made empty keeps that page's origin.
        let empty = "location.href === 'about:blank' && origin === 'null'";
        if !self.eval::<bool>(empty).await.unwrap_or(false) {
            self.leave_by_script(&state.url).await?;
            self.goto("about:blank").await?;
        }
        if self.load_restoring(&restore, &state.url).await? == Some(true) {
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

    /// Set extra HTTP headers sent with every subsequent request of this page itself.
    /// Iframes of other sites and workers do not send them.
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
