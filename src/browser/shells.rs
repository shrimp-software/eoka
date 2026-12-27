//! Origin shells: hidden tabs whose document eoka serves itself, so
//! [`Browser::fetch`](crate::Browser::fetch) can send requests from any origin
//! without loading or rendering a page of it.

use super::{open_page, SessionSetup};
use crate::cdp::types::TargetInfo;
use crate::cdp::Connection;
use crate::error::{ErrorCode, Result};
use crate::fetch::{http_origin, FetchRequest, FetchResponse};
use crate::page::Page;
use crate::util::LockExt;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Shells kept open between requests, per browser or context. Each is a
/// renderer process of about 11 MB; more stay open only while in use.
const KEPT: usize = 16;

/// How long a request nobody waits for any more counts as running: `fetch.js`
/// aborts it after 25s, and Chrome may run a hidden tab's timers late.
const ABANDONED: Duration = Duration::from_secs(30);

/// One shell page per origin, opened on first use. Past [`KEPT`], the least
/// recently used idle ones are closed; what a site stored (cookies, cache)
/// belongs to the browser context and outlives them.
#[derive(Clone, Default)]
pub(crate) struct Shells {
    tabs: Arc<std::sync::Mutex<Tabs>>,
    /// Held while a shell opens, so one origin never gets two.
    opening: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct Tabs {
    /// Least recently used first.
    open: Vec<Shell>,
    /// Target ids of shells no request can get any more, until they are gone.
    closing: HashSet<String>,
}

struct Shell {
    origin: String,
    page: Page,
    /// Every running request holds a clone, taken under the `Tabs` lock: a
    /// count of 1 seen under that lock means idle until it is released.
    in_use: Arc<()>,
}

/// Keeps a shell open while its request runs. Dropped without
/// [`finish`](Self::finish), when the caller gave up on a request that Chrome
/// may still be sending, it holds the shell for [`ABANDONED`].
struct Lease(Option<Arc<()>>);

impl Lease {
    fn finish(mut self) {
        self.0 = None;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(in_use) = self.0.take() {
            crate::util::spawn_detached(async move {
                tokio::time::sleep(ABANDONED).await;
                drop(in_use);
            });
        }
    }
}

impl Tabs {
    fn lease(&mut self, origin: &str) -> Option<(Page, Lease)> {
        let at = self.open.iter().position(|shell| shell.origin == origin)?;
        let shell = self.open.remove(at);
        let leased = (shell.page.clone(), Lease(Some(Arc::clone(&shell.in_use))));
        self.open.push(shell);
        Some(leased)
    }

    /// Take the shell at `at` out of use, to be closed.
    fn retire(&mut self, at: usize) -> String {
        let id = self.open.remove(at).page.target_id().as_str().to_owned();
        self.closing.insert(id.clone());
        id
    }

    fn retire_idle(&mut self) -> Vec<String> {
        let mut retired = Vec::new();
        while self.open.len() > KEPT {
            let idle = |shell: &Shell| Arc::strong_count(&shell.in_use) == 1;
            let Some(at) = self.open.iter().position(idle) else {
                break;
            };
            retired.push(self.retire(at));
        }
        retired
    }

    fn ids(&self) -> HashSet<String> {
        let open = self.open.iter().map(|shell| shell.page.target_id());
        open.map(|id| id.as_str().to_owned())
            .chain(self.closing.iter().cloned())
            .collect()
    }
}

impl Shells {
    /// Send `request` from a shell at its referrer's origin (or its own).
    pub(crate) async fn fetch(
        &self,
        connection: &Connection,
        setup: &SessionSetup,
        browser_context: Option<&str>,
        request: &FetchRequest,
    ) -> Result<FetchResponse> {
        let target = http_origin(&request.url)?;
        let origin = match &request.referrer {
            Some(referrer) => http_origin(referrer)?,
            None => target,
        };
        let (page, lease) = self
            .page(connection, setup, browser_context, &origin)
            .await?;
        let response = page.fetch(request).await;
        match response.as_ref().map_err(crate::Error::code) {
            // The command got no answer, so the request may still run.
            Err(ErrorCode::Timeout | ErrorCode::Unresponsive) => drop(lease),
            Err(ErrorCode::TargetClosed | ErrorCode::TargetCrashed) => {
                lease.finish();
                self.forget(connection, &page);
            }
            _ => lease.finish(),
        }
        let retired = self.tabs.lock_unpoisoned().retire_idle();
        self.close_retired(connection, retired);
        response
    }

    async fn page(
        &self,
        connection: &Connection,
        setup: &SessionSetup,
        browser_context: Option<&str>,
        origin: &str,
    ) -> Result<(Page, Lease)> {
        if let Some(leased) = self.tabs.lock_unpoisoned().lease(origin) {
            return Ok(leased);
        }
        let _opening = self.opening.lock().await;
        if let Some(leased) = self.tabs.lock_unpoisoned().lease(origin) {
            return Ok(leased);
        }
        let page = open_page(connection, setup, browser_context, true).await?;
        if let Err(error) = serve_blank(&page, &format!("{origin}/")).await {
            super::discard_target(connection, page.target_id().as_str()).await;
            return Err(error);
        }
        let in_use = Arc::new(());
        let lease = Lease(Some(Arc::clone(&in_use)));
        self.tabs.lock_unpoisoned().open.push(Shell {
            origin: origin.to_owned(),
            page: page.clone(),
            in_use,
        });
        Ok((page, lease))
    }

    /// Drop a shell that closed or crashed, so the next request opens another.
    fn forget(&self, connection: &Connection, page: &Page) {
        let retired = {
            let mut tabs = self.tabs.lock_unpoisoned();
            let gone = |shell: &Shell| shell.page.target_id() == page.target_id();
            let at = tabs.open.iter().position(gone);
            at.map(|at| tabs.retire(at))
        };
        self.close_retired(connection, retired);
    }

    /// Close retired shells without making the request that retired them
    /// wait. Chrome answers a close before the target is gone, so a shell
    /// stays listed until it is; one that fails to close stays for good, and
    /// [`close`](Self::close) tries it again.
    fn close_retired(&self, connection: &Connection, ids: impl IntoIterator<Item = String>) {
        for id in ids {
            let (tabs, connection) = (Arc::clone(&self.tabs), connection.clone());
            crate::util::spawn_detached(async move {
                if connection.close_target(&id).await.is_err() {
                    return;
                }
                for _ in 0..100 {
                    if connection.transport().target_info(&id).await.is_err() {
                        tabs.lock_unpoisoned().closing.remove(&id);
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
        }
    }

    /// The browser's targets without the shells. One can retire and close
    /// while Chrome answers, so those known before the question count too.
    pub(crate) async fn other_targets(&self, connection: &Connection) -> Result<Vec<TargetInfo>> {
        let mut shells = self.tabs.lock_unpoisoned().ids();
        let mut targets = connection.get_targets().await?;
        shells.extend(self.tabs.lock_unpoisoned().ids());
        targets.retain(|target| !shells.contains(&target.target_id));
        Ok(targets)
    }

    /// Close every shell.
    pub(crate) async fn close(&self, connection: &Connection) {
        let ids = {
            let mut tabs = self.tabs.lock_unpoisoned();
            let ids = tabs.ids();
            *tabs = Tabs::default();
            ids
        };
        for id in ids {
            drop(connection.close_target(&id).await);
        }
    }
}

/// The shell's document, base64: an empty page whose icon is inline, so
/// Chrome does not request `/favicon.ico` from the site.
const BLANK: &str = "PCFkb2N0eXBlIGh0bWw+PGxpbmsgcmVsPWljb24gaHJlZj1kYXRhOiw+";

/// Navigate `page` to `url` and answer the document request with an empty
/// page, so nothing reaches the site and nothing renders. Service workers are
/// bypassed, so neither the document nor later requests go through one.
async fn serve_blank(page: &Page, url: &str) -> Result<()> {
    let session = page.session();
    session.network_enable().await?;
    session
        .send::<_, Value>("Network.setBypassServiceWorker", &json!({ "bypass": true }))
        .await?;
    let transport = session.transport();
    let (sender, mut pauses) = tokio::sync::mpsc::channel(4);
    transport.install_request_route(session.session_id(), sender, Arc::default())?;
    let pattern = json!({"urlPattern": url, "resourceType": "Document", "requestStage": "Request"});
    let answering = {
        let session = session.clone();
        // Ends when the route is removed and its sender dropped.
        async move {
            while let Some(pause) = pauses.recv().await {
                let fulfilled = session
                    .send::<_, Value>(
                        "Fetch.fulfillRequest",
                        &json!({
                            "requestId": pause.params["requestId"],
                            "responseCode": 200,
                            "responseHeaders": [{"name": "content-type", "value": "text/html"}],
                            "body": BLANK,
                        }),
                    )
                    .await;
                // Never let the real document load in its place.
                if fulfilled.is_err() {
                    drop(
                        session
                            .send::<_, Value>(
                                "Fetch.failRequest",
                                &json!({"requestId": pause.params["requestId"], "errorReason": "Aborted"}),
                            )
                            .await,
                    );
                }
            }
        }
    };
    crate::util::spawn_detached(answering);
    let result = async {
        transport
            .set_request_interception(session.session_id(), Some(vec![pattern]))
            .await?;
        page.goto(url).await.map(drop)
    }
    .await;
    transport.remove_request_route(session.session_id());
    let restored = transport
        .set_request_interception(session.session_id(), None)
        .await;
    result.and(restored)
}
