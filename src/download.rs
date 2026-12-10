//! Native browser download events. File placement and job policy belong to callers.

use crate::{
    cdp::{transport::CdpEvent, Transport},
    Error, ErrorCode, Result, TargetId,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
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
/// Dropping the watch schedules restoration of the resting download behavior
/// (the launch's [`download_dir`](crate::LaunchOptions::download_dir), else
/// Chrome's default) on a background task (5s bound). If that restoration
/// fails, or no Tokio runtime is available, the browser refuses later
/// watchers.
pub struct DownloadWatch {
    transport: Arc<Transport>,
    /// The launch's download directory, restored when the watch ends.
    resting: Option<PathBuf>,
    events: broadcast::Receiver<Arc<CdpEvent>>,
    permit: Option<OwnedSemaphorePermit>,
    openers: HashMap<String, String>,
}

impl DownloadWatch {
    pub(crate) async fn begin(
        transport: Arc<Transport>,
        slot: Arc<Semaphore>,
        directory: &Path,
        resting: Option<PathBuf>,
    ) -> Result<Self> {
        let permit = slot.try_acquire_owned().map_err(|_| {
            Error::coded(
                ErrorCode::DownloadBusy,
                "download configuration unavailable",
            )
        })?;
        let directory = download_directory(directory)?;
        let watch = Self {
            events: transport.subscribe(),
            transport,
            resting,
            permit: Some(permit),
            openers: HashMap::new(),
        };
        watch.transport.ensure_target_discovery().await?;
        watch
            .transport
            .send::<_, Value>(
                "Browser.setDownloadBehavior",
                &json!({
                    "behavior": "allowAndName", "downloadPath": directory, "eventsEnabled": true,
                }),
            )
            .await?;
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
                    if let (Some(target), Some(opener)) = (
                        params["targetInfo"]["targetId"].as_str(),
                        params["targetInfo"]["openerId"].as_str(),
                    ) {
                        if self.openers.len() >= 256 && !self.openers.contains_key(target) {
                            return Err(Error::transport(
                                "Download target ancestry limit exceeded",
                            ));
                        }
                        self.openers.insert(target.into(), opener.into());
                    }
                }
                "Browser.downloadWillBegin" => {
                    return Ok(DownloadEvent::Beginning(DownloadBeginning::deserialize(
                        params,
                    )?))
                }
                "Browser.downloadProgress" => {
                    return Ok(DownloadEvent::Progress(DownloadProgress::deserialize(
                        params,
                    )?))
                }
                _ => {}
            }
        }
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
    /// Retains ancestry after popup closure; unrelated same-process frames are not targets.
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

    /// Restore the resting download behavior (the launch's
    /// [`download_dir`](crate::LaunchOptions::download_dir), else Chrome's
    /// default) and release exclusive ownership.
    pub async fn stop(mut self) -> Result<()> {
        let result = rest_downloads(&self.transport, self.resting.as_deref()).await;
        if let Some(permit) = self.permit.take() {
            if result.is_err() {
                permit.semaphore().close();
            }
        }
        result
    }
}

/// `path` canonicalized, if it names an existing directory.
pub(crate) fn download_directory(path: &Path) -> Result<PathBuf> {
    let directory = std::fs::canonicalize(path).map_err(|error| {
        Error::invalid_argument(format!(
            "Download directory {} is not usable: {error}",
            path.display()
        ))
    })?;
    if !directory.is_dir() {
        return Err(Error::invalid_argument(format!(
            "Download directory {} is not a directory",
            path.display()
        )));
    }
    Ok(without_verbatim_prefix(directory))
}

/// Windows canonical paths start with `\\?\`, which Chrome's download
/// path does not accept; the same path without it does.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if let Some(local) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(local);
        }
    }
    path
}

/// Save page-started downloads of the default context in `directory`
/// (canonical, from [`download_directory`]), or let Chrome pick its own
/// folder when `None`.
pub(crate) async fn rest_downloads(transport: &Transport, directory: Option<&Path>) -> Result<()> {
    let params = match directory {
        Some(directory) => {
            json!({"behavior": "allow", "downloadPath": directory, "eventsEnabled": false})
        }
        None => json!({"behavior": "default", "eventsEnabled": false}),
    };
    send_bounded(
        transport,
        "Browser.setDownloadBehavior",
        &params,
        "Download configuration timed out",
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
        let resting = self.resting.take();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if rest_downloads(&transport, resting.as_deref())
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
            DownloadWatch::begin(transport.clone(), slot.clone(), &std::env::temp_dir(), None)
                .await
                .unwrap();
        let event = watch.next_event().await.unwrap();
        assert!(matches!(event, DownloadEvent::Beginning(begin) if begin.guid == "guid"));
        assert!(
            DownloadWatch::begin(transport.clone(), slot.clone(), &std::env::temp_dir(), None)
                .await
                .is_err()
        );
        watch.cancel(&"flood".into()).await.unwrap();
        assert!(watch.next_event().await.is_err());
        watch.stop().await.unwrap();
        let watch = DownloadWatch::begin(transport, slot.clone(), &std::env::temp_dir(), None)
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
    async fn restoration_failure_closes_slot_and_disconnect_is_reported() {
        let (transport, task) = peer(true).await;
        let slot = Arc::new(Semaphore::new(1));
        let mut watch =
            DownloadWatch::begin(transport.clone(), slot.clone(), &std::env::temp_dir(), None)
                .await
                .unwrap();
        watch.next_event().await.unwrap();
        assert!(watch.stop().await.is_err());
        assert!(slot.is_closed());
        let slot = Arc::new(Semaphore::new(1));
        let mut watch = DownloadWatch::begin(transport, slot, &std::env::temp_dir(), None)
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
