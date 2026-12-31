use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, oneshot, watch};

use super::RequestStore;
use super::{CapturedRequest, ResponseBody};
use crate::cdp::{transport::CdpEvent, NetworkHold};
use crate::error::{Error, Result};
use crate::page::Page;
use crate::util::LockExt;
use crate::RequestId;

/// Options for [`Page::capture_requests`](crate::Page::capture_requests).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestCaptureOptions {
    /// Maximum retained requests, in-flight or complete; the oldest is evicted
    /// first. Defaults to 1000. Zero is treated as one.
    pub max_requests: usize,
}

impl Default for RequestCaptureOptions {
    fn default() -> Self {
        Self { max_requests: 1000 }
    }
}

impl RequestCaptureOptions {
    /// Set [`max_requests`](Self::max_requests).
    pub fn max_requests(mut self, max_requests: usize) -> Self {
        self.max_requests = max_requests;
        self
    }
}

/// Loss counters for a [`RequestCapture`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestCaptureStats {
    /// Requests evicted to stay within `max_requests`.
    pub evicted: u64,
    /// Requests removed because loading failed or was canceled.
    pub failed: u64,
    /// CDP events missed because the capture fell behind the transport.
    /// Nonzero means retained requests may be incomplete.
    pub lost_events: u64,
}

struct Shared {
    store: std::sync::Mutex<RequestStore>,
    changed: watch::Sender<u64>,
    lost: AtomicU64,
    closed: AtomicBool,
}

impl Shared {
    fn store(&self) -> std::sync::MutexGuard<'_, RequestStore> {
        self.store.lock_unpoisoned()
    }

    /// Wake `wait_for` callers.
    fn notify(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }
}

/// Requests made by one page's top-level CDP session, captured from
/// `Network` events. Out-of-process iframes and workers have their own
/// sessions and are not included.
///
/// Starting a capture enables the page's CDP Network domain. [`stop`](Self::stop)
/// or Drop ends collection. Once the page's last capture has ended and the page
/// has loaded about 16 MiB more, the domain is turned off, or, where something
/// else needs it (such as [`Page::set_extra_headers`](crate::Page::set_extra_headers),
/// a `Network` command of your own or a subscription to all events), Chrome
/// only stops keeping bodies. If you have sent `Network.enable` yourself,
/// nothing changes. In a distant Chrome, a page whose socket messages fill the
/// connection ends it sooner.
///
/// # Examples
///
/// ```no_run
/// use std::time::Duration;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// let capture = page.capture_requests(eoka::RequestCaptureOptions::default()).await?;
/// page.goto("https://example.com/").await?;
/// let document = capture
///     .wait_for(|r| r.complete && r.url.starts_with("https://example.com/"), Duration::from_secs(10))
///     .await?;
/// println!("{} {:?}", document.url, document.status);
/// println!("lost: {:?}", capture.stats());
/// let all = capture.stop().await;
/// println!("{} requests", all.len());
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Dropping the capture stops its event worker (as [`stop`](Self::stop) does,
/// without waiting for it) and frees the retained requests.
pub struct RequestCapture {
    shared: Arc<Shared>,
    page: Page,
    stop: oneshot::Sender<()>,
    worker: tokio::task::JoinHandle<()>,
    network: NetworkGuard,
}

/// Lets go of the page's Network domain when the capture ends.
struct NetworkGuard {
    page: Page,
    hold: Option<NetworkHold>,
}

impl Drop for NetworkGuard {
    fn drop(&mut self) {
        if let Some(hold) = self.hold.take() {
            let session = self.page.session().clone();
            crate::util::spawn_detached(async move { session.capture_ended(hold).await });
        }
    }
}

impl RequestCapture {
    pub(crate) async fn start(page: &Page, options: RequestCaptureOptions) -> Result<Self> {
        let session = page.session();
        let session_id = session.session_id().as_str().to_owned();
        // Subscribe before enabling so no early event is missed.
        let mut events = session.transport().events();
        let network = NetworkGuard {
            page: page.clone(),
            hold: Some(session.capture_network().await?),
        };
        let (changed, _) = watch::channel(0);
        let shared = Arc::new(Shared {
            store: std::sync::Mutex::new(RequestStore::new(options.max_requests)),
            changed,
            lost: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        let (stop, mut stopped) = oneshot::channel::<()>();
        let worker_shared = shared.clone();
        let worker = tokio::spawn(async move {
            let pump = async {
                loop {
                    match events.recv().await.as_deref() {
                        Ok(CdpEvent {
                            method,
                            params,
                            session_id: Some(source),
                        }) if *source == session_id && method.starts_with("Network.") => {
                            if worker_shared.store().apply(method, params) {
                                worker_shared.notify();
                            }
                        }
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            worker_shared.lost.fetch_add(*skipped, Ordering::Relaxed);
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            };
            let _ = futures_util::future::select(std::pin::pin!(pump), &mut stopped).await;
            worker_shared.closed.store(true, Ordering::Release);
            worker_shared.notify();
        });
        Ok(Self {
            shared,
            page: page.clone(),
            stop,
            worker,
            network,
        })
    }

    /// Retained requests, oldest first, without removing them.
    pub fn requests(&self) -> Vec<CapturedRequest> {
        self.shared.store().all()
    }

    /// A retained request by its CDP request ID.
    pub fn get(&self, request_id: &RequestId) -> Option<CapturedRequest> {
        self.shared.store().get(request_id.as_str())
    }

    /// Remove and return requests that finished loading, oldest first.
    /// In-flight requests stay and keep receiving updates.
    pub fn drain_completed(&self) -> Vec<CapturedRequest> {
        self.shared.store().drain_completed()
    }

    /// Loss counters since the capture started.
    pub fn stats(&self) -> RequestCaptureStats {
        let store = self.shared.store();
        RequestCaptureStats {
            evicted: store.evicted,
            failed: store.failed,
            lost_events: self.shared.lost.load(Ordering::Relaxed),
        }
    }

    /// Wait until a retained request satisfies `predicate`, such as
    /// `|r| r.url.ends_with("/api") && r.complete`, and return it.
    pub async fn wait_for(
        &self,
        predicate: impl Fn(&CapturedRequest) -> bool,
        timeout: Duration,
    ) -> Result<CapturedRequest> {
        let mut changes = self.shared.changed.subscribe();
        tokio::time::timeout(timeout, async {
            loop {
                if let Some(found) = self.shared.store().find(&predicate) {
                    return Ok(found);
                }
                if self.shared.closed.load(Ordering::Acquire) || changes.changed().await.is_err() {
                    return Err(Error::transport("Request capture stopped"));
                }
            }
        })
        .await
        .map_err(|_| Error::timeout("No captured request matched before the deadline"))?
    }

    /// Body of a request on this page, by
    /// [`CapturedRequest::request_id`](crate::CapturedRequest::request_id),
    /// available once its response is complete. Any capture on the page reads
    /// any of its requests' bodies, including ones another capture saw. Chrome
    /// drops the bodies of a document once the page leaves it, and evicts others
    /// under memory pressure, so read them before you navigate.
    pub async fn response_body(&self, request_id: &RequestId) -> Result<ResponseBody> {
        let (body, base64_encoded) = self
            .page
            .session
            .get_response_body(request_id.as_str())
            .await?;
        if base64_encoded {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&body)
                .map_err(|e| Error::decode(e.to_string()))?;
            Ok(ResponseBody::Binary(bytes))
        } else {
            Ok(ResponseBody::Text(body))
        }
    }

    /// Stop collecting and return retained requests, oldest first. Their bodies
    /// remain readable through [`RequestCapture::response_body`] on any other
    /// capture of this page, including one started before the page has loaded
    /// about 16 MiB more.
    pub async fn stop(self) -> Vec<CapturedRequest> {
        // The worker ends once its stop channel closes.
        drop(self.stop);
        let _ = self.worker.await;
        drop(self.network);
        let requests = self.shared.store().all();
        requests
    }
}

impl std::fmt::Debug for RequestCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestCapture")
            .field("retained", &self.shared.store().requests.len())
            .field("stats", &self.stats())
            .finish()
    }
}
