//! Document commands on a CDP session.

use super::Session;
use crate::cdp::types::*;
use crate::Result;
use std::sync::atomic::{AtomicU64, Ordering};

/// A per-call Runtime object group, released in the background on drop so
/// remote objects do not accumulate in the page for the document's lifetime.
pub(crate) struct ObjectGroup {
    session: Session,
    pub(crate) name: String,
}

impl ObjectGroup {
    pub(crate) fn new(session: &Session) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            session: session.clone(),
            name: format!("eoka-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
        }
    }
}

async fn release_group(session: &Session, name: &str) -> Result<()> {
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        session.send::<_, serde_json::Value>(
            "Runtime.releaseObjectGroup",
            &serde_json::json!({ "objectGroup": name }),
        ),
    )
    .await
    .map_err(|_| crate::Error::cdp_msg("Object group cleanup timed out"))??;
    Ok(())
}

impl Drop for ObjectGroup {
    fn drop(&mut self) {
        let session = self.session.clone();
        let name = std::mem::take(&mut self.name);
        // A navigated or closed page has already discarded the group.
        crate::util::spawn_detached(async move { drop(release_group(&session, &name).await) });
    }
}

impl Session {
    /// The boxes of a node of this session's process, in its viewport.
    pub(crate) async fn box_model(&self, backend_node_id: i64) -> Result<BoxModel> {
        let result: DOMGetBoxModelResult = self
            .send(
                "DOM.getBoxModel",
                &serde_json::json!({ "backendNodeId": backend_node_id }),
            )
            .await?;
        Ok(result.model)
    }

    /// Has every document this session loads run `source` first, in the world
    /// of [`create_isolated_world`](Self::create_isolated_world). Returns the
    /// identifier that [`remove_document_script`](Self::remove_document_script) takes.
    pub(crate) async fn add_document_script(&self, source: &str) -> Result<String> {
        #[derive(serde::Deserialize)]
        struct Script {
            identifier: String,
        }

        // Chrome runs scripts only for a session with Page on.
        self.send_void("Page.enable", &serde_json::json!({}))
            .await?;
        let script: Script = self
            .send(
                "Page.addScriptToEvaluateOnNewDocument",
                &serde_json::json!({ "source": source, "worldName": "eoka" }),
            )
            .await?;
        Ok(script.identifier)
    }

    pub(crate) async fn remove_document_script(&self, identifier: &str) -> Result<()> {
        self.send_void(
            "Page.removeScriptToEvaluateOnNewDocument",
            &serde_json::json!({ "identifier": identifier }),
        )
        .await
    }

    pub(crate) async fn create_isolated_world(&self, frame_id: &str) -> Result<i64> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct World {
            execution_context_id: i64,
        }

        let result: World = self
            .send(
                "Page.createIsolatedWorld",
                &serde_json::json!({
                    "frameId":frame_id, "worldName":"eoka", "grantUniveralAccess":false,
                }),
            )
            .await?;
        Ok(result.execution_context_id)
    }

    /// Evaluate a JavaScript expression and return the result by value,
    /// awaiting a promise result when `await_promise` is set. Without a
    /// `context_id` it runs in the page's main world.
    pub(crate) async fn evaluate(
        &self,
        expression: &str,
        context_id: Option<i64>,
        await_promise: bool,
    ) -> Result<RuntimeEvaluateResult> {
        // Chrome keeps what a script throws for the client until its group is
        // released or the document goes, whether or not the client looks.
        const THROWN: &str = "eoka-thrown";
        let result: RuntimeEvaluateResult = self
            .send(
                "Runtime.evaluate",
                &RuntimeEvaluate {
                    await_promise,
                    context_id,
                    expression,
                    object_group: Some(THROWN),
                    return_by_value: true,
                },
            )
            .await?;
        if result.exception_details.is_some() {
            let session = self.clone();
            crate::util::spawn_detached(async move {
                let group = serde_json::json!({ "objectGroup": THROWN });
                drop(
                    session
                        .send_void("Runtime.releaseObjectGroup", &group)
                        .await,
                );
            });
        }
        Ok(result)
    }
}
