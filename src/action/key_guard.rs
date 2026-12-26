//! Checks keys in the page when they are sent without waiting for answers.
//!
//! Sequential typing checks its target before each character, one round trip
//! each, so nothing is typed once the page has moved focus. To a distant
//! browser that is slow. There, characters go out on a clock and the same
//! check runs in the page: a listener in eoka's isolated world drops a key
//! before any page listener sees it, and every key after it, unless the target
//! can still be typed into and the page has had its turn since the character
//! before. Where the listener could miss a key there is no guard, and typing
//! waits for each answer.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use futures_util::future::{join3, try_join};
use serde_json::{json, Value};

use super::{
    locator::{call_value, Node},
    perform::actionability_changed,
};
use crate::{cdp::Session, Error, Page, Result};

const ARM: &str = concat!(
    "function(lifetime){return (",
    include_str!("key_guard.js"),
    ").call(this,",
    include_str!("input_target.js"),
    ",lifetime)}"
);
/// Drops the keys still on their way when a new document replaces the
/// target's, or loads in a frame, for its first `600ms`.
const IGNORE_KEYS: &str = "{const until=performance.now()+600;for(const type of ['keydown','keyup'])addEventListener(type,event=>{if(event.isTrusted&&performance.now()<until){event.preventDefault();event.stopImmediatePropagation()}},true)}";
/// The time in [`IGNORE_KEYS`]: longer than keys can be on their way.
const IGNORED_FOR: Duration = Duration::from_millis(600);

/// How long after its last sign of life the guard takes keys for its own.
const LIFETIME_MS: u32 = 5000;

pub(crate) struct KeyGuard {
    session: Session,
    object: String,
    group: String,
    script: NewDocuments,
}

/// [`IGNORE_KEYS`], registered. Dropping it unregisters the script, so an
/// action cancelled at any point does not leave later pages ignoring keys.
struct NewDocuments {
    session: Session,
    script: String,
    removed: AtomicBool,
}

impl NewDocuments {
    async fn ignore_keys(session: Session) -> Result<Self> {
        let source = json!({"source": IGNORE_KEYS, "worldName": "eoka"});
        let script: Value = session
            .send("Page.addScriptToEvaluateOnNewDocument", &source)
            .await?;
        Ok(Self {
            session,
            script: script["identifier"].as_str().unwrap_or_default().to_owned(),
            removed: AtomicBool::new(false),
        })
    }

    async fn remove(&self) {
        remove_script(&self.session, &self.script).await;
        self.removed.store(true, Ordering::Release);
    }
}

impl Drop for NewDocuments {
    fn drop(&mut self) {
        if !*self.removed.get_mut() {
            let (session, script) = (self.session.clone(), std::mem::take(&mut self.script));
            crate::util::spawn_detached(async move { remove_script(&session, &script).await });
        }
    }
}

async fn remove_script(session: &Session, script: &str) {
    let params = json!({"identifier": script});
    if let Err(error) = session
        .send::<_, Value>("Page.removeScriptToEvaluateOnNewDocument", &params)
        .await
    {
        tracing::debug!("removing the key guard's script failed: {error}");
    }
}

impl KeyGuard {
    /// A guard for keys typed into `node`, or `None` where one could miss a
    /// key.
    pub(super) async fn new(page: &Page, node: &Node) -> Result<Option<Self>> {
        if node.frame_id.is_some() {
            return Ok(None);
        }
        let session = page.session();
        let group = format!("eoka-keys-{}", fastrand::u64(..));
        let arm = json!({
            "objectId": node.object, "objectGroup": group, "functionDeclaration": ARM,
            "arguments": [{"value": LIFETIME_MS}], "returnByValue": false,
        });
        // The page's own window: Chrome lists only the listeners of the world
        // the object is from. `window` cannot be redefined, so this runs no
        // code of the page.
        let window = json!({"expression": "window", "objectGroup": group});
        let (object, window) = try_join(
            session.send::<_, Value>("Runtime.callFunctionOn", &arm),
            session.send::<_, Value>("Runtime.evaluate", &window),
        )
        .await?;
        call_value(&object)?;
        let object_id = |reply: &Value| reply["result"]["objectId"].as_str().map(str::to_owned);
        let (Some(object), Some(window)) = (object_id(&object), object_id(&window)) else {
            release(session, &group).await;
            return Ok(None);
        };
        let query = json!({"objectId": window});
        // Its own task, so that a script registered after this action was
        // cancelled is still unregistered.
        let script = tokio::spawn(NewDocuments::ignore_keys(session.clone()));
        let script = async {
            script.await.map_err(|error| {
                Error::transport_io("Key guard task failed", std::io::Error::other(error))
            })?
        };
        let (listeners, script) = try_join(
            session.send::<_, Value>("DOMDebugger.getEventListeners", &query),
            script,
        )
        .await?;
        let guard = Self {
            session: session.clone(),
            object,
            group,
            script,
        };
        // Capturing listeners on the window run in the order they were
        // added, so the page's would see a key before the guard drops it.
        let page_first = listeners["listeners"].as_array().is_none_or(|listeners| {
            listeners.iter().any(|listener| {
                listener["useCapture"] == true
                    && matches!(listener["type"].as_str(), Some("keydown" | "keyup"))
            })
        });
        if page_first {
            guard.remove().await;
            return Ok(None);
        }
        Ok(Some(guard))
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, body: &str) -> Result<T> {
        let reply: Value = self
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({"objectId": self.object, "functionDeclaration": body, "returnByValue": true}),
            )
            .await?;
        Ok(serde_json::from_value(call_value(&reply)?)?)
    }

    /// Start checking keys.
    pub(crate) async fn start(&self) -> Result<()> {
        self.call("function(){this.start();return null}").await
    }

    /// Whether the guard has dropped a key; also keeps it alive.
    pub(crate) async fn stopped(&self) -> Result<bool> {
        self.call("function(){return this.poll()}").await
    }

    /// Stop checking, once Chrome has answered every key. Returns how many
    /// characters reached the target; the guard dropped the others. `keys` is
    /// how many keydowns were sent.
    pub(crate) async fn finish(&self, keys: usize) -> Result<usize> {
        let (typed, seen): (usize, usize) = self.call("function(){return this.finish()}").await?;
        if seen < keys {
            // They may have landed elsewhere, so they are not typed again.
            return Err(actionability_changed(
                "some keys did not reach the input's document",
            ));
        }
        Ok(typed)
    }

    /// Take the guard off the page. If the document it watched is gone, wait
    /// until the new one takes keys again.
    pub(crate) async fn remove(&self) {
        let (disposed, (), ()) = join3(
            self.call::<()>("function(){this.dispose();return null}"),
            self.script.remove(),
            release(&self.session, &self.group),
        )
        .await;
        if disposed.is_err_and(|error| crate::error::classify::document_gone(&error)) {
            tokio::time::sleep(IGNORED_FOR).await;
        }
    }
}

async fn release(session: &Session, group: &str) {
    let params = json!({"objectGroup": group});
    if let Err(error) = session
        .send::<_, Value>("Runtime.releaseObjectGroup", &params)
        .await
    {
        tracing::debug!("releasing the key guard failed: {error}");
    }
}
