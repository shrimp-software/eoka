//! Tells when a page that reopened its document is there to be used.
//!
//! After `document.open()` the document is loading again until
//! `document.close()`, which pages forget. Chrome reports no end then, so one
//! left open counts as there once nothing it still waits for is on its way.

use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;

use super::MAX_ACTIVE;

/// For a script that still writes to the document or is about to close it.
const GRACE: Duration = Duration::from_millis(500);

pub(super) struct Reopened {
    /// When it was opened, or the last of `blocking` arrived.
    since: Instant,
    /// Scripts and styles requested since, which can hold the parser up.
    blocking: HashSet<String>,
}

impl Reopened {
    pub(super) fn new() -> Self {
        Self {
            since: Instant::now(),
            blocking: HashSet::new(),
        }
    }

    pub(super) fn event(&mut self, method: &str, params: &Value, top_frame: &str) {
        let Some(id) = params["requestId"].as_str() else {
            return;
        };
        match method {
            "Network.requestWillBeSent"
                if params["frameId"] == top_frame
                    && matches!(params["type"].as_str(), Some("Script" | "Stylesheet"))
                    && self.blocking.len() < MAX_ACTIVE =>
            {
                self.blocking.insert(id.to_owned());
            }
            "Network.loadingFinished" | "Network.loadingFailed" if self.blocking.remove(id) => {
                self.since = Instant::now();
            }
            _ => {}
        }
    }

    /// `last_activity` is that of the document's own fetches.
    pub(super) fn settled(&self, last_activity: Instant) -> bool {
        self.blocking.is_empty() && self.since.max(last_activity).elapsed() >= GRACE
    }
}
