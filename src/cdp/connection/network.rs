//! Network commands on a CDP session.

use super::{page::EXTRA_HEADERS, Session};
use crate::cdp::network_idle::{NetworkMonitor, TOO_MUCH};
use crate::cdp::network_use::{NetworkUse, AFTER_CAPTURE};
use crate::cdp::types::*;
use crate::cdp::Transport;
use crate::Result;
use std::sync::{Arc, Weak};

impl Session {
    /// Set extra HTTP headers sent with every request on this session.
    /// Pass an empty map to clear previously set headers.
    pub(crate) async fn set_extra_headers(
        &self,
        headers: std::collections::HashMap<String, String>,
    ) -> Result<()> {
        let _scope = self.target.headers.lock().await?;
        let none = headers.is_empty();
        let params = serde_json::json!({ "headers": headers });
        crate::cdp::headers::set_headers(&self.transport, self.session_id.as_str(), headers)
            .await?;
        if none {
            return self.clear_childrens_headers().await;
        }
        self.tell_children(EXTRA_HEADERS, params).await
    }

    /// Headers for one navigation, which only the page's own session gets. They
    /// end the headers set before them, so its iframes and workers lose those.
    pub(crate) async fn temporary_headers(&self) -> Result<crate::cdp::headers::TemporaryHeaders> {
        let scope = self
            .target
            .headers
            .temporary(self.transport.clone(), self.session_id.as_str())
            .await?;
        self.clear_childrens_headers().await?;
        Ok(scope)
    }

    async fn clear_childrens_headers(&self) -> Result<()> {
        self.reset_children(EXTRA_HEADERS, serde_json::json!({ "headers": {} }))
            .await
    }

    /// Clear headers, including restoration left pending by a cancelled navigation.
    pub(crate) async fn clear_extra_headers(&self) -> Result<()> {
        self.target
            .headers
            .clear(self.transport.clone(), self.session_id.as_str())
            .await?;
        self.clear_childrens_headers().await
    }

    /// Clear all browser cookies for this context.
    pub(crate) async fn clear_all_cookies(&self) -> Result<()> {
        self.send_void("Network.clearBrowserCookies", &Empty {})
            .await
    }

    /// Bulk-set multiple cookies at once.
    pub(crate) async fn set_cookies(&self, cookies: Vec<NetworkSetCookie>) -> Result<()> {
        self.send_void("Network.setCookies", &NetworkSetCookies { cookies })
            .await
    }

    /// Get every cookie in this target's browser context, for all sites.
    ///
    /// The context must be named: without one, `Storage.getCookies` reads the
    /// default context, even from a session in a different context.
    pub(crate) async fn get_all_cookies(&self) -> Result<Vec<Cookie>> {
        self.target.headers.wait().await?;
        let info = self.transport.target_info(self.target_id.as_str()).await?;
        let context = info["targetInfo"]["browserContextId"]
            .as_str()
            .ok_or_else(|| crate::Error::cdp_msg("Target has no browser context"))?;
        let result: NetworkGetCookiesResult = self
            .transport
            .send(
                "Storage.getCookies",
                &serde_json::json!({"browserContextId": context}),
            )
            .await?;
        Ok(result.cookies)
    }

    /// Get cookies for the current page URL.
    pub(crate) async fn get_cookies(&self) -> Result<Vec<Cookie>> {
        let result: NetworkGetCookiesResult = self.send("Network.getCookies", &Empty {}).await?;
        Ok(result.cookies)
    }

    pub(crate) async fn delete_cookies(
        &self,
        name: &str,
        url: Option<&str>,
        domain: Option<&str>,
    ) -> Result<()> {
        self.send_void(
            "Network.deleteCookies",
            &NetworkDeleteCookies {
                name: name.to_string(),
                url: url.map(String::from),
                domain: domain.map(String::from),
            },
        )
        .await
    }

    /// Turns network events on for a capture, for as long as it keeps the hold.
    /// NOTE: This enables Network.enable which may be slightly detectable
    pub(crate) async fn capture_network(&self) -> Result<crate::cdp::NetworkHold> {
        self.network_use()
            .capture(&self.transport, self.session_id.as_str())
            .await
    }

    /// Turns the Network domain on for an action's extra headers.
    pub(crate) async fn enable_headers(&self) -> Result<()> {
        self.target.headers.wait().await?;
        self.network_use()
            .for_headers(&self.transport, self.session_id.as_str())
            .await
    }

    fn network_use(&self) -> Arc<NetworkUse> {
        self.transport.network_use(self.session_id.as_str())
    }

    /// A capture gave its hold up. If it was the last, what only captures need
    /// is turned off, once the page has loaded a little more. Holds no strong
    /// reference to the transport meanwhile.
    pub(crate) async fn capture_ended(&self, hold: crate::cdp::NetworkHold) {
        let network = hold.end();
        if network.is_captured() {
            return;
        }
        let session = self.session_id.clone();
        if let Some(monitor) = self.monitor().await {
            let transport = Arc::downgrade(&self.transport);
            turn_down_later(&monitor, AFTER_CAPTURE, transport, session, network);
        } else {
            let released = network.release(&self.transport, session.as_str(), false);
            if let Err(error) = released.await {
                tracing::debug!(%error, "Network stays on after a capture");
            }
        }
    }

    pub(crate) async fn get_response_body(&self, request_id: &str) -> Result<(String, bool)> {
        let result: NetworkGetResponseBodyResult = self
            .send(
                "Network.getResponseBody",
                &NetworkGetResponseBody {
                    request_id: request_id.to_string(),
                },
            )
            .await?;
        Ok((result.body, result.base64_encoded))
    }
}

/// [`NetworkUse::release`] once the page has loaded `bytes` more, or once its
/// messages are too much for the link.
fn turn_down_later(
    monitor: &Arc<NetworkMonitor>,
    bytes: usize,
    transport: Weak<Transport>,
    session: crate::SessionId,
    network: Arc<NetworkUse>,
) {
    let watching = Arc::downgrade(monitor);
    let turn_down = move |too_much| {
        crate::util::spawn_detached(async move {
            let Some(live) = transport.upgrade() else {
                return;
            };
            match network.release(&live, session.as_str(), too_much).await {
                // Someone listens. Until the messages are too much.
                Ok(true) => {
                    if let Some(monitor) = watching.upgrade() {
                        turn_down_later(&monitor, TOO_MUCH, transport, session, network);
                    }
                }
                Ok(false) => {}
                Err(error) => tracing::debug!(%error, "Network stays on after a capture"),
            }
        });
    };
    monitor.after_loading(bytes, Box::new(turn_down));
}
