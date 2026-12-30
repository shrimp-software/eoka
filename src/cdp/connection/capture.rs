//! Screenshots that also arrive from a hidden tab.
//!
//! Chrome copies a hidden tab's picture when it next draws the window. The
//! tab's own new frame makes it draw, but often before the copy is asked for,
//! and then the picture waits for something else to change in the window: a
//! caret, a spinner, another tab's screenshot. With nothing moving there it
//! waited past the deadline. A screencast that starts on the tab wants a
//! first picture, so Chrome draws the window once more.
//!
//! More rarely Chrome loses the request of a tab that does draw. A second
//! screenshot then brings both pictures.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{json, Value};
use tokio::time::Instant;

use super::page::complete_command;
use crate::cdp::{types::PageCaptureScreenshot, Transport};
use crate::util::{spawn_detached, LockExt};
use crate::Result;

/// How long no screenshot of the browser may arrive before the window is
/// drawn again. While tabs take turns to arrive, the window is being drawn.
const LULL: Duration = Duration::from_millis(100);
/// How long one screenshot may take before a second one is taken.
const LATE: Duration = Duration::from_secs(2);

/// When a browser last sent a screenshot, or was last asked to draw for one.
#[derive(Default)]
pub(crate) struct LastPicture(Mutex<Option<Instant>>);

impl LastPicture {
    fn now(&self) {
        *self.0.lock_unpoisoned() = Some(Instant::now());
    }

    /// When a screenshot taken at `since` has seen none arrive for `lull`.
    fn quiet_at(&self, since: Instant, lull: Duration) -> Instant {
        let last = *self.0.lock_unpoisoned();
        last.map_or(since, |last| last.max(since)) + lull
    }
}

/// `Page.captureScreenshot`, to its native completion.
pub(super) async fn capture(
    transport: Arc<Transport>,
    session_id: &Arc<str>,
    target_id: &str,
    picture: &PageCaptureScreenshot,
) -> Result<Value> {
    let taken_at = Instant::now();
    let last = Arc::clone(&transport.windows.last_picture);
    // Each wait doubles: the page may be slow, and not have drawn yet.
    let way = transport.distance().unwrap_or_default();
    let (mut lull, mut late) = (LULL + way, LATE + way);
    // Weak: waiting for the picture must not keep the browser alive.
    let browser = Arc::downgrade(&transport);
    let mut shot = std::pin::pin!(complete_command(
        transport,
        session_id,
        "Page.captureScreenshot",
        picture,
    ));
    loop {
        let late_at = taken_at + late;
        let due = last.quiet_at(taken_at, lull).min(late_at);
        if let Ok(taken) = tokio::time::timeout_at(due, &mut shot).await {
            last.now();
            return taken;
        }
        let Some(transport) = browser.upgrade() else {
            return shot.await;
        };
        // On tasks of their own, which the picture need not wait for and
        // which always detach again.
        if Instant::now() >= late_at {
            late *= 2;
            spawn_detached(draw(transport, target_id.to_owned(), true));
        } else if Instant::now() >= last.quiet_at(taken_at, lull) {
            lull *= 2;
            spawn_detached(draw(transport, target_id.to_owned(), false));
        } else {
            continue; // Another tab's picture arrived meanwhile.
        }
        last.now();
    }
}

/// Make Chrome draw the window of `target_id`, unseen by its pages, and with
/// `again` take a second, coarse screenshot of it. All on a session of its
/// own: there it ends no screencast of the first session, and does not mix up
/// the emulated size that two screenshots of one session both restore.
async fn draw(transport: Arc<Transport>, target_id: String, again: bool) {
    let session = match transport.attach_to_target(&target_id).await {
        Ok(session) => session,
        Err(error) => {
            tracing::debug!(%error, "no session to draw the window of a late screenshot");
            return;
        }
    };
    let tell = |method, params: Value| {
        let (transport, session) = (&transport, &session);
        async move {
            let told = transport.send_to_session_str::<_, Value>(session, method, &params);
            if let Err(error) = told.await {
                tracing::debug!(%error, method, "the window of a late screenshot was not drawn");
            }
        }
    };
    let smallest = json!({"format": "jpeg", "maxWidth": 1, "maxHeight": 1});
    let start = tell("Page.startScreencast", smallest);
    if again {
        let coarse = json!({"format": "jpeg", "quality": 1});
        let second = tell("Page.captureScreenshot", coarse);
        // It may get lost as well.
        let _ = tokio::time::timeout(LATE, futures_util::future::join(start, second)).await;
        end(&transport, &session).await;
    } else {
        // Sent together, so a distant Chrome costs one more round trip.
        futures_util::future::join(start, end(&transport, &session)).await;
    }
}

/// End `session`, and with it its screencast.
async fn end(transport: &Transport, session: &str) {
    if let Err(error) = transport.detach_session(session).await {
        tracing::debug!(%error, "a session that drew the window was gone already");
    }
}
