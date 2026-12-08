//! Bounded text inspection through the active browser session.

use crate::{Error, Page, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Maximum retained response bytes accepted by bounded text inspection.
pub const MAX_TEXT_FETCH_BYTES: usize = 16 * 1024 * 1024;

/// Browser-context request for bounded text inspection, not binary downloading.
/// `Debug` omits header values, the body and URL queries.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BoundedFetchRequest {
    /// HTTP(S) URL or a page-relative URL.
    pub url: String,
    /// HTTP method.
    pub method: String,
    /// Request headers permitted by the browser.
    pub headers: HashMap<String, String>,
    /// Optional request body.
    pub body: Option<String>,
    /// Browser redirect policy: follow, manual, or error.
    pub redirect: String,
    /// Retained raw body-byte limit; zero requests headers only.
    pub max_bytes: usize,
}

impl BoundedFetchRequest {
    /// A credentialed GET retaining at most 8192 response bytes.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".into(),
            headers: HashMap::new(),
            body: None,
            redirect: "follow".into(),
            max_bytes: 8192,
        }
    }
}

/// A bounded response. No binary bodies are returned. `Debug` omits header
/// values, the body and URL queries.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BoundedFetchResponse {
    /// Final URL; may contain credentials or query secrets.
    pub url: String,
    /// HTTP status; zero for an opaque response.
    pub status: u16,
    /// HTTP reason phrase.
    pub status_text: String,
    /// Native fetch response type.
    pub r#type: String,
    /// Whether the browser followed a redirect.
    pub redirected: bool,
    /// Browser-readable response headers.
    pub headers: HashMap<String, String>,
    /// Decoded text; incomplete trailing UTF-8 is omitted on truncation.
    pub body: String,
    /// Reading stopped at the limit before observing EOF.
    pub truncated: bool,
    /// Raw response bytes retained for decoding.
    pub bytes_read: usize,
    /// Why no body was inspected: binary, `headers_only`, or opaque.
    pub body_omitted: Option<String>,
}

impl std::fmt::Debug for BoundedFetchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedFetchRequest")
            .field("url", &crate::util::without_query(&self.url))
            .field("method", &self.method)
            .field("header_names", &self.headers.keys())
            .field("body_bytes", &self.body.as_ref().map(String::len))
            .field("redirect", &self.redirect)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl std::fmt::Debug for BoundedFetchResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedFetchResponse")
            .field("url", &crate::util::without_query(&self.url))
            .field("status", &self.status)
            .field("status_text", &self.status_text)
            .field("type", &self.r#type)
            .field("redirected", &self.redirected)
            .field("header_names", &self.headers.keys())
            .field("body_bytes", &self.body.len())
            .field("truncated", &self.truncated)
            .field("bytes_read", &self.bytes_read)
            .field("body_omitted", &self.body_omitted)
            .finish()
    }
}

impl Page {
    /// Fetch bounded text with browser credentials. Binary bodies are skipped.
    /// Retention is bounded; native browser/network buffering is not controlled.
    pub async fn fetch_bounded(
        &self,
        request: &BoundedFetchRequest,
    ) -> Result<BoundedFetchResponse> {
        if request.max_bytes > MAX_TEXT_FETCH_BYTES {
            return Err(Error::invalid_argument(format!(
                "max_bytes must not exceed {MAX_TEXT_FETCH_BYTES} bytes"
            )));
        }
        if !matches!(request.redirect.as_str(), "follow" | "manual" | "error") {
            return Err(Error::invalid_argument(
                "redirect must be follow, manual, or error",
            ));
        }
        let request = serde_json::to_string(request)?;
        let script = format!(
            "(async () => {{ const request = {request}; {} }})()",
            include_str!("bounded.js")
        );
        self.eval(&script).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_query_header_values_and_body() {
        let mut request = BoundedFetchRequest::get("https://example.test/api?token=secret-query");
        request
            .headers
            .insert("authorization".into(), "secret-header".into());
        request.body = Some("secret-body".into());
        let response = BoundedFetchResponse {
            url: request.url.clone(),
            status: 200,
            status_text: "OK".into(),
            r#type: "basic".into(),
            redirected: false,
            headers: request.headers.clone(),
            body: "secret-body".into(),
            truncated: false,
            bytes_read: 11,
            body_omitted: None,
        };
        for debug in [format!("{request:?}"), format!("{response:?}")] {
            assert!(debug.contains("https://example.test/api"), "{debug}");
            assert!(debug.contains("authorization"), "{debug}");
            assert!(debug.contains("body_bytes"), "{debug}");
            for secret in ["secret-query", "secret-header", "secret-body"] {
                assert!(!debug.contains(secret), "{debug}");
            }
        }
    }
}
