//! Document commands on a CDP session.

use super::Session;
use crate::cdp::types::*;
use crate::Result;
use std::sync::atomic::{AtomicU64, Ordering};

/// A per-call Runtime object group, released (best effort) on drop so remote
/// objects do not accumulate in the page for the document's lifetime.
pub(crate) struct ObjectGroup {
    session: Session,
    pub(crate) name: String,
    active: bool,
}

impl ObjectGroup {
    pub(crate) fn new(session: &Session) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            session: session.clone(),
            name: format!("eoka-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            active: true,
        }
    }

    /// Release now and report the outcome; dropping releases in the background.
    pub(crate) async fn release(mut self) -> Result<()> {
        release_group(&self.session, &self.name).await?;
        self.active = false;
        Ok(())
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
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !self.active {
            return;
        }
        let session = self.session.clone();
        let name = std::mem::take(&mut self.name);
        // A navigated or closed page has already discarded the group.
        runtime.spawn(async move { drop(release_group(&session, &name).await) });
    }
}

impl Session {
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

    pub(crate) async fn evaluate_in_context(
        &self,
        expression: &str,
        context_id: i64,
        await_promise: bool,
    ) -> Result<RuntimeEvaluateResult> {
        self.send(
            "Runtime.evaluate",
            &RuntimeEvaluate {
                await_promise,
                context_id: Some(context_id),
                expression,
                object_group: None,
                return_by_value: true,
            },
        )
        .await
    }

    /// Evaluate `expression` in `context_id` without awaiting, keeping the
    /// result as a remote object in `object_group`.
    pub(crate) async fn evaluate_object_in_context(
        &self,
        expression: &str,
        context_id: i64,
        object_group: &str,
    ) -> Result<RuntimeEvaluateResult> {
        self.send(
            "Runtime.evaluate",
            &RuntimeEvaluate {
                await_promise: false,
                context_id: Some(context_id),
                expression,
                object_group: Some(object_group),
                return_by_value: false,
            },
        )
        .await
    }

    /// Evaluate a JavaScript expression and return the result by value,
    /// awaiting a promise result when `await_promise` is set.
    pub(crate) async fn evaluate(
        &self,
        expression: &str,
        await_promise: bool,
    ) -> Result<RuntimeEvaluateResult> {
        self.send(
            "Runtime.evaluate",
            &RuntimeEvaluate {
                await_promise,
                context_id: None,
                expression,
                object_group: None,
                return_by_value: true,
            },
        )
        .await
    }
}
