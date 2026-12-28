use std::{
    fmt,
    pin::pin,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime},
};

use base64::Engine;
use futures_util::{
    future::select,
    stream::{self, StreamExt, TryStreamExt},
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use super::Page;
use crate::util::LockExt;
use crate::{cdp::Session, Error, FrameId, Result};

/// Bounded, opt-in response interception for one frame, not its descendants.
/// Matching responses briefly pause while captured, then continue unchanged.
/// Up to 16 are captured at a time, so an endless body holds back only itself.
/// Body limits bound retention, not transient CDP messages or decoded bodies.
#[non_exhaustive]
pub struct FrameResponseCaptureOptions {
    /// CDP Fetch wildcard URL patterns; defaults to all URLs. Must be nonempty.
    pub url_patterns: Vec<String>,
    /// Retain response bytes, which may contain secrets. Disabled by default.
    pub capture_bodies: bool,
    /// Explicit case-insensitive request header allowlist. Empty by default.
    /// CDP may omit some browser-generated headers; absence is not proof they were not sent.
    pub request_headers: Vec<String>,
    /// Explicit case-insensitive response header allowlist. Empty by default.
    /// Chrome can omit Set-Cookie here even when it updates the cookie jar.
    /// Combined retained headers are limited to 8192 bytes per response.
    pub response_headers: Vec<String>,
    /// Maximum retained records; additional responses are counted and continued.
    pub max_responses: usize,
    /// Maximum retained bytes per body. Known oversized bodies are skipped.
    pub max_body_bytes: usize,
    /// Maximum combined retained body bytes over this capture's lifetime.
    pub max_total_body_bytes: usize,
}

impl Default for FrameResponseCaptureOptions {
    fn default() -> Self {
        Self {
            url_patterns: vec!["*".into()],
            capture_bodies: false,
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            max_responses: 128,
            max_body_bytes: 64 * 1024,
            max_total_body_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Why a requested body could not be captured. Raw CDP errors are not retained.
#[non_exhaustive]
pub enum CaptureBodyError {
    /// No body is available (including redirects, failed requests, or CDP errors).
    Unavailable,
    /// Body retrieval exceeded five seconds; the response was released.
    TimedOut,
    /// Chrome returned invalid base64 data.
    InvalidEncoding,
}

#[derive(Clone)]
/// Response captured before delivery to the frame. Debug omits body contents.
/// Headers are opt-in. Explicitly reading bodies or header values may expose secrets.
#[non_exhaustive]
pub struct CapturedFrameResponse {
    /// HTTP(S) URL without credentials, query, or fragment; at most 4096 bytes.
    pub url: String,
    /// HTTP request method, capped at 32 characters; distinguishes preflights.
    pub method: String,
    /// HTTP status, or None for a network failure.
    pub status: Option<u16>,
    /// Local clock when this response pause was processed, not request dispatch time.
    pub captured_at: SystemTime,
    /// Allowlisted request headers reported at the Fetch response pause.
    /// Chrome may reconstruct Cookie from an already-updated jar, so these are
    /// NOT authoritative wire headers. Use Network.requestWillBeSentExtraInfo
    /// when correlating cookies actually sent. Values are omitted from Debug.
    pub request_headers: Vec<(String, String)>,
    /// Allowlisted response headers; preserves duplicates, values omitted from Debug.
    pub response_headers: Vec<(String, String)>,
    /// At least one allowlisted header was skipped due to the 8192-byte budget.
    pub headers_truncated: bool,
    /// Opt-in decoded bytes. None when disabled, unavailable, or entirely skipped.
    pub body: Option<Vec<u8>>,
    /// A configured byte limit caused all or part of the body to be omitted.
    pub body_truncated: bool,
    /// Body retrieval failure, independent of truncation and opt-out.
    pub body_error: Option<CaptureBodyError>,
    /// The redacted URL or method exceeded its metadata size limit.
    pub metadata_truncated: bool,
}

impl fmt::Debug for CapturedFrameResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapturedFrameResponse")
            .field("url", &self.url)
            .field("method", &self.method)
            .field("status", &self.status)
            .field("captured_at", &self.captured_at)
            .field("request_headers", &self.request_headers.len())
            .field("response_headers", &self.response_headers.len())
            .field("headers_truncated", &self.headers_truncated)
            .field("body_bytes", &self.body.as_ref().map(Vec::len))
            .field("body_truncated", &self.body_truncated)
            .field("body_error", &self.body_error)
            .field("metadata_truncated", &self.metadata_truncated)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
/// Retained evidence and explicit loss counters. Debug does not print bodies.
#[non_exhaustive]
pub struct FrameResponseCaptureReport {
    /// Retained responses in the order their capture finished, which with
    /// bodies can differ from the order they arrived in.
    pub responses: Vec<CapturedFrameResponse>,
    /// Matching responses omitted due to record limits or cancellation.
    pub dropped_responses: u64,
    /// Response pauses released by transport because the bounded queue was full.
    pub dropped_events: u64,
    /// Errors continuing responses; teardown detaches the session to release pauses.
    pub continuation_errors: u64,
    /// Matching responses currently being captured; zero after stop.
    pub in_flight: u64,
    /// The capture task failed to join; populated by stop.
    pub worker_failed: bool,
}

/// Owns a dedicated CDP session and capture worker. Drop requests cleanup;
/// use stop to await cleanup. Retained evidence survives removal of the frame.
pub struct FrameResponseCapture {
    report: Arc<Mutex<FrameResponseCaptureReport>>,
    dropped: Arc<AtomicU64>,
    /// Dropping it stops the worker.
    stop: oneshot::Sender<()>,
    worker: tokio::task::JoinHandle<()>,
}

impl FrameResponseCapture {
    /// Clone currently retained evidence without stopping the worker.
    pub fn snapshot(&self) -> FrameResponseCaptureReport {
        let mut report = self.report.lock_unpoisoned().clone();
        report.dropped_events = self.dropped.load(Ordering::Relaxed);
        report
    }

    /// Cancel pending capture, detach its session, and return retained evidence.
    /// Call after the application received its response to avoid interrupting capture.
    pub async fn stop(self) -> FrameResponseCaptureReport {
        drop(self.stop);
        let worker_failed = self.worker.await.is_err();
        FrameResponseCaptureReport {
            dropped_events: self.dropped.load(Ordering::Relaxed),
            worker_failed,
            ..self.report.lock_unpoisoned().clone()
        }
    }
}

struct Lease(Option<Session>);

impl Lease {
    async fn close(mut self) {
        if let Some(session) = &self.0 {
            session
                .transport()
                .remove_response_route(session.session_id().as_str());
            let _ = session.detach().await;
        }
        self.0 = None;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            session
                .transport()
                .remove_response_route(session.session_id().as_str());
            crate::util::spawn_detached(async move {
                let _ = session.detach().await;
            });
        }
    }
}

impl Page {
    /// Capture matching responses in this frame before page JS can remove it.
    /// Supports same-process and OOPIF frames; rejects stale or unrelated IDs.
    /// Uses dedicated Fetch response interception, not page JS instrumentation.
    /// Initialization remains owned until completion if this future is canceled.
    pub async fn capture_frame_responses(
        &self,
        frame_id: &FrameId,
        options: FrameResponseCaptureOptions,
    ) -> Result<FrameResponseCapture> {
        let page = self.clone();
        let frame_id = frame_id.as_str().to_owned();
        let (result, received) = oneshot::channel();
        tokio::spawn(async move {
            let capture = page.start_frame_response_capture(&frame_id, options).await;
            let _ = result.send(capture);
        });
        received
            .await
            .map_err(|_| Error::cdp_msg("response capture initialization failed"))?
    }

    async fn start_frame_response_capture(
        &self,
        frame_id: &str,
        options: FrameResponseCaptureOptions,
    ) -> Result<FrameResponseCapture> {
        if options.url_patterns.is_empty() || options.max_responses == 0 {
            return Err(Error::invalid_argument(
                "response capture requires URL patterns and a positive record limit",
            ));
        }
        let target = self.frame_target_id(frame_id).await?;
        let session = self.session.attach_frame_target(&target).await?;
        let lease = Lease(Some(session.clone()));
        let (events, receiver) = mpsc::channel(64);
        let dropped = Arc::new(AtomicU64::new(0));
        session.transport().install_response_route(
            session.session_id().as_str(),
            events,
            dropped.clone(),
        );
        let patterns: Vec<_> = options
            .url_patterns
            .iter()
            .map(|p| json!({"urlPattern":p,"requestStage":"Response"}))
            .collect();
        let _: Value = session
            .send("Fetch.enable", &json!({"patterns":patterns}))
            .await?;
        let (stop, stopped) = oneshot::channel();
        let report = Arc::new(Mutex::new(FrameResponseCaptureReport::default()));
        let worker_report = report.clone();
        let frame_id = frame_id.to_owned();
        let worker = tokio::spawn(async move {
            let _ = select(
                pin!(capture_loop(
                    &session,
                    &frame_id,
                    &options,
                    receiver,
                    &worker_report
                )),
                pin!(stopped),
            )
            .await;
            {
                let mut report = worker_report.lock_unpoisoned();
                report.dropped_responses += report.in_flight;
                report.in_flight = 0;
            }
            lease.close().await;
        });
        Ok(FrameResponseCapture {
            report,
            dropped,
            stop,
            worker,
        })
    }
}

fn redacted_url(raw: &str) -> (String, bool) {
    let stripped = raw.split(['?', '#']).next().unwrap_or_default();
    let mut url = if let Some((scheme, rest)) = stripped.split_once("://") {
        if scheme != "http" && scheme != "https" {
            return ("[non-http URL]".into(), false);
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        format!(
            "{scheme}://{}/{path}",
            authority.rsplit('@').next().unwrap_or_default()
        )
    } else {
        "[invalid URL]".into()
    };
    let truncated = url.len() > 4096;
    if truncated {
        let mut end = 4096;
        while !url.is_char_boundary(end) {
            end -= 1;
        }
        url.truncate(end);
    }
    (url, truncated)
}

fn retain_headers<'a>(
    headers: impl Iterator<Item = (&'a str, &'a str)>,
    allowed: &[String],
    remaining: &mut usize,
    truncated: &mut bool,
) -> Vec<(String, String)> {
    let mut retained = Vec::new();
    for (name, value) in headers {
        if !allowed
            .iter()
            .any(|wanted| wanted.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let size = name.len().saturating_add(value.len());
        if size > *remaining {
            *truncated = true;
            continue;
        }
        *remaining -= size;
        retained.push((name.to_ascii_lowercase(), value.to_owned()));
    }
    retained
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    body: String,
    base64_encoded: bool,
}

async fn read_body(
    session: &Session,
    params: &Value,
    limit: usize,
    response: &mut CapturedFrameResponse,
) {
    let status = response.status.unwrap_or_default();
    if params.get("responseErrorReason").is_some() || (300..400).contains(&status) {
        response.body_error = Some(CaptureBodyError::Unavailable);
        return;
    }
    if status == 204 || status == 205 || params["request"]["method"] == "HEAD" {
        response.body = Some(Vec::new());
        return;
    }
    if limit == 0 {
        response.body_truncated = true;
        return;
    }
    let declared = params["responseHeaders"].as_array().and_then(|headers| {
        headers.iter().find_map(|h| {
            if h["name"].as_str()?.eq_ignore_ascii_case("content-length") {
                h["value"].as_str()?.parse::<u64>().ok()
            } else {
                None
            }
        })
    });
    if declared.is_some_and(|length| length > limit as u64) {
        response.body_truncated = true;
        return;
    }
    let request = json!({"requestId":params["requestId"]});
    let body: Body = match tokio::time::timeout(
        Duration::from_secs(5),
        session.send("Fetch.getResponseBody", &request),
    )
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => {
            response.body_error = Some(CaptureBodyError::Unavailable);
            return;
        }
        Err(_) => {
            response.body_error = Some(CaptureBodyError::TimedOut);
            return;
        }
    };
    let bytes = if body.base64_encoded {
        base64::engine::general_purpose::STANDARD.decode(body.body)
    } else {
        Ok(body.body.into_bytes())
    };
    match bytes {
        Ok(mut bytes) => {
            response.body_truncated = bytes.len() > limit;
            bytes.truncate(limit);
            response.body = Some(bytes);
        }
        Err(_) => response.body_error = Some(CaptureBodyError::InvalidEncoding),
    }
}

/// Responses captured at a time. Each may wait five seconds for its body.
const CONCURRENT_CAPTURES: usize = 16;

/// Capture responses until the route closes or a response cannot continue.
async fn capture_loop(
    session: &Session,
    frame_id: &str,
    options: &FrameResponseCaptureOptions,
    mut events: mpsc::Receiver<Value>,
    report: &Mutex<FrameResponseCaptureReport>,
) {
    let retained_bytes = &AtomicUsize::new(0);
    let _ = stream::poll_fn(|context| events.poll_recv(context))
        .map(Ok)
        .try_for_each_concurrent(CONCURRENT_CAPTURES, |params| async move {
            if params["frameId"].as_str() == Some(frame_id) {
                capture(session, options, &params, retained_bytes, report).await;
            }
            session
                .send::<_, Value>(
                    "Fetch.continueRequest",
                    &json!({"requestId":params["requestId"]}),
                )
                .await
                .map(drop)
                .inspect_err(|_| report.lock_unpoisoned().continuation_errors += 1)
        })
        .await;
}

/// Record one paused response, unless the record limit is reached.
async fn capture(
    session: &Session,
    options: &FrameResponseCaptureOptions,
    params: &Value,
    retained_bytes: &AtomicUsize,
    report: &Mutex<FrameResponseCaptureReport>,
) {
    {
        let mut report = report.lock_unpoisoned();
        let claimed = report.responses.len() as u64 + report.in_flight;
        if claimed >= options.max_responses as u64 {
            report.dropped_responses += 1;
            return;
        }
        report.in_flight += 1;
    }
    let left = || {
        options
            .max_total_body_bytes
            .saturating_sub(retained_bytes.load(Ordering::Relaxed))
    };
    let mut response = describe(params, options);
    if options.capture_bodies {
        let limit = options.max_body_bytes.min(left());
        read_body(session, params, limit, &mut response).await;
    }
    let mut report = report.lock_unpoisoned();
    // Bodies read meanwhile may have used up the total.
    let left = left();
    if let Some(body) = response.body.as_mut().filter(|body| body.len() > left) {
        body.truncate(left);
        response.body_truncated = true;
        if left == 0 {
            response.body = None;
        }
    }
    retained_bytes.fetch_add(
        response.body.as_ref().map_or(0, Vec::len),
        Ordering::Relaxed,
    );
    report.responses.push(response);
    report.in_flight -= 1;
}

/// The record of a paused response, without its body.
fn describe(params: &Value, options: &FrameResponseCaptureOptions) -> CapturedFrameResponse {
    let (url, mut metadata_truncated) =
        redacted_url(params["request"]["url"].as_str().unwrap_or_default());
    let method = params["request"]["method"].as_str().unwrap_or_default();
    metadata_truncated |= method.chars().count() > 32;
    let mut remaining = 8192;
    let mut headers_truncated = false;
    let request_headers = retain_headers(
        params["request"]["headers"]
            .as_object()
            .into_iter()
            .flat_map(|h| h.iter())
            .filter_map(|(n, v)| Some((n.as_str(), v.as_str()?))),
        &options.request_headers,
        &mut remaining,
        &mut headers_truncated,
    );
    let response_headers = retain_headers(
        params["responseHeaders"]
            .as_array()
            .into_iter()
            .flat_map(|h| h.iter())
            .filter_map(|h| Some((h["name"].as_str()?, h["value"].as_str()?))),
        &options.response_headers,
        &mut remaining,
        &mut headers_truncated,
    );
    CapturedFrameResponse {
        url,
        method: method.chars().take(32).collect(),
        status: params["responseStatusCode"]
            .as_u64()
            .and_then(|s| u16::try_from(s).ok()),
        captured_at: SystemTime::now(),
        request_headers,
        response_headers,
        headers_truncated,
        body: None,
        body_truncated: false,
        body_error: None,
        metadata_truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_opt_in_case_insensitive_and_bounded() {
        let headers = [
            ("Cookie", "private"),
            ("Authorization", "private"),
            ("Set-Cookie", "one"),
            ("Set-Cookie", "two"),
        ];
        let mut budget = 100;
        let mut truncated = false;
        assert!(retain_headers(headers.into_iter(), &[], &mut budget, &mut truncated).is_empty());
        let kept = retain_headers(
            headers.into_iter(),
            &["cookie".into(), "set-cookie".into()],
            &mut budget,
            &mut truncated,
        );
        assert_eq!(kept.len(), 3);
        assert!(!truncated);
        assert_eq!(budget, 100 - 13 - 13 - 13);
        budget = 13;
        let kept = retain_headers(
            headers.into_iter(),
            &["cookie".into(), "set-cookie".into()],
            &mut budget,
            &mut truncated,
        );
        assert_eq!(kept, vec![("cookie".into(), "private".into())]);
        assert!(truncated);
    }

    #[test]
    fn diagnostics_redact_secrets_and_bound_metadata() {
        assert_eq!(
            redacted_url("https://user:password@example.com/path?cookie=secret#token").0,
            "https://example.com/path"
        );
        assert_eq!(redacted_url("data:text/plain,secret").0, "[invalid URL]");
        let response = CapturedFrameResponse {
            url: "https://example.com/".into(),
            method: "GET".into(),
            status: Some(200),
            captured_at: SystemTime::UNIX_EPOCH,
            request_headers: vec![("cookie".into(), "secret request".into())],
            response_headers: vec![("set-cookie".into(), "secret response".into())],
            headers_truncated: false,
            body: Some(b"secret cookie".to_vec()),
            body_truncated: false,
            body_error: None,
            metadata_truncated: false,
        };
        assert!(!format!("{response:?}").contains("secret"));
        let (url, truncated) = redacted_url(&format!("https://example.com/{}", "é".repeat(3000)));
        assert!(url.len() <= 4096 && truncated);
    }
}
