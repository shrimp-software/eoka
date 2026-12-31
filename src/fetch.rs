//! [`Page::fetch`] and [`Browser::fetch`](crate::Browser::fetch): bounded
//! text requests through Chrome's own network stack.

use crate::{Error, Page, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Maximum retained response bytes accepted by bounded text inspection.
pub const MAX_TEXT_FETCH_BYTES: usize = 16 * 1024 * 1024;

/// The `redirect` mode of a [`FetchRequest`], as in the Fetch standard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum FetchRedirect {
    /// Follow redirects (the default).
    #[default]
    Follow,
    /// Return the redirect itself, as an opaque response.
    Manual,
    /// Fail on a redirect.
    Error,
}

/// The `credentials` mode of a [`FetchRequest`], as in the Fetch standard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum FetchCredentials {
    /// Send the page's cookies to every origin (the default). A cross-origin
    /// response must then name the origin and allow credentials, so CORS
    /// refuses public APIs that answer `Access-Control-Allow-Origin: *`; use
    /// `SameOrigin` for those.
    #[default]
    Include,
    /// Send cookies only to the page's own origin.
    SameOrigin,
    /// Send no cookies.
    Omit,
}

/// A request [`Page::fetch`] or [`Browser::fetch`](crate::Browser::fetch)
/// sends through Chrome, with its cookies. For text, not binary downloads.
/// `Debug` omits header values, the body and URL queries.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct FetchRequest {
    /// HTTP(S) URL or a page-relative URL.
    pub url: String,
    /// HTTP method.
    pub method: String,
    /// Request headers permitted by the browser.
    pub headers: HashMap<String, String>,
    /// Optional request body.
    pub body: Option<String>,
    /// What the browser does with a redirect.
    pub redirect: FetchRedirect,
    /// Which cookies and credentials the request carries.
    pub credentials: FetchCredentials,
    /// Retained raw body-byte limit; zero requests headers only.
    pub max_bytes: usize,
    /// The page URL the request is sent from, which sets its `Referer`
    /// header. [`Browser::fetch`](crate::Browser::fetch) sends from a
    /// document at this URL's origin, so `Origin`, `Sec-Fetch-Site` and CORS
    /// are as that page's own requests; [`Page::fetch`] needs it on the
    /// page's origin. `None`: the page's URL, or the request URL's origin.
    pub referrer: Option<String>,
}

impl FetchRequest {
    /// A credentialed GET retaining at most 1 MiB of the response body.
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".into(),
            headers: HashMap::new(),
            body: None,
            redirect: FetchRedirect::Follow,
            credentials: FetchCredentials::Include,
            max_bytes: 1024 * 1024,
            referrer: None,
        }
    }
}

/// A response from [`Page::fetch`]. No binary bodies are returned. `Debug` omits header
/// values, the body and URL queries.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct FetchResponse {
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

impl std::fmt::Debug for FetchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchRequest")
            .field("url", &crate::util::without_query(&self.url))
            .field("method", &self.method)
            .field("header_names", &self.headers.keys())
            .field("body_bytes", &self.body.as_ref().map(String::len))
            .field("redirect", &self.redirect)
            .field("credentials", &self.credentials)
            .field("max_bytes", &self.max_bytes)
            .field(
                "referrer",
                &self.referrer.as_deref().map(crate::util::without_query),
            )
            .finish()
    }
}

impl std::fmt::Debug for FetchResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchResponse")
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
    /// Fetch `request.url` from this page's origin with its cookies, and
    /// return at most `max_bytes` of the decoded text body. To send a request
    /// without opening a page on its site, use
    /// [`Browser::fetch`](crate::Browser::fetch).
    ///
    /// The request runs in an eoka isolated world: page scripts that wrap
    /// `fetch` neither see nor change it. Cross-origin URLs are subject to
    /// CORS, as the page's own requests are.
    ///
    /// `max_bytes` accepts zero (headers only) through
    /// [`MAX_TEXT_FETCH_BYTES`] (16 MiB). Known binary MIME bodies are omitted
    /// (`body_omitted`). Reading cancels at the limit and reports
    /// truncation; incomplete trailing UTF-8 is dropped. This bounds the
    /// retained text, not Chrome's native buffers. For several URLs, join the
    /// futures: each call is one independent `fetch` in the page.
    ///
    /// Dropping the future (a `tokio::time::timeout` around it, say) aborts a
    /// GET or HEAD. A request with another method runs on, for up to 25s.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// let response = page.fetch(&eoka::FetchRequest::get("/api/me")).await?;
    /// println!("{} {}", response.status, response.body);
    /// # Ok(()) }
    /// ```
    pub async fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse> {
        if request.max_bytes > MAX_TEXT_FETCH_BYTES {
            return Err(Error::invalid_argument(format!(
                "max_bytes must not exceed {MAX_TEXT_FETCH_BYTES} bytes"
            )));
        }
        let reads = ["GET", "HEAD"]
            .iter()
            .any(|method| request.method.eq_ignore_ascii_case(method));
        let mut unfinished = AbortUnfinished(reads.then(|| Running {
            session: self.session().clone(),
            ticket: format!("{:016x}", fastrand::u64(..)).into(),
        }));
        let ticket = unfinished.0.as_ref().map(|running| running.ticket.clone());
        let arguments = [serde_json::to_value(request)?, ticket.into()];
        let response = crate::action::call_in_top_world(
            self.session(),
            include_str!("fetch.js"),
            &arguments,
        )
        .await;
        unfinished.0 = None;
        Ok(serde_json::from_value(response?)?)
    }
}

/// Aborts a request in its page when dropped while armed. Chrome opens six
/// HTTP/1 connections to a site, and a request nobody waits for any more
/// would hold one until `fetch.js` gives up on it. Only GET and HEAD are
/// armed: a caller that stops waiting for a POST may still mean to send it.
struct AbortUnfinished(Option<Running>);

struct Running {
    session: crate::cdp::Session,
    ticket: serde_json::Value,
}

impl Drop for AbortUnfinished {
    fn drop(&mut self) {
        let Some(running) = self.0.take() else {
            return;
        };
        crate::util::spawn_started(async move {
            let aborted = crate::action::call_in_top_world(
                &running.session,
                "function (ticket) { globalThis.__eoka_fetches?.get(ticket)?.abort(); }",
                &[running.ticket],
            )
            .await;
            if let Err(error) = aborted {
                tracing::debug!("aborting an abandoned request failed: {error}");
            }
        });
    }
}

/// The `scheme://host[:port]` of an absolute `http(s)` URL without
/// credentials, lowercased.
pub(crate) fn http_origin(url: &str) -> Result<String> {
    let invalid = || {
        Error::invalid_argument(format!(
            "expected an absolute http(s) URL: {}",
            crate::util::without_query(url)
        ))
    };
    let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(invalid());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains(['*', '\\']) {
        return Err(invalid());
    }
    Ok(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_query_header_values_and_body() {
        let mut request = FetchRequest::get("https://example.test/api?token=secret-query");
        request
            .headers
            .insert("authorization".into(), "secret-header".into());
        request.body = Some("secret-body".into());
        request.referrer = Some("https://example.test/page?ref=secret-referrer".into());
        let response = FetchResponse {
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
            for secret in [
                "secret-query",
                "secret-header",
                "secret-body",
                "secret-referrer",
            ] {
                assert!(!debug.contains(secret), "{debug}");
            }
        }
    }

    #[test]
    fn http_origin_keys_shells_by_scheme_host_and_port() {
        assert_eq!(
            http_origin("HTTPS://API.Example.com:8443/v1?q=1").ok(),
            Some("https://api.example.com:8443".to_owned())
        );
        assert_eq!(
            http_origin("http://localhost#x").ok(),
            Some("http://localhost".to_owned())
        );
        for bad in [
            "/api",
            "data:text/plain,x",
            "ftp://a.test/",
            "https://u:p@a.test/",
            "https:///x",
            "https://a*.test/",
        ] {
            assert!(http_origin(bad).is_err(), "{bad}");
        }
    }
}
