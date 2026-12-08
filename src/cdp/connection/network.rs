//! Network commands on a CDP session.

use super::Session;
use crate::cdp::types::*;
use crate::Result;

impl Session {
    /// Set extra HTTP headers sent with every request on this session.
    /// Pass an empty map to clear previously set headers.
    pub(crate) async fn set_extra_headers(
        &self,
        headers: std::collections::HashMap<String, String>,
    ) -> Result<()> {
        let _scope = self.target.headers.lock().await?;
        crate::cdp::headers::set_headers(&self.transport, self.session_id.as_str(), headers).await
    }

    pub(crate) async fn temporary_headers(&self) -> Result<crate::cdp::headers::TemporaryHeaders> {
        self.target
            .headers
            .temporary(self.transport.clone(), self.session_id.as_str())
            .await
    }

    /// Clear headers, including restoration left pending by a cancelled navigation.
    pub(crate) async fn clear_extra_headers(&self) -> Result<()> {
        self.target
            .headers
            .clear(self.transport.clone(), self.session_id.as_str())
            .await
    }

    /// Clear all browser cookies for this context.
    pub(crate) async fn clear_all_cookies(&self) -> Result<()> {
        self.send_void(
            "Network.clearBrowserCookies",
            &NetworkClearBrowserCookies {},
        )
        .await
    }

    /// Bulk-set multiple cookies at once.
    pub(crate) async fn set_cookies(&self, cookies: Vec<NetworkSetCookie>) -> Result<()> {
        self.send_void("Network.setCookies", &NetworkSetCookies { cookies })
            .await
    }

    /// Enable Fetch interception of every request, with auth challenges.
    pub(crate) async fn fetch_enable_auth(&self) -> Result<()> {
        self.send_void(
            "Fetch.enable",
            &FetchEnable {
                handle_auth_requests: true,
            },
        )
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
        let result: NetworkGetCookiesResult = self
            .send("Network.getCookies", &NetworkGetCookies {})
            .await?;
        Ok(result.cookies)
    }

    /// Set a cookie
    pub(crate) async fn set_cookie(
        &self,
        name: &str,
        value: &str,
        url: Option<&str>,
        domain: Option<&str>,
        path: Option<&str>,
    ) -> Result<bool> {
        let result: NetworkSetCookieResult = self
            .send(
                "Network.setCookie",
                &NetworkSetCookie {
                    name: name.to_string(),
                    value: value.to_string(),
                    url: url.map(String::from),
                    domain: domain.map(String::from),
                    path: path.map(String::from),
                    ..Default::default()
                },
            )
            .await?;
        Ok(result.success)
    }

    /// Delete cookies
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

    /// Enable network events (request/response capture)
    /// NOTE: This enables Network.enable which may be slightly detectable
    pub(crate) async fn network_enable(&self) -> Result<()> {
        self.send_void("Network.enable", &NETWORK_ENABLE).await
    }

    /// Get response body for a request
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
