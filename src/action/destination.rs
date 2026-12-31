use std::collections::{HashMap, HashSet};

use futures_util::future::{select, Either};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::time::Instant;

use super::runner::Seen;
use crate::error::classify::{cdp_failure, is_navigation_race, CdpFailure};
use crate::util::LockExt;
use crate::{cdp::transport::CdpEvent, Destination, Error, ErrorCode, Expectation, Page, Result};

pub(super) struct DestinationWatch {
    origin: Page,
    scope: Destination,
    events: broadcast::Receiver<std::sync::Arc<CdpEvent>>,
    existing: HashSet<String>,
    candidates: HashMap<String, Option<Page>>,
    origin_closed: bool,
}

impl DestinationWatch {
    pub(super) async fn begin(origin: &Page, scope: Destination) -> Result<Self> {
        let events = origin.session().transport().events();
        origin
            .session()
            .transport()
            .ensure_target_discovery()
            .await?;
        let existing = target_infos(origin)
            .await?
            .iter()
            .filter_map(|info| info["targetId"].as_str().map(str::to_owned))
            .collect();
        Ok(Self {
            origin: origin.clone(),
            scope,
            events,
            existing,
            candidates: HashMap::new(),
            origin_closed: false,
        })
    }

    /// Rebuilds candidates and the origin's liveness from `Target.getTargets`.
    async fn rescan(&mut self) -> Result<()> {
        let mut live = HashSet::new();
        for info in target_infos(&self.origin).await? {
            let Some(id) = info["targetId"].as_str() else {
                continue;
            };
            live.insert(id.to_owned());
            self.consider(&info)?;
        }
        self.candidates.retain(|id, _| live.contains(id));
        if !live.contains(self.origin.target_id().as_str()) {
            self.origin_closed = true;
        }
        Ok(())
    }

    /// Adds the target `info` describes if it is a new child tab of the origin.
    fn consider(&mut self, info: &Value) -> Result<()> {
        let Some(id) = info["targetId"].as_str() else {
            return Ok(());
        };
        if info["type"] != "page"
            || info["openerId"] != self.origin.target_id().as_str()
            || self.existing.contains(id)
        {
            return Ok(());
        }
        if self.candidates.len() >= 32 && !self.candidates.contains_key(id) {
            return Err(Error::coded(
                ErrorCode::AmbiguousDestination,
                "too many new child tabs",
            ));
        }
        self.candidates.entry(id.into()).or_insert(None);
        Ok(())
    }

    pub(super) async fn check(
        &mut self,
        expect: &Expectation,
        seen: &Seen,
        since: Instant,
    ) -> Result<Option<String>> {
        loop {
            match self.events.try_recv().as_deref() {
                Ok(CdpEvent { method, params, .. })
                    if method == "Target.targetCreated" || method == "Target.targetInfoChanged" =>
                {
                    self.consider(&params["targetInfo"])?;
                }
                Ok(CdpEvent { method, params, .. }) if method == "Target.targetDestroyed" => {
                    if let Some(id) = params["targetId"].as_str() {
                        if id == self.origin.target_id().as_str() {
                            self.origin_closed = true;
                        }
                        self.candidates.remove(id);
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => break,
                // Busy browsers can outrun the shared event buffer. The
                // dropped events may have announced a child tab, so rebuild
                // the candidate set from Chrome's target list.
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "destination events lagged; rescanning targets");
                    self.rescan().await?;
                }
                Err(broadcast::error::TryRecvError::Closed) => return Err(stream_lost()),
            }
        }
        let mut matches = Vec::new();
        if self.scope != Destination::NewTab && !self.origin_closed {
            match observe(&self.origin, expect, Some(seen), since).await? {
                Observation::Matches => matches.push(self.origin.target_id().as_str().to_owned()),
                Observation::Closed => self.origin_closed = true,
                Observation::Pending => {}
            }
        }
        let mut closed = Vec::new();
        for (id, page) in &mut self.candidates {
            if page.is_none() {
                let session = match self.origin.session().attach_frame_target(id).await {
                    Ok(session) => session,
                    Err(error) if matches!(lifecycle_error(&error), Some(Observation::Closed)) => {
                        closed.push(id.clone());
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                *page = Some(Page::new(session, self.origin.config.clone()));
            }
            if let Some(page) = page {
                match observe(page, expect, None, since).await? {
                    // The blank page a script opens first and sends on later.
                    Observation::Matches if still_blank(page).await => {}
                    Observation::Matches => matches.push(id.clone()),
                    Observation::Closed => closed.push(id.clone()),
                    Observation::Pending => {}
                }
            }
        }
        for id in closed {
            self.candidates.remove(&id);
        }
        if matches.len() > 1 {
            return Err(Error::coded(
                ErrorCode::AmbiguousDestination,
                "multiple pages match; select a tab explicitly",
            ));
        }
        Ok(matches.pop())
    }
}

/// Whether a new tab shows nothing yet: `about:blank`, and no script has
/// written a document into it. If the page is leaving, that decides.
async fn still_blank(page: &Page) -> bool {
    let blank = "() => location.href === 'about:blank' && !document.body?.childNodes.length";
    match super::call_in_top_world(page.session(), blank, &[]).await {
        Ok(blank) => blank == Value::Bool(true),
        Err(error) => is_navigation_race(&error),
    }
}

async fn target_infos(page: &Page) -> Result<Vec<Value>> {
    let mut targets: Value = page
        .session()
        .transport()
        .send("Target.getTargets", &json!({}))
        .await?;
    match targets["targetInfos"].take() {
        Value::Array(infos) => Ok(infos),
        _ => Err(Error::cdp_msg("Target list unavailable")),
    }
}

fn stream_lost() -> Error {
    Error::transport_io(
        "Destination event stream lost",
        std::io::Error::other(broadcast::error::RecvError::Closed),
    )
}

enum Observation {
    Matches,
    Pending,
    Closed,
}

async fn observe(
    page: &Page,
    expect: &Expectation,
    seen: Option<&Seen>,
    since: Instant,
) -> Result<Observation> {
    let mut events = page.session().transport().events();
    let destroyed = async {
        loop {
            match events.recv().await.as_deref() {
                Ok(CdpEvent { method, params, .. })
                    if method == "Target.targetDestroyed"
                        && params["targetId"] == page.target_id().as_str() =>
                {
                    return Ok(Observation::Closed);
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return Err(stream_lost()),
            }
        }
    };
    let document = page.document();
    let observation = std::pin::pin!(page.observe_expectation(expect, since));
    let destroyed = std::pin::pin!(destroyed);
    let result = select(observation, destroyed).await;
    match result {
        Either::Left((result, _)) => match result {
            Ok(observed) => {
                if let Some(seen) = seen {
                    *seen.lock_unpoisoned() = observed.seen;
                }
                Ok(if observed.holds {
                    Observation::Matches
                } else {
                    Observation::Pending
                })
            }
            // A new document's process replaced the page's under the check, or
            // the tab closed: that has its own event.
            Err(error)
                if is_navigation_race(&error) || page.held_by_navigation(&error, document) =>
            {
                Ok(Observation::Pending)
            }
            Err(error) => lifecycle_error(&error).ok_or(error),
        },
        Either::Right((result, _)) => result,
    }
}

fn lifecycle_error(error: &Error) -> Option<Observation> {
    match cdp_failure(error)? {
        CdpFailure::SessionGone => Some(Observation::Closed),
        CdpFailure::ContextLost => Some(Observation::Pending),
        CdpFailure::NodeGone | CdpFailure::NotRendered => None,
    }
}

impl Drop for DestinationWatch {
    fn drop(&mut self) {
        let sessions: Vec<_> = self
            .candidates
            .values()
            .filter_map(|p| p.as_ref().map(|p| p.session().clone()))
            .collect();
        crate::util::spawn_detached(async move {
            for session in sessions {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(2), session.detach()).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer::{self, send_json};
    use crate::cdp::Connection;
    use futures_util::StreamExt;
    use std::{sync::Arc, time::Duration};
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn target_destruction_interrupts_an_unanswered_observation() {
        let (transport, mut socket) = test_peer::connect(None, Duration::from_secs(30), true).await;
        let peer = tokio::spawn(async move {
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                let command: Value = serde_json::from_str(&text).unwrap();
                let response = match command["method"].as_str().unwrap() {
                    "Target.attachToTarget" => {
                        json!({"id":command["id"],"result":{"sessionId":"origin-session"}})
                    }
                    // The readiness check's first command, in its isolated world.
                    "Page.createIsolatedWorld" | "Runtime.callFunctionOn" => {
                        json!({"method":"Target.targetDestroyed","params":{"targetId":"origin"}})
                    }
                    method => panic!("unexpected command: {method}"),
                };
                send_json(&mut socket, response).await;
            }
        });
        let connection = Connection::new(transport);
        let page = Page::new(
            connection.attach_to_target("origin").await.unwrap(),
            Arc::default(),
        );
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            observe(&page, &Expectation::DocumentReady, None, Instant::now()),
        )
        .await;
        connection.transport().close().await.unwrap();
        peer.await.unwrap();
        assert!(matches!(result, Ok(Ok(Observation::Closed))));
    }

    #[tokio::test]
    async fn a_check_that_a_process_swap_ended_is_not_a_closed_tab() {
        let (transport, mut socket) = test_peer::connect(None, Duration::from_secs(30), true).await;
        let peer = tokio::spawn(async move {
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                let command: Value = serde_json::from_str(&text).unwrap();
                let response = if command["method"] == "Target.attachToTarget" {
                    json!({"id":command["id"],"result":{"sessionId":"origin-session"}})
                } else {
                    json!({"id":command["id"],"error":{
                        "code":-32000,"message":"Inspected target navigated or closed"
                    }})
                };
                send_json(&mut socket, response).await;
            }
        });
        let connection = Connection::new(transport);
        let page = Page::new(
            connection.attach_to_target("origin").await.unwrap(),
            Arc::default(),
        );
        let result = observe(&page, &Expectation::DocumentReady, None, Instant::now()).await;
        connection.transport().close().await.unwrap();
        peer.await.unwrap();
        assert!(matches!(result, Ok(Observation::Pending)));
    }
}
