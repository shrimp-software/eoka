//! Small helpers shared across modules: locking, detached tasks, deadlines,
//! redaction and private file writes.

use std::future::Future;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Locking that tolerates poisoning. eoka's shared state stays consistent
/// across a panicking holder, so the guard is recovered instead of propagating
/// the panic into unrelated callers.
pub(crate) trait LockExt<T> {
    fn lock_unpoisoned(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_unpoisoned(&self) -> MutexGuard<'_, T> {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Spawn `future` on the current Tokio runtime, if there is one. Used by
/// `Drop` implementations, which cannot await their asynchronous cleanup.
pub(crate) fn spawn_detached<F>(future: F) -> Option<JoinHandle<F::Output>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::runtime::Handle::try_current()
        .ok()
        .map(|runtime| runtime.spawn(future))
}

/// [`spawn_detached`], after running the future up to its first wait. A command
/// it sends is then queued ahead of whatever the caller sends next.
pub(crate) fn spawn_started<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let mut future = Box::pin(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    if future.as_mut().poll(&mut context).is_pending() {
        spawn_detached(future);
    }
}

/// `start + timeout`, saturating a timeout too large for an `Instant` to
/// roughly 30 years, as `tokio::time::timeout` does.
pub(crate) fn deadline_after(start: Instant, timeout: Duration) -> Instant {
    start
        .checked_add(timeout)
        .unwrap_or_else(|| start + Duration::from_secs(86_400 * 365 * 30))
}

/// Prints in place of a secret in `Debug` output.
pub(crate) struct Redacted;

impl std::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Query strings and fragments often carry tokens.
pub(crate) fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// Atomically writes `contents` to `path`, readable only by the owner.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("Path has no file name"))?
        .to_string_lossy();
    let temporary = path.with_file_name(format!(".{name}.{:016x}.tmp", fastrand::u64(..)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(contents)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Whether no reader sees `c` in a text: a soft hyphen, a zero-width space or
/// join, or a mark that sets the direction of Hebrew or Arabic beside other text.
/// Same as `UNSEEN` in `action/unseen.js`.
pub(crate) fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{61C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Lowercase hexadecimal, two digits per byte.
#[cfg(any(feature = "patcher", feature = "cdp-proxy"))]
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// `text` with each `"\r\n"` and lone `"\r"` as `"\n"`: the one line break
/// text controls store, and the one typing inserts once.
pub(crate) fn line_feeds(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_feeds_turns_every_line_break_into_one_feed() {
        assert_eq!(line_feeds("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert!(matches!(line_feeds("plain"), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn deadline_after_saturates_oversized_timeouts() {
        let start = Instant::now();
        let short = Duration::from_secs(5);
        assert_eq!(deadline_after(start, short), start + short);
        assert!(deadline_after(start, Duration::MAX) > start + short);
    }

    #[test]
    fn lock_unpoisoned_recovers_a_poisoned_mutex() {
        let mutex = std::sync::Arc::new(Mutex::new(1));
        let poisoner = std::sync::Arc::clone(&mutex);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("poison");
        })
        .join();
        assert!(mutex.is_poisoned());
        assert_eq!(*mutex.lock_unpoisoned(), 1);
    }

    #[tokio::test]
    async fn spawn_started_runs_to_the_first_wait_at_once() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        spawn_started(async move {
            sender.send(1).unwrap();
            tokio::task::yield_now().await;
            sender.send(2).unwrap();
        });
        assert_eq!(receiver.try_recv(), Ok(1));
        assert_eq!(receiver.recv().await, Some(2));
    }

    #[test]
    fn spawn_detached_needs_a_runtime() {
        assert!(spawn_detached(async {}).is_none());
    }
}
