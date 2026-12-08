//! Isolated browser contexts: separate cookies, storage and cache inside
//! one Chrome.

use std::sync::atomic::{AtomicBool, Ordering};

use super::{discard_target, open_blank_page, SessionSetup};
use crate::cdp::Connection;
use crate::error::Result;
use crate::page::Page;
use crate::BrowserContextId;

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
/// [`Browser::watch_downloads`] covers only the default context.
///
/// [`Browser::new_context`]: crate::Browser::new_context
/// [`Browser::watch_downloads`]: crate::Browser::watch_downloads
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
    disposed: AtomicBool,
}

impl BrowserContext {
    pub(super) fn new(id: BrowserContextId, connection: Connection, setup: SessionSetup) -> Self {
        Self {
            id,
            connection,
            setup,
            disposed: AtomicBool::new(false),
        }
    }

    /// Chrome's id for this context (`browserContextId`).
    pub fn id(&self) -> &BrowserContextId {
        &self.id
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
        Ok(page)
    }

    /// Create a page in this context without navigation (at about:blank).
    pub async fn new_blank_page(&self) -> Result<Page> {
        open_blank_page(&self.connection, &self.setup, Some(self.id.as_str())).await
    }

    /// Dispose of the context: its pages close and its storage is discarded.
    pub async fn close(self) -> Result<()> {
        self.disposed.store(true, Ordering::Release);
        self.connection
            .dispose_browser_context(self.id.as_str())
            .await
    }
}

impl std::fmt::Debug for BrowserContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserContext")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Drop for BrowserContext {
    fn drop(&mut self) {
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
