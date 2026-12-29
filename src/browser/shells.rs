//! Origin shells: hidden tabs whose document eoka serves itself, so
//! [`Browser::fetch`](crate::Browser::fetch) can send requests from any origin
//! without loading or rendering a page of it.

use super::SessionSetup;
use crate::cdp::types::TargetInfo;
use crate::cdp::{Connection, Session};
use crate::error::{ErrorCode, Result};
use crate::fetch::{http_origin, FetchRequest, FetchResponse};
use crate::page::{classify_navigation, NavigationStart, Page};
use crate::util::LockExt;
use futures_util::future::{join, join_all, select, try_join, Either};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{broadcast::error::RecvError, watch, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Shells kept open between requests, per browser or context. Each is a
/// renderer process of about 11 MB; more stay open only while in use, or
/// when requests return to sites whose shell was closed (see [`Tabs::limit`]).
const KEPT: usize = 16;

/// The most shells kept for requests that go round many sites. A round of one
/// site more opens a tab for every request, so this is well past a usual round.
const MOST_KEPT: usize = 160;

/// How long a shell past [`KEPT`] stays unused. A round of [`MOST_KEPT`] new
/// sites, one after another over a 100ms link, takes about this long.
const ROUND: Duration = Duration::from_secs(180);

/// Shells opened at the same time, per browser or context.
const OPENING: usize = 16;

/// How long [`Shells::close`] waits for shells still opening. They stop at
/// once, but Chrome has yet to name and close the tabs it was asked for: two
/// round trips, and a busy machine takes seconds to open a round of tabs.
const CLOSE_GRACE: Duration = Duration::from_secs(15);

/// How long a request nobody waits for any more counts as running: `fetch.js`
/// aborts it after 25s, and Chrome may run a hidden tab's timers late.
const ABANDONED: Duration = Duration::from_secs(30);

/// One shell page per origin, opened on first use. Past [`Tabs::limit`], the
/// least recently used idle ones are closed; what a site stored (cookies,
/// cache) belongs to the browser context and outlives them.
#[derive(Clone)]
pub(crate) struct Shells {
    tabs: Arc<Mutex<Tabs>>,
    slots: Arc<Semaphore>,
    /// True once [`Shells::close`] ran: a shell that is opening stops.
    closed: Arc<watch::Sender<bool>>,
}

impl Default for Shells {
    fn default() -> Self {
        Self {
            tabs: Arc::default(),
            slots: Arc::new(Semaphore::new(OPENING)),
            closed: Arc::new(watch::Sender::new(false)),
        }
    }
}

struct Tabs {
    /// Least recently used first.
    open: Vec<Shell>,
    /// How many of them to keep, from [`KEPT`] to [`MOST_KEPT`]. It grows by
    /// one for each request to a site whose shell was closed only for want of
    /// room, so going once through any number of sites never keeps more.
    limit: usize,
    /// Sites whose shell was closed for want of room and when it was last
    /// used, oldest first: those that [`MOST_KEPT`] shells would still hold.
    crowded_out: VecDeque<(String, Instant)>,
    /// Held per origin while its shell opens, so none gets two.
    opening: HashMap<String, Weak<tokio::sync::Mutex<()>>>,
    /// Target ids of shells no request can get any more, until they are gone.
    closing: HashSet<String>,
    /// Closes shells past [`KEPT`] when no request comes for a [`ROUND`].
    trimming: Option<Trimming>,
}

impl Default for Tabs {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            limit: KEPT,
            crowded_out: VecDeque::new(),
            opening: HashMap::new(),
            closing: HashSet::new(),
            trimming: None,
        }
    }
}

/// A pending trim. It holds the connection, so it ends with its `Tabs`.
struct Trimming(JoinHandle<()>);

impl Drop for Trimming {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Shell {
    origin: String,
    page: Page,
    /// Every running request holds a clone, taken under the `Tabs` lock: a
    /// count of 1 seen under that lock means idle until it is released.
    in_use: Arc<()>,
    last_used: Instant,
}

/// Keeps a shell open while its request runs. Dropped without
/// [`finish`](Self::finish), when the caller gave up on a request that Chrome
/// may still be sending, it holds the shell for [`ABANDONED`].
struct Lease(Option<Arc<()>>);

impl Lease {
    fn finish(mut self) {
        self.0 = None;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(in_use) = self.0.take() {
            crate::util::spawn_detached(async move {
                tokio::time::sleep(ABANDONED).await;
                drop(in_use);
            });
        }
    }
}

impl Tabs {
    fn lease(&mut self, origin: &str) -> Option<(Page, Lease)> {
        let at = self.open.iter().position(|shell| shell.origin == origin)?;
        let mut shell = self.open.remove(at);
        shell.last_used = Instant::now();
        let leased = (shell.page.clone(), Lease(Some(Arc::clone(&shell.in_use))));
        self.open.push(shell);
        Some(leased)
    }

    /// Take the shell at `at` out of use, to be closed.
    fn retire(&mut self, at: usize) -> String {
        let id = self.open.remove(at).page.target_id().as_str().to_owned();
        self.closing.insert(id.clone());
        id
    }

    /// Add the shell just opened for `origin`, in use while the result lives.
    fn add(&mut self, origin: String, page: Page) -> Arc<()> {
        if let Some(at) = self.crowded_out.iter().position(|(o, _)| *o == origin) {
            let returned = self.crowded_out.remove(at);
            if returned.is_some_and(|(_, last_used)| last_used.elapsed() < ROUND) {
                self.limit = (self.limit + 1).min(MOST_KEPT);
            }
        }
        let in_use = Arc::new(());
        self.open.push(Shell {
            origin,
            page,
            in_use: Arc::clone(&in_use),
            last_used: Instant::now(),
        });
        in_use
    }

    /// Take idle shells past the limit out of use, to be closed. The limit
    /// falls back to [`KEPT`] as shells go unused for a [`ROUND`].
    fn retire_idle(&mut self) -> Vec<String> {
        let mut retired = Vec::new();
        while self.open.len() > KEPT {
            let idle = |shell: &Shell| Arc::strong_count(&shell.in_use) == 1;
            let Some(at) = self.open.iter().position(idle) else {
                break;
            };
            let Some(shell) = self.open.get(at) else {
                break;
            };
            let last_used = shell.last_used;
            if last_used.elapsed() >= ROUND {
                self.limit = KEPT.max(self.open.len() - 1).min(self.limit);
            }
            if self.open.len() <= self.limit {
                break;
            }
            self.crowded_out
                .push_back((shell.origin.clone(), last_used));
            retired.push(self.retire(at));
        }
        let remembered = MOST_KEPT.saturating_sub(self.open.len());
        let forgotten = self.crowded_out.len().saturating_sub(remembered);
        self.crowded_out.drain(..forgotten);
        retired
    }

    /// The lock that `origin`'s shell opens under.
    fn opening(&mut self, origin: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.opening.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = self.opening.get(origin).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::default();
        self.opening
            .insert(origin.to_owned(), Arc::downgrade(&lock));
        lock
    }

    fn ids(&self) -> HashSet<String> {
        let open = self.open.iter().map(|shell| shell.page.target_id());
        open.map(|id| id.as_str().to_owned())
            .chain(self.closing.iter().cloned())
            .collect()
    }
}

impl Shells {
    /// Send `request` from a shell at its referrer's origin (or its own).
    pub(crate) async fn fetch(
        &self,
        connection: &Connection,
        setup: &SessionSetup,
        browser_context: Option<&str>,
        request: &FetchRequest,
    ) -> Result<FetchResponse> {
        let target = http_origin(&request.url)?;
        let origin = match &request.referrer {
            Some(referrer) => http_origin(referrer)?,
            None => target,
        };
        let (page, lease) = self
            .page(connection, setup, browser_context, &origin)
            .await?;
        let response = page.fetch(request).await;
        match response.as_ref().map_err(crate::Error::code) {
            // The command got no answer, so the request may still run.
            Err(ErrorCode::Timeout | ErrorCode::Unresponsive) => drop(lease),
            Err(ErrorCode::TargetClosed | ErrorCode::TargetCrashed) => {
                lease.finish();
                self.forget(connection, &page);
            }
            _ => lease.finish(),
        }
        trim(&self.tabs, connection);
        response
    }

    async fn page(
        &self,
        connection: &Connection,
        setup: &SessionSetup,
        browser_context: Option<&str>,
        origin: &str,
    ) -> Result<(Page, Lease)> {
        if let Some(leased) = self.tabs.lock_unpoisoned().lease(origin) {
            return Ok(leased);
        }
        let lock = self.tabs.lock_unpoisoned().opening(origin);
        let opening = lock.lock_owned().await;
        if let Some(leased) = self.tabs.lock_unpoisoned().lease(origin) {
            return Ok(leased);
        }
        let slot = Arc::clone(&self.slots).acquire_owned().await;
        let slot = slot.map_err(|_| shells_closed())?;
        // A task of its own, so a caller that gives up leaves neither a tab
        // nobody closes nor one half set up: the next request finds it ready.
        let (tabs, connection) = (Arc::clone(&self.tabs), connection.clone());
        let (setup, origin) = (setup.clone(), origin.to_owned());
        let closed = self.closed.subscribe();
        let browser_context = browser_context.map(str::to_owned);
        let opened = tokio::spawn(async move {
            let opened = open(&tabs, &connection, &setup, browser_context, origin, closed).await;
            drop((opening, slot));
            opened
        });
        let (page, in_use) = opened.await.map_err(|_| shells_closed())??;
        Ok((page, Lease(Some(in_use))))
    }

    /// Drop a shell that closed or crashed, so the next request opens another.
    fn forget(&self, connection: &Connection, page: &Page) {
        let retired = {
            let mut tabs = self.tabs.lock_unpoisoned();
            let gone = |shell: &Shell| shell.page.target_id() == page.target_id();
            let at = tabs.open.iter().position(gone);
            at.map(|at| tabs.retire(at))
        };
        close_retired(&self.tabs, connection, retired);
    }

    /// The browser's targets without the shells. One can retire and close
    /// while Chrome answers, so those known before the question count too.
    pub(crate) async fn other_targets(&self, connection: &Connection) -> Result<Vec<TargetInfo>> {
        let mut shells = self.tabs.lock_unpoisoned().ids();
        let mut targets = connection.get_targets().await?;
        shells.extend(self.tabs.lock_unpoisoned().ids());
        targets.retain(|target| !shells.contains(&target.target_id));
        Ok(targets)
    }

    /// Close every shell, and those still opening as soon as they are open.
    pub(crate) async fn close(&self, connection: &Connection) {
        let ids = {
            let mut tabs = self.tabs.lock_unpoisoned();
            let ids = tabs.ids();
            *tabs = Tabs::default();
            // Under the lock: a shell is either in `ids` or finds this set.
            self.closed.send_replace(true);
            ids
        };
        let closing = join_all(ids.iter().map(|id| connection.close_target(id)));
        let slots = u32::try_from(OPENING).unwrap_or(u32::MAX);
        let opening = tokio::time::timeout(CLOSE_GRACE, self.slots.acquire_many(slots));
        drop(join(closing, opening).await);
    }
}

fn shells_closed() -> crate::Error {
    crate::Error::transport("The browser closed while a tab for the request opened")
}

/// Open the shell for `origin` and add it to `tabs`. It stays in use while
/// the returned handle lives.
async fn open(
    tabs: &Arc<Mutex<Tabs>>,
    connection: &Connection,
    setup: &SessionSetup,
    browser_context: Option<String>,
    origin: String,
    mut closed: watch::Receiver<bool>,
) -> Result<(Page, Arc<()>)> {
    if *closed.borrow() {
        return Err(shells_closed());
    }
    // An inactive tab that never takes focus: nobody looks at it.
    let target_id = connection
        .create_target("about:blank", browser_context.as_deref(), false, true)
        .await?;
    let url = format!("{origin}/");
    let serve = async {
        let session = connection.attach_to_target(&target_id).await?;
        serve_blank(&session, setup, &url).await?;
        Ok(Page::new(session, Arc::clone(&setup.config)))
    };
    let closing = closed.wait_for(|closed| *closed);
    let served = match select(std::pin::pin!(serve), std::pin::pin!(closing)).await {
        Either::Left((served, _)) => served,
        // The tab only has to go: setting it up takes several round trips.
        Either::Right(_) => Err(shells_closed()),
    };
    let added = served.and_then(|page| {
        let mut tabs = tabs.lock_unpoisoned();
        if *closed.borrow() {
            return Err(shells_closed());
        }
        Ok((page.clone(), tabs.add(origin, page)))
    });
    match added {
        Ok(opened) => {
            trim(tabs, connection);
            Ok(opened)
        }
        Err(error) => {
            super::discard_target(connection, &target_id).await;
            Err(error)
        }
    }
}

/// Close idle shells past the limit now, and those past [`KEPT`] once no
/// request has come for a [`ROUND`].
fn trim(tabs: &Arc<Mutex<Tabs>>, connection: &Connection) {
    let retired = {
        let mut open = tabs.lock_unpoisoned();
        let retired = open.retire_idle();
        open.trimming = (open.open.len() > KEPT)
            .then(|| {
                let (tabs, connection) = (Arc::downgrade(tabs), connection.clone());
                crate::util::spawn_detached(async move {
                    tokio::time::sleep(ROUND).await;
                    if let Some(tabs) = tabs.upgrade() {
                        trim(&tabs, &connection);
                    }
                })
            })
            .flatten()
            .map(Trimming);
        retired
    };
    close_retired(tabs, connection, retired);
}

/// Close retired shells without making the request that retired them wait.
/// Chrome answers a close before the target is gone, so a shell stays listed
/// until it is; one that fails to close stays for good, and
/// [`Shells::close`] tries it again.
fn close_retired(
    tabs: &Arc<Mutex<Tabs>>,
    connection: &Connection,
    ids: impl IntoIterator<Item = String>,
) {
    for id in ids {
        let (tabs, connection) = (Arc::clone(tabs), connection.clone());
        crate::util::spawn_detached(async move {
            if connection.close_target(&id).await.is_err() {
                return;
            }
            for _ in 0..100 {
                if connection.transport().target_info(&id).await.is_err() {
                    tabs.lock_unpoisoned().closing.remove(&id);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }
}

/// The shell's document, base64: an empty page whose icon is inline, so
/// Chrome does not request `/favicon.ico` from the site.
const BLANK: &str = "PCFkb2N0eXBlIGh0bWw+PGxpbmsgcmVsPWljb24gaHJlZj1kYXRhOiw+";

/// Set up a new tab, navigate it to `url` and answer the document request with
/// an empty page, so nothing reaches the site and nothing renders. Service
/// workers are bypassed, so neither the document nor later requests go through
/// one. Commands that do not need each other's replies go out together: a
/// remote Chrome costs a round trip per step, not per command.
async fn serve_blank(session: &Session, setup: &SessionSetup, url: &str) -> Result<()> {
    let transport = session.transport();
    let (sender, mut pauses) = tokio::sync::mpsc::channel(4);
    transport.install_request_route(session.session_id(), sender, Arc::default())?;
    let answering = {
        let session = session.clone();
        // Ends when the route is removed and its sender dropped.
        async move {
            while let Some(pause) = pauses.recv().await {
                let fulfilled = session
                    .send::<_, Value>(
                        "Fetch.fulfillRequest",
                        &json!({
                            "requestId": pause.params["requestId"],
                            "responseCode": 200,
                            "responseHeaders": [{"name": "content-type", "value": "text/html"}],
                            "body": BLANK,
                        }),
                    )
                    .await;
                // Never let the real document load in its place.
                if fulfilled.is_err() {
                    drop(
                        session
                            .send::<_, Value>(
                                "Fetch.failRequest",
                                &json!({"requestId": pause.params["requestId"], "errorReason": "Aborted"}),
                            )
                            .await,
                    );
                }
            }
        }
    };
    crate::util::spawn_detached(answering);
    let opened = async {
        let pattern =
            json!({"urlPattern": url, "resourceType": "Document", "requestStage": "Request"});
        let bypass = json!({ "bypass": true });
        // `fetch.js` reads each body itself: Chrome need not keep any.
        let network = json!({"maxPostDataSize":1,"maxTotalBufferSize":0,"maxResourceBufferSize":0});
        let requests = try_join(
            session.send::<_, Value>("Network.enable", &network),
            session.send::<_, Value>("Network.setBypassServiceWorker", &bypass),
        );
        // `apply` may set interception too, so it goes first.
        let (applied, requests, intercepted) = futures_util::future::join3(
            setup.apply(session, true, false),
            requests,
            transport.set_request_interception(session.session_id(), Some(vec![pattern])),
        )
        .await;
        applied.and(requests.map(drop)).and(intercepted)?;
        commit(session, url).await
    }
    .await;
    transport.remove_request_route(session.session_id());
    opened?;
    try_join(
        transport.set_request_interception(session.session_id(), None),
        crate::action::open_top_world(session),
    )
    .await
    .map(drop)
}

/// Navigate to `url` and wait until its document replaced the current one.
async fn commit(session: &Session, url: &str) -> Result<()> {
    let mut events = session.transport().subscribe();
    let reply: Value = session
        .send("Page.navigate", &json!({ "url": url }))
        .await?;
    let start = classify_navigation(false, reply["errorText"].as_str())?;
    let (NavigationStart::Commit, Some(loader)) = (start, reply["loaderId"].as_str()) else {
        return Err(not_loaded());
    };
    let committed = async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if event.session_id.as_ref() == Some(session.session_id())
                        && event.method == "Page.frameNavigated"
                        && event.params["frame"]["loaderId"] == loader
                    {
                        return Ok(());
                    }
                }
                // The commit may be among the events that were dropped.
                Err(RecvError::Lagged(_)) => {
                    let current = session.get_frame_tree().await?.frame;
                    if current.loader_id.as_deref() == Some(loader) {
                        return Ok(());
                    }
                }
                Err(RecvError::Closed) => return Err(shells_closed()),
            }
        }
    };
    // A tab that crashes or closes here never commits.
    tokio::time::timeout(session.transport().command_timeout(), committed)
        .await
        .unwrap_or_else(|_| Err(not_loaded()))
}

fn not_loaded() -> crate::Error {
    crate::Error::transport("The tab for the request did not load its document")
}

#[cfg(test)]
mod tests;
