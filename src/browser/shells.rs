//! Origin shells: hidden tabs whose document eoka serves itself, so
//! [`Browser::fetch`](crate::Browser::fetch) can send requests from any origin
//! without loading or rendering a page of it.

use super::{open_page, SessionSetup};
use crate::cdp::Connection;
use crate::error::{ErrorCode, Result};
use crate::fetch::{http_origin, FetchRequest, FetchResponse};
use crate::page::Page;
use crate::util::LockExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// One shell page per origin, opened on first use.
#[derive(Clone, Default)]
pub(crate) struct Shells {
    pages: Arc<std::sync::Mutex<HashMap<String, Page>>>,
    /// Held while a shell opens, so one origin never gets two.
    opening: Arc<tokio::sync::Mutex<()>>,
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
        let page = self
            .page(connection, setup, browser_context, &origin)
            .await?;
        let response = page.fetch(request).await;
        if let Err(error) = &response {
            if matches!(
                error.code(),
                ErrorCode::TargetClosed | ErrorCode::TargetCrashed
            ) {
                self.forget(connection, &origin, &page).await;
            }
        }
        response
    }

    async fn page(
        &self,
        connection: &Connection,
        setup: &SessionSetup,
        browser_context: Option<&str>,
        origin: &str,
    ) -> Result<Page> {
        if let Some(page) = self.pages.lock_unpoisoned().get(origin) {
            return Ok(page.clone());
        }
        let _opening = self.opening.lock().await;
        if let Some(page) = self.pages.lock_unpoisoned().get(origin) {
            return Ok(page.clone());
        }
        let page = open_page(connection, setup, browser_context, true).await?;
        if let Err(error) = serve_blank(&page, &format!("{origin}/")).await {
            super::discard_target(connection, page.target_id().as_str()).await;
            return Err(error);
        }
        self.pages
            .lock_unpoisoned()
            .insert(origin.to_owned(), page.clone());
        Ok(page)
    }

    /// Drop a shell that closed or crashed, so the next request opens another.
    async fn forget(&self, connection: &Connection, origin: &str, page: &Page) {
        let removed = {
            let mut pages = self.pages.lock_unpoisoned();
            let same = pages
                .get(origin)
                .is_some_and(|shell| shell.target_id() == page.target_id());
            same.then(|| pages.remove(origin)).flatten()
        };
        if removed.is_some() {
            drop(connection.close_target(page.target_id().as_str()).await);
        }
    }

    /// Whether `target_id` is a shell, which tab lists leave out.
    pub(crate) fn contains(&self, target_id: &str) -> bool {
        self.pages
            .lock_unpoisoned()
            .values()
            .any(|page| page.target_id().as_str() == target_id)
    }

    /// Close every shell.
    pub(crate) async fn close(&self, connection: &Connection) {
        let pages: Vec<Page> = self
            .pages
            .lock_unpoisoned()
            .drain()
            .map(|(_, page)| page)
            .collect();
        for page in pages {
            drop(connection.close_target(page.target_id().as_str()).await);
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
