//! Native browser download events. File placement and job policy belong to callers.

use crate::{
    cdp::{transport::CdpEvent, Transport},
    Error, ErrorCode, Result, TargetId,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{broadcast, OwnedSemaphorePermit, Semaphore};

/// A native download beginning in a browser frame.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct DownloadBeginning {
    /// Initiating frame.
    pub frame_id: crate::FrameId,
    /// Chrome's download identifier and staging filename.
    pub guid: crate::DownloadId,
    /// Resource URL; may contain secrets and must not be logged verbatim.
    pub url: String,
    /// Untrusted display name, never a safe filesystem path.
    pub suggested_filename: String,
}

/// Native transfer progress. Completion still requires local file verification.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct DownloadProgress {
    /// Chrome's download identifier.
    pub guid: crate::DownloadId,
    /// Bytes received, as reported by Chrome.
    pub received_bytes: f64,
    /// Expected bytes; zero can mean unknown.
    pub total_bytes: f64,
    /// Native transfer state.
    pub state: NativeDownloadState,
}

/// Chrome's transfer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum NativeDownloadState {
    /// Transfer continues.
    InProgress,
    /// Chrome finished; the caller must check the file.
    Completed,
    /// Transfer was interrupted or canceled.
    Canceled,
}

/// A browser-level download event.
#[derive(Clone)]
#[non_exhaustive]
pub enum DownloadEvent {
    /// A new download has begun.
    Beginning(DownloadBeginning),
    /// An existing download has changed state.
    Progress(DownloadProgress),
}

/// Exclusive ownership of native download configuration for one browser.
/// Subscribe before triggering input. Explicitly stop before changing directories.
/// Dropping schedules bounded restoration; a failed restore blocks future watchers.
///
/// # Examples
///
/// ```no_run
/// use eoka::{DownloadEvent, NativeDownloadState};
/// use std::time::Duration;
/// # async fn example(browser: eoka::Browser, page: eoka::Page) -> eoka::Result<()> {
/// let staging = std::env::temp_dir().join("eoka-downloads");
/// std::fs::create_dir_all(&staging)?;
/// let mut watch = browser.watch_downloads(&staging).await?;
/// page.locator("a[download]").click().await?;
/// while let Some(event) = watch.next_event_timeout(Duration::from_secs(30)).await? {
///     match event {
///         DownloadEvent::Beginning(begin) => println!("started {}", begin.guid),
///         DownloadEvent::Progress(p) if p.state == NativeDownloadState::Completed => {
///             // The file is staging/<guid>; verify it before trusting it.
///             println!("finished {}", p.guid);
///             break;
///         }
///         _ => {}
///     }
/// }
/// watch.stop().await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// Dropping the watch schedules restoration of the default download behavior on
/// a background task (5s bound). If that restoration fails, or no Tokio runtime
/// is available, the browser refuses later watchers.
pub struct DownloadWatch {
    transport: Arc<Transport>,
    /// The `browserContextId` whose downloads this watch configures and
    /// reports (`None`: the default context; every download is reported).
    context: Option<String>,
    /// Downloads of this watch's context, by GUID. Chrome tells every
    /// client of a browser about every download.
    own: HashSet<String>,
    /// A download that began, kept until its context is known, so a
    /// dropped `next_event` loses nothing.
    unresolved: Option<DownloadBeginning>,
    /// Targets seen opening in this watch's context, so a download from a
    /// popup that closed before it could be looked up still counts.
    members: HashSet<String>,
    events: broadcast::Receiver<Arc<CdpEvent>>,
    permit: Option<OwnedSemaphorePermit>,
    /// Whether [`Transport::download_watches`] counts this watch.
    counted: bool,
    openers: HashMap<String, String>,
    /// The last targets that closed, oldest first; older ones are forgotten.
    closed: VecDeque<String>,
}

/// Closed targets a watch remembers. A popup that only starts a download can
/// be gone before Chrome reports the download.
const CLOSED_TARGETS: usize = 256;

/// Windows `canonicalize` returns `\\?\` paths, which Chrome does not
/// accept as a download directory; give it the plain form.
pub(crate) fn without_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    match path
        .to_str()
        .filter(|_| cfg!(windows))
        .and_then(plain_windows_path)
    {
        Some(plain) => plain.into(),
        None => path,
    }
}

fn plain_windows_path(text: &str) -> Option<String> {
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return Some(format!(r"\\{share}"));
    }
    text.strip_prefix(r"\\?\")
        .filter(|local| local.chars().nth(1) == Some(':'))
        .map(str::to_owned)
}

impl DownloadWatch {
    pub(crate) async fn begin(
        transport: Arc<Transport>,
        slot: Arc<Semaphore>,
        context: Option<String>,
        directory: &Path,
    ) -> Result<Self> {
        let permit = slot.try_acquire_owned().map_err(|_| {
            Error::coded(
                ErrorCode::DownloadBusy,
                "download configuration unavailable",
            )
        })?;
        let directory = without_verbatim_prefix(std::fs::canonicalize(directory)?);
        if !directory.is_dir() {
            return Err(Error::invalid_argument(
                "Download directory is not a directory",
            ));
        }
        let mut watch = Self {
            events: transport.events(),
            transport,
            context,
            own: HashSet::new(),
            unresolved: None,
            members: HashSet::new(),
            permit: Some(permit),
            counted: false,
            openers: HashMap::new(),
            closed: VecDeque::new(),
        };
        watch.transport.ensure_target_discovery().await?;
        let mut behavior = json!({
            "behavior": "allowAndName", "downloadPath": directory, "eventsEnabled": true,
        });
        if let Some(context) = &watch.context {
            behavior["browserContextId"] = context.as_str().into();
        }
        {
            let mut watches = watch.transport.download_watches.lock().await;
            *watches += 1;
            watch.counted = true;
            watch
                .transport
                .send::<_, Value>("Browser.setDownloadBehavior", &behavior)
                .await?;
        }
        Ok(watch)
    }

    /// Read the next native event. Event loss and disconnection are errors.
    ///
    /// This waits as long as the browser stays connected and starts no
    /// download, but it never outlives the browser: once the connection
    /// closes (the browser exits or [`Browser::close`](crate::Browser::close)
    /// runs) it returns a `transport` error within about a second. Use
    /// [`next_event_timeout`](Self::next_event_timeout) for a deadline.
    ///
    /// Cancel-safe: dropping the future (for example in `tokio::select!` or
    /// `tokio::time::timeout`) loses no event; the next call sees it.
    pub async fn next_event(&mut self) -> Result<DownloadEvent> {
        loop {
            if let Some(begin) = self.unresolved.clone() {
                let own = self.owns_frame(begin.frame_id.as_str()).await?;
                self.unresolved = None;
                if own {
                    self.own.insert(begin.guid.as_str().to_owned());
                    return Ok(DownloadEvent::Beginning(begin));
                }
            }
            if self.transport.is_closed() {
                return Err(Error::transport("Download event transport disconnected"));
            }
            let message =
                match tokio::time::timeout(Duration::from_secs(1), self.events.recv()).await {
                    Err(_) => continue,
                    Ok(Err(error)) => {
                        return Err(Error::transport(format!("Download event loss: {error}")))
                    }
                    Ok(Ok(message)) => message,
                };
            let CdpEvent { method, params, .. } = &*message;
            match method.as_str() {
                "Target.targetCreated" | "Target.targetInfoChanged" => {
                    if let (Some(context), Some(target)) = (
                        self.context.as_deref(),
                        params["targetInfo"]["targetId"].as_str(),
                    ) {
                        if params["targetInfo"]["browserContextId"] == context {
                            self.members.insert(target.to_owned());
                        }
                    }
                    if let (Some(target), Some(opener)) = (
                        params["targetInfo"]["targetId"].as_str(),
                        params["targetInfo"]["openerId"].as_str(),
                    ) {
                        self.openers
                            .entry(target.into())
                            .or_insert_with(|| opener.into());
                    }
                }
                "Target.targetDestroyed" => {
                    if let Some(target) = params["targetId"].as_str() {
                        self.target_closed(target);
                    }
                }
                "Browser.downloadWillBegin" => {
                    let begin = DownloadBeginning::deserialize(params)?;
                    if self.context.is_none() {
                        return Ok(DownloadEvent::Beginning(begin));
                    }
                    self.unresolved = Some(begin);
                }
                "Browser.downloadProgress" => {
                    let progress = DownloadProgress::deserialize(params)?;
                    if self.context.is_none() || self.own.contains(progress.guid.as_str()) {
                        return Ok(DownloadEvent::Progress(progress));
                    }
                }
                _ => {}
            }
        }
    }

    /// Note that `target` closed, and forget the oldest closed target past
    /// [`CLOSED_TARGETS`]. What that one opened now counts as opened by its
    /// opener, so popups still open keep their earlier ancestors.
    fn target_closed(&mut self, target: &str) {
        if !self.members.contains(target) && !self.openers.contains_key(target) {
            return;
        }
        self.closed.push_back(target.to_owned());
        if self.closed.len() <= CLOSED_TARGETS {
            return;
        }
        let Some(oldest) = self.closed.pop_front() else {
            return;
        };
        self.members.remove(&oldest);
        if let Some(opener) = self.openers.remove(&oldest) {
            for other in self.openers.values_mut().filter(|other| **other == oldest) {
                other.clone_from(&opener);
            }
        }
    }

    /// Whether `frame` is in this watch's context: a target seen opening
    /// there, or a page or out-of-process iframe that names it; any other
    /// frame is looked up in the frame trees of the context's pages.
    async fn owns_frame(&self, frame: &str) -> Result<bool> {
        let Some(context) = self.context.as_deref() else {
            return Ok(true);
        };
        if self.members.contains(frame) {
            return Ok(true);
        }
        if let Ok(info) = self.transport.target_info(frame).await {
            return Ok(info["targetInfo"]["browserContextId"] == context);
        }
        let targets = self
            .transport
            .send::<_, Value>("Target.getTargets", &json!({}))
            .await?;
        let pages = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|info| info["type"] == "page" && info["browserContextId"] == context)
            .filter_map(|info| info["targetId"].as_str());
        for page in pages {
            let session = match self.transport.attach_to_target(page).await {
                Ok(session) => session,
                // Closed since Chrome listed it, like a popup that only
                // starts a download.
                Err(error) if error.raised_by_chrome() => continue,
                Err(error) => return Err(error),
            };
            let tree = self
                .transport
                .send_to_session_str::<_, Value>(&session, "Page.getFrameTree", &json!({}))
                .await;
            let _ = self.transport.detach_session(&session).await;
            if tree.is_ok_and(|tree| frame_tree_has(&tree["frameTree"], frame)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// [`next_event`](Self::next_event) with a deadline: `Ok(None)` when no
    /// event arrived within `timeout`. Disconnection and event loss are still
    /// errors.
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<DownloadEvent>> {
        match tokio::time::timeout(timeout, self.next_event()).await {
            Ok(event) => event.map(Some),
            Err(_) => Ok(None),
        }
    }

    /// Whether observed target creation linked this popup to an ancestor target.
    /// Retains ancestry after popup closure, for the last 256 targets that
    /// closed; unrelated same-process frames are not targets.
    pub fn has_opener_ancestor(&self, target_id: &TargetId, ancestor_id: &TargetId) -> bool {
        let mut target = target_id.as_str();
        for _ in 0..16 {
            let Some(opener) = self.openers.get(target) else {
                return false;
            };
            if *ancestor_id == **opener {
                return true;
            }
            target = opener;
        }
        false
    }

    /// Cancel a GUID observed through this watcher. Does not delete published files.
    pub async fn cancel(&self, guid: &crate::DownloadId) -> Result<()> {
        send_bounded(
            &self.transport,
            "Browser.cancelDownload",
            &json!({"guid": guid}),
            "Download cancellation timed out",
        )
        .await
    }

    /// Restore default browser download behavior and release exclusive ownership.
    pub async fn stop(mut self) -> Result<()> {
        let result = restore(&self.transport, self.context.as_deref(), &mut self.counted).await;
        if let Some(permit) = self.permit.take() {
            if result.is_err() {
                permit.semaphore().close();
            }
        }
        result
    }
}

fn frame_tree_has(tree: &Value, frame: &str) -> bool {
    tree["frame"]["id"] == frame
        || tree["childFrames"]
            .as_array()
            .is_some_and(|children| children.iter().any(|child| frame_tree_has(child, frame)))
}

/// `counted` is whether [`Transport::download_watches`] counts the watch that ends.
async fn restore(transport: &Transport, context: Option<&str>, counted: &mut bool) -> Result<()> {
    let mut watches = transport.download_watches.lock().await;
    if std::mem::take(counted) {
        *watches = watches.saturating_sub(1);
    }
    let mut behavior = json!({"behavior": "default", "eventsEnabled": *watches > 0});
    if let Some(context) = context {
        behavior["browserContextId"] = context.into();
    }
    send_bounded(
        transport,
        "Browser.setDownloadBehavior",
        &behavior,
        "Download configuration restoration timed out",
    )
    .await
}

/// Sends a browser command, giving up after five seconds.
async fn send_bounded(
    transport: &Transport,
    method: &str,
    params: &Value,
    timeout_message: &'static str,
) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(5),
        transport.send::<_, Value>(method, params),
    )
    .await
    .map_err(|_| Error::timeout(timeout_message))?
    .map(drop)
}

impl Drop for DownloadWatch {
    fn drop(&mut self) {
        let Some(permit) = self.permit.take() else {
            return;
        };
        let transport = self.transport.clone();
        let context = self.context.take();
        let mut counted = self.counted;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if restore(&transport, context.as_deref(), &mut counted)
                    .await
                    .is_err()
                {
                    permit.semaphore().close();
                }
                drop(permit);
            });
        } else {
            permit.semaphore().close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cdp::test_peer::{self, send_json};
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn download_directories_lose_the_windows_verbatim_prefix() {
        assert_eq!(
            plain_windows_path(r"\\?\C:\Users\a\dl").as_deref(),
            Some(r"C:\Users\a\dl")
        );
        assert_eq!(
            plain_windows_path(r"\\?\UNC\host\share\dl").as_deref(),
            Some(r"\\host\share\dl")
        );
        assert_eq!(plain_windows_path(r"\\?\Volume{x}\dl"), None);
        assert_eq!(plain_windows_path("/tmp/dl"), None);
    }

    async fn peer(reject_restore: bool) -> (Arc<Transport>, tokio::task::JoinHandle<()>) {
        let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(2), true).await;
        let task = tokio::spawn(async move {
            while let Some(Ok(Message::Text(text))) = peer.next().await {
                let command: Value = serde_json::from_str(&text).unwrap();
                if command["params"]["behavior"] == "allowAndName" {
                    send_json(&mut peer, json!({"method":"Browser.downloadWillBegin","params":{"frameId":"frame","guid":"guid","url":"https://example.test/file","suggestedFilename":"../../unsafe"}})).await;
                }
                if command["params"]["guid"] == "flood" {
                    for _ in 0..crate::cdp::transport::EVENT_CHANNEL_CAPACITY * 2 {
                        send_json(&mut peer, json!({"method":"Browser.downloadProgress","params":{"guid":"guid","receivedBytes":1,"totalBytes":2,"state":"inProgress"}})).await;
                    }
                }
                let response = if reject_restore && command["params"]["behavior"] == "default" {
                    json!({"id":command["id"],"error":{"code":-32000,"message":"restore failed"}})
                } else {
                    json!({"id":command["id"],"result":{}})
                };
                send_json(&mut peer, response).await;
            }
        });
        (Arc::new(transport), task)
    }

    #[tokio::test]
    async fn subscribes_before_configuration_and_excludes_competing_watchers() {
        let (transport, task) = peer(false).await;
        let slot = Arc::new(Semaphore::new(1));
        let mut watch =
            DownloadWatch::begin(transport.clone(), slot.clone(), None, &std::env::temp_dir())
                .await
                .unwrap();
        let event = watch.next_event().await.unwrap();
        assert!(matches!(event, DownloadEvent::Beginning(begin) if begin.guid == "guid"));
        assert!(
            DownloadWatch::begin(transport.clone(), slot.clone(), None, &std::env::temp_dir())
                .await
                .is_err()
        );
        watch.cancel(&"flood".into()).await.unwrap();
        assert!(watch.next_event().await.is_err());
        watch.stop().await.unwrap();
        let watch = DownloadWatch::begin(transport, slot.clone(), None, &std::env::temp_dir())
            .await
            .unwrap();
        drop(watch);
        let _permit = tokio::time::timeout(Duration::from_secs(2), slot.acquire())
            .await
            .unwrap()
            .unwrap();
        task.abort();
    }

    #[tokio::test]
    async fn a_page_that_closes_during_the_lookup_does_not_end_the_watch() {
        let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(2), true).await;
        let task = tokio::spawn(async move {
            let page = |id: &str| json!({"targetId":id,"type":"page","browserContextId":"own"});
            while let Some(Ok(Message::Text(text))) = peer.next().await {
                let command: Value = serde_json::from_str(&text).unwrap();
                let target = &command["params"]["targetId"];
                let gone =
                    json!({"error":{"code":-32602,"message":"No target with given id found"}});
                let mut reply = match command["method"].as_str().unwrap() {
                    "Target.getTargetInfo" => gone,
                    "Target.attachToTarget" if target == "closed" => gone,
                    "Target.attachToTarget" => json!({"result":{"sessionId":"open"}}),
                    "Target.getTargets" => {
                        json!({"result":{"targetInfos":[page("closed"), page("open")]}})
                    }
                    "Page.getFrameTree" => {
                        json!({"result":{"frameTree":{"frame":{"id":"frame"}}}})
                    }
                    _ => json!({"result":{}}),
                };
                reply["id"] = command["id"].clone();
                if let Some(session) = command.get("sessionId") {
                    reply["sessionId"] = session.clone();
                }
                send_json(&mut peer, reply).await;
                if command["params"]["behavior"] == "allowAndName" {
                    send_json(&mut peer, json!({"method":"Browser.downloadWillBegin","params":{"frameId":"frame","guid":"guid","url":"https://example.test/file","suggestedFilename":"file"}})).await;
                }
            }
        });
        let slot = Arc::new(Semaphore::new(1));
        let context = Some("own".to_owned());
        let mut watch =
            DownloadWatch::begin(Arc::new(transport), slot, context, &std::env::temp_dir())
                .await
                .unwrap();
        let event = watch.next_event().await.unwrap();
        assert!(matches!(event, DownloadEvent::Beginning(begin) if begin.guid == "guid"));
        task.abort();
    }

    // The watch gave up with "ancestry limit exceeded" at the 257th popup.
    #[tokio::test]
    async fn a_watch_outlives_hundreds_of_popups_and_keeps_ancestry() {
        let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(5), true).await;
        let task = tokio::spawn(async move {
            while let Some(Ok(Message::Text(text))) = peer.next().await {
                let command: Value = serde_json::from_str(&text).unwrap();
                send_json(&mut peer, json!({"id":command["id"],"result":{}})).await;
                if command["params"]["behavior"] != "allowAndName" {
                    continue;
                }
                let opened = |id: &str, opener: &str| json!({"method":"Target.targetCreated","params":{"targetInfo":{"targetId":id,"openerId":opener,"browserContextId":"own"}}});
                let changed = |id: &str, opener: &str| json!({"method":"Target.targetInfoChanged","params":opened(id, opener)["params"]});
                let closed =
                    |id: &str| json!({"method":"Target.targetDestroyed","params":{"targetId":id}});
                send_json(&mut peer, opened("between", "main")).await;
                send_json(&mut peer, opened("open", "between")).await;
                send_json(&mut peer, closed("between")).await;
                for popup in 0..400 {
                    let popup = format!("popup{popup}");
                    send_json(&mut peer, opened(&popup, "main")).await;
                    send_json(&mut peer, closed(&popup)).await;
                }
                send_json(&mut peer, changed("open", "between")).await;
                send_json(&mut peer, json!({"method":"Browser.downloadWillBegin","params":{"frameId":"popup399","guid":"guid","url":"https://example.test/file","suggestedFilename":"file"}})).await;
            }
        });
        let slot = Arc::new(Semaphore::new(1));
        let context = Some("own".to_owned());
        let mut watch =
            DownloadWatch::begin(Arc::new(transport), slot, context, &std::env::temp_dir())
                .await
                .unwrap();
        let event = watch.next_event().await.unwrap();
        assert!(matches!(event, DownloadEvent::Beginning(begin) if begin.guid == "guid"));
        let from_main = |id: &str| {
            watch.has_opener_ancestor(&TargetId::from(id.to_owned()), &"main".to_owned().into())
        };
        assert!(from_main("popup399"), "a popup that just closed");
        assert!(from_main("open"), "an open popup whose opener is forgotten");
        assert!(!from_main("popup0"), "a popup that closed long ago");
        assert_eq!(watch.openers.len(), CLOSED_TARGETS + 1);
        assert_eq!(watch.members.len(), CLOSED_TARGETS + 1);
        task.abort();
    }

    #[tokio::test]
    async fn restoration_failure_closes_slot_and_disconnect_is_reported() {
        let (transport, task) = peer(true).await;
        let slot = Arc::new(Semaphore::new(1));
        let mut watch =
            DownloadWatch::begin(transport.clone(), slot.clone(), None, &std::env::temp_dir())
                .await
                .unwrap();
        watch.next_event().await.unwrap();
        assert!(watch.stop().await.is_err());
        assert!(slot.is_closed());
        let slot = Arc::new(Semaphore::new(1));
        let mut watch = DownloadWatch::begin(transport, slot, None, &std::env::temp_dir())
            .await
            .unwrap();
        watch.next_event().await.unwrap();
        task.abort();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), watch.next_event())
                .await
                .unwrap()
                .is_err()
        );
    }
}
