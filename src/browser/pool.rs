//! A warm pool of launched browsers, so opening a session doesn't wait for
//! Chrome to start.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::Browser;
use crate::error::{Error, ErrorCode, Result};
use crate::util::LockExt;
use crate::BrowserConfig;

/// Browsers launched ahead of time with one [`BrowserConfig`], so
/// [`acquire`](Self::acquire) hands one over at once instead of waiting for
/// Chrome to start (and for geo alignment's lookup, when enabled).
///
/// Each acquired browser is the caller's own: closing or dropping it ends
/// it, and is never returned to the pool, so no state leaks between users.
/// After each `acquire` the pool launches a replacement in the background
/// to stay at its size. When the pool is empty, `acquire` launches one
/// itself and returns that launch's error, if any.
///
/// Every browser is a separate Chrome process with its own fresh profile
/// (cookies, storage, cache) and its own canvas and audio noise seed. The
/// rest of the identity (user agent, screen, GPU) is the same for every
/// browser in the pool: the host's, or what the config sets. For many agents that only need separate cookies and
/// storage, [`Browser::new_context`] is cheaper.
///
/// Dropping the pool, or [`close`](Self::close), ends its idle browsers;
/// browsers already acquired are unaffected.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let pool = eoka::BrowserPool::new(eoka::BrowserConfig::default(), 4).await?;
/// let browser = pool.acquire().await?; // ready at once while the pool is warm
/// let page = browser.new_page("https://example.com").await?;
/// browser.close().await?; // never returned to the pool
/// pool.close().await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Dropping the pool stops refilling and drops its idle browsers, which kills
/// their Chrome processes (see [`Browser`]'s Drop). A launch still in flight
/// closes its browser when it finishes. Browsers already acquired are yours and
/// are unaffected. [`close`](Self::close) does the same but closes idle
/// browsers gracefully and reports errors.
pub struct BrowserPool {
    inner: Arc<Inner>,
}

struct Inner {
    config: BrowserConfig,
    size: usize,
    idle: Mutex<VecDeque<Browser>>,
    launching: AtomicUsize,
    closed: AtomicBool,
}

impl BrowserPool {
    /// Launch `size` browsers with `config` concurrently and keep them
    /// ready. Fails, closing those that started, if any launch fails.
    ///
    /// `config.launch.profile` must be [`crate::Profile::Ephemeral`]: a
    /// durable profile belongs to one Chrome at a time.
    pub async fn new(config: BrowserConfig, size: usize) -> Result<Self> {
        if config.launch.profile.user_data_dir().is_some() {
            return Err(Error::coded(
                ErrorCode::InvalidArgument,
                "BrowserPool needs fresh profiles; use Profile::Ephemeral",
            ));
        }
        let launches = (0..size).map(|_| Browser::launch_configured(config.clone()));
        let mut idle = VecDeque::with_capacity(size);
        let mut failure = None;
        for result in futures_util::future::join_all(launches).await {
            match result {
                Ok(browser) => idle.push_back(browser),
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        if let Some(error) = failure {
            for browser in idle {
                let _ = browser.close().await;
            }
            return Err(error);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                size,
                idle: Mutex::new(idle),
                launching: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
            }),
        })
    }

    /// Take a ready browser, or launch one when none is ready, and start a
    /// replacement in the background. A browser whose Chrome exited while
    /// idle is skipped.
    pub async fn acquire(&self) -> Result<Browser> {
        let ready = loop {
            let next = self.inner.idle.lock_unpoisoned().pop_front();
            match next {
                Some(browser) if browser.connection.transport().is_closed() => {}
                other => break other,
            }
        };
        refill(&self.inner);
        match ready {
            Some(browser) => Ok(browser),
            None => Browser::launch_configured(self.inner.config.clone()).await,
        }
    }

    /// Browsers ready to hand over now.
    pub fn idle(&self) -> usize {
        self.inner.idle.lock_unpoisoned().len()
    }

    /// The number of ready browsers the pool keeps.
    pub fn size(&self) -> usize {
        self.inner.size
    }

    /// Close the idle browsers and stop refilling. Browsers still launching
    /// close when they finish.
    pub async fn close(self) -> Result<()> {
        let idle: Vec<Browser> = {
            let mut idle = self.inner.idle.lock_unpoisoned();
            self.inner.closed.store(true, Ordering::Release);
            idle.drain(..).collect()
        };
        let mut first_error = None;
        for browser in idle {
            if let Err(error) = browser.close().await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// Launch browsers in the background until ready plus launching reaches the
/// pool's size. A failed launch is logged and not retried here; the next
/// `acquire` launches inline and reports it.
fn refill(inner: &Arc<Inner>) {
    loop {
        if inner.closed.load(Ordering::Acquire) {
            return;
        }
        let ready = inner.idle.lock_unpoisoned().len();
        let launching = inner.launching.load(Ordering::Acquire);
        if ready + launching >= inner.size {
            return;
        }
        if inner
            .launching
            .compare_exchange(
                launching,
                launching + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            continue;
        }
        let task = Arc::clone(inner);
        let spawned = crate::util::spawn_detached(async move {
            let launched = Browser::launch_configured(task.config.clone()).await;
            // Count the browser as idle before it stops counting as launching,
            // so a concurrent refill never sees the pool short and launches
            // one too many. `closed` is read under the idle lock, which
            // `close` and Drop hold while setting it.
            let unwanted = match launched {
                Ok(browser) => {
                    let mut idle = task.idle.lock_unpoisoned();
                    if task.closed.load(Ordering::Acquire) {
                        Some(browser)
                    } else {
                        idle.push_back(browser);
                        None
                    }
                }
                Err(error) => {
                    tracing::warn!("BrowserPool refill launch failed: {error}");
                    None
                }
            };
            task.launching.fetch_sub(1, Ordering::AcqRel);
            if let Some(browser) = unwanted {
                let _ = browser.close().await;
            }
        });
        if spawned.is_none() {
            inner.launching.fetch_sub(1, Ordering::AcqRel);
            return;
        }
    }
}

impl std::fmt::Debug for BrowserPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserPool")
            .field("size", &self.inner.size)
            .field("idle", &self.idle())
            .field("launching", &self.inner.launching.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl Drop for BrowserPool {
    fn drop(&mut self) {
        // Dropping an owned Browser ends its Chrome.
        let idle = {
            let mut idle = self.inner.idle.lock_unpoisoned();
            self.inner.closed.store(true, Ordering::Release);
            std::mem::take(&mut *idle)
        };
        drop(idle);
    }
}
