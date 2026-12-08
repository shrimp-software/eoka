use super::Page;
use crate::error::classify::{cdp_failure, is_navigation_race, CdpFailure};
use crate::error::{Error, ErrorCode, Result};
use crate::Expectation;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::time::Duration;

/// Pauses between checks: quick at first, so a condition that becomes true
/// soon is seen soon, then steady at the last value.
const POLL_BACKOFF: [Duration; 3] = [
    Duration::from_millis(10),
    Duration::from_millis(20),
    Duration::from_millis(50),
];

/// Whether a failed check means "not yet" rather than failure: a missing
/// element, or a lookup that a navigation or document change raced.
/// Operational failures such as a closed transport, an invalid query or an
/// ambiguous target still end the wait.
fn not_yet(error: &Error) -> bool {
    error.code() == ErrorCode::ElementNotFound
        || is_navigation_race(error)
        || matches!(
            cdp_failure(error),
            Some(CdpFailure::ContextLost | CdpFailure::NodeGone)
        )
}

/// The one polling loop behind every wait: calls `check` (pausing per
/// `POLL_BACKOFF`) until it returns `Ok(Some(value))`. Errors for which
/// [`not_yet`] holds count as a miss; others end the wait at once. The whole
/// wait, including a check in flight, ends with a timeout error after
/// `timeout`.
pub(crate) async fn poll<T, F, Fut>(
    timeout: Duration,
    timeout_message: String,
    check: F,
) -> Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>>>,
{
    tokio::time::timeout(timeout, async {
        for attempt in 0.. {
            match check().await {
                Ok(Some(value)) => return Ok(value),
                Ok(None) => {}
                Err(error) if not_yet(&error) => {
                    tracing::debug!("wait check raced a document change: {error}");
                }
                Err(error) => return Err(error),
            }
            let pause = POLL_BACKOFF[attempt.min(POLL_BACKOFF.len() - 1)];
            tokio::time::sleep(pause).await;
        }
        unreachable!("the attempt counter does not end")
    })
    .await
    .map_err(|_| Error::timeout(timeout_message))?
}

/// A wait for page state, run when awaited: what [`Page::wait_until`] returns.
///
/// It polls the [`Expectation`] (10, 20, then every 50ms) until it holds or
/// the timeout passes, without dispatching input. A navigation that races a
/// check, or a lost execution context, counts as "not yet". The timeout
/// defaults to the page's action deadline ([`ActionDefaults::timeout`](crate::ActionDefaults),
/// 30s unless changed) and must be between 1ms and 24h; a sub-millisecond
/// remainder rounds up to a whole millisecond.
#[must_use = "a wait does nothing until awaited"]
pub struct WaitUntil<'a> {
    page: &'a Page,
    expectation: Expectation,
    timeout: Duration,
}

impl WaitUntil<'_> {
    /// Give up with a `timeout` error after `timeout`.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl<'a> IntoFuture for WaitUntil<'a> {
    type Output = Result<()>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            self.page
                .wait_for_expectation(&self.expectation, self.timeout)
                .await
        })
    }
}

impl Page {
    /// Wait until `expectation` holds: the one way to wait on page state.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use eoka::Expectation;
    /// use std::time::Duration;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.wait_until(Expectation::visible("#results")).await?;
    /// page.wait_until(Expectation::all([
    ///     Expectation::url_contains("/dashboard"),
    ///     Expectation::visible("role:main"),
    /// ]))
    /// .timeout(Duration::from_secs(10))
    /// .await?;
    /// # Ok(()) }
    /// ```
    pub fn wait_until(&self, expectation: Expectation) -> WaitUntil<'_> {
        WaitUntil {
            page: self,
            expectation,
            timeout: self.action_defaults.timeout,
        }
    }

    /// Wait for the loaded top document's fetch/XHR requests to finish and stay
    /// idle for `idle`. Includes response bodies and requests started
    /// before this call. `WebSockets`, workers and subframes are outside this scope.
    /// Newly attached, previously untracked tabs require a full navigation or
    /// reload first; Eoka never reloads automatically. The timeout bounds the
    /// complete wait, including any pending header cleanup.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.click("text:Load more").await?;
    /// page.wait_for_network_idle(Duration::from_millis(500), Duration::from_secs(10))
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub async fn wait_for_network_idle(&self, idle: Duration, timeout: Duration) -> Result<()> {
        self.session.wait_for_network_idle(idle, timeout).await
    }
}

/// Retry `operation` up to `attempts` times (at least once), sleeping `delay`
/// between attempts.
///
/// Only errors for which [`Error::is_retryable`] holds are retried; any
/// other error is returned at once. Input is never repeated once it may have
/// landed: an action error is retried only when its receipt says nothing was
/// sent, and errors from raw [`Mouse`](crate::Mouse),
/// [`Keyboard`](crate::Keyboard) and [`Human`](crate::stealth::Human) input
/// are not retried. Other calls (`eval`, reads) are retried on transient
/// errors, so retry only work that is safe to repeat.
/// Once the attempts run out the error is `retry_exhausted`, carrying the last.
///
/// ```no_run
/// use std::time::Duration;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// let title = eoka::with_retry(3, Duration::from_millis(200), || page.title()).await?;
/// # Ok(()) }
/// ```
pub async fn with_retry<F, Fut, T>(attempts: u32, delay: Duration, operation: F) -> Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let attempts = attempts.max(1);
    let mut attempt = 1;
    loop {
        match operation().await {
            Ok(result) => return Ok(result),
            Err(error) if !error.is_retryable() => return Err(error),
            Err(error) if attempt >= attempts => {
                return Err(Error::retry_exhausted(attempts, error))
            }
            Err(_) => {
                attempt += 1;
                tokio::time::sleep(delay).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[tokio::test(start_paused = true)]
    async fn slow_command_cannot_overrun_poll_deadline() {
        let start = tokio::time::Instant::now();
        let result: Result<()> = poll(Duration::from_millis(100), "bounded".into(), || async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(Some(()))
        })
        .await;
        assert_eq!(result.unwrap_err().code(), ErrorCode::Timeout);
        assert_eq!(start.elapsed(), Duration::from_millis(100));
    }

    #[test]
    fn only_absence_and_document_changes_are_not_yet() {
        assert!(not_yet(&Error::element_not_found("missing")));
        assert!(not_yet(&Error::cdp(
            "Runtime.evaluate",
            -32000,
            "Execution context was destroyed."
        )));
        assert!(not_yet(&Error::cdp(
            "DOM.resolveNode",
            -32000,
            "Node with given id does not belong to the document"
        )));
        // The locator engine's error for a world that stayed replaced.
        assert!(not_yet(&crate::error::classify::world_replaced()));
        assert!(!not_yet(&Error::transport("disconnected")));
        // An invalid CSS selector fails the locator query, not the wait.
        assert!(!not_yet(&Error::invalid_argument("invalid locator query")));
        // A pinned node that is gone never comes back.
        assert!(!not_yet(&Error::coded(
            ErrorCode::TargetStale,
            "pinned element no longer refers to a live node"
        )));
        assert!(!not_yet(&Error::coded(
            ErrorCode::AmbiguousTarget,
            "locator matched multiple elements"
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn poll_treats_a_navigation_race_as_not_yet() {
        let calls = AtomicU32::new(0);
        let value = poll(Duration::from_secs(1), "raced".into(), || async {
            if calls.fetch_add(1, Ordering::SeqCst) < 3 {
                Err(Error::cdp(
                    "Runtime.evaluate",
                    -32000,
                    "Cannot find context with specified id",
                ))
            } else {
                Ok(Some(7))
            }
        })
        .await
        .unwrap();
        assert_eq!(value, 7);

        // A race that never ends stops at the deadline, with backoff between checks.
        let calls = AtomicU32::new(0);
        let start = tokio::time::Instant::now();
        let error = poll::<(), _, _>(Duration::from_millis(200), "raced".into(), || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(Error::cdp(
                "Runtime.evaluate",
                -32000,
                "Execution context was destroyed.",
            ))
        })
        .await
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::Timeout);
        assert_eq!(error.message(), "raced");
        assert_eq!(start.elapsed(), Duration::from_millis(200));
        // 10 + 20 + 50 * n: checks at 0, 10, 30, 80, 130, 180ms.
        assert_eq!(calls.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn poll_ends_at_once_on_an_operational_error() {
        let error = poll::<(), _, _>(Duration::from_secs(5), "never".into(), || async {
            Err(Error::transport("disconnected"))
        })
        .await
        .unwrap_err();
        assert_eq!(error.code(), ErrorCode::Transport);
    }
}
