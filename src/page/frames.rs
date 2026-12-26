use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};

use super::evaluate::decode_lenient;
use super::{FrameInfo, FrameSession, Page, PointCheck};
use crate::cdp::ObjectGroup;
use crate::cdp::{Empty, Frame, FrameTree, RuntimeEvaluateResult, Session};
use crate::error::classify::frame_discovery_raced;
use crate::error::{Error, ErrorCode, Result};
use crate::FrameId;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Targets {
    target_infos: Vec<FrameTarget>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTarget {
    target_id: String,
    r#type: String,
    url: String,
    parent_frame_id: Option<String>,
}

pub(super) struct AttachedFrame(Session);

impl Drop for AttachedFrame {
    fn drop(&mut self) {
        let session = self.0.clone();
        crate::util::spawn_detached(async move {
            if let Err(error) = session.detach().await {
                tracing::debug!("Frame session detach failed: {error}");
            }
        });
    }
}

struct Entry {
    info: FrameInfo,
    session: Session,
    attachment: Option<Arc<AttachedFrame>>,
}

struct Snapshot {
    entries: HashMap<String, Entry>,
    order: Vec<String>,
}

impl Snapshot {
    fn get(&self, id: &str) -> Result<&Entry> {
        self.entries.get(id).ok_or_else(|| {
            Error::coded(
                ErrorCode::PreconditionFailed,
                format!("Frame not in this page: {id}"),
            )
        })
    }

    async fn capture(page: &Page) -> Result<Self> {
        for attempt in 0..3 {
            match Self::capture_once(page).await {
                Err(error) if frame_discovery_raced(&error) && attempt < 2 => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                result => return result,
            }
        }
        unreachable!()
    }

    /// A snapshot holding the frame `id`. The target list and the frame tree
    /// are two reads: a frame that moves to another process between them is in
    /// neither, so a snapshot without it is taken again. A frame that is
    /// really gone stays missing and fails in [`Self::get`].
    async fn containing(page: &Page, id: &str) -> Result<Self> {
        for _ in 0..2 {
            let snapshot = Self::capture(page).await?;
            if snapshot.entries.contains_key(id) {
                return Ok(snapshot);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Self::capture(page).await
    }

    async fn capture_once(page: &Page) -> Result<Self> {
        let targets: Targets = page
            .session
            .transport()
            .send("Target.getTargets", &Empty {})
            .await?;
        let targets: Vec<_> = targets
            .target_infos
            .into_iter()
            .filter(|t| t.r#type == "iframe")
            .collect();
        let iframe_targets: HashSet<_> = targets.iter().map(|t| t.target_id.as_str()).collect();
        let root = page.session.get_frame_tree().await?;
        let mut stack = vec![(root, None, page.session.clone(), None)];
        let mut snapshot = Self {
            entries: HashMap::new(),
            order: Vec::new(),
        };
        while let Some((mut tree, parent, mut session, mut attachment)) = stack.pop() {
            let id = tree.frame.id.clone();
            if id.is_empty() || snapshot.entries.contains_key(&id) {
                return Err(Error::cdp_msg("Invalid or duplicate frame in tree"));
            }
            if iframe_targets.contains(id.as_str()) && *session.target_id() != id {
                session = page.session.attach_frame_target(&id).await?;
                attachment = Some(Arc::new(AttachedFrame(session.clone())));
                tree = session.get_frame_tree().await?;
                if tree.frame.id != id {
                    return Err(Error::coded(
                        ErrorCode::PreconditionFailed,
                        "Frame target changed while attaching",
                    ));
                }
            }
            for target in targets
                .iter()
                .filter(|t| t.parent_frame_id.as_deref() == Some(id.as_str()))
            {
                if !tree
                    .child_frames
                    .iter()
                    .any(|child| child.frame.id == target.target_id)
                {
                    tree.child_frames.push(FrameTree {
                        frame: Frame {
                            id: target.target_id.clone(),
                            name: None,
                            url: target.url.clone(),
                            url_fragment: None,
                            loader_id: None,
                        },
                        child_frames: Vec::new(),
                    });
                }
            }
            for child in tree.child_frames.into_iter().rev() {
                stack.push((child, Some(id.clone()), session.clone(), attachment.clone()));
            }
            snapshot.order.push(id.clone());
            snapshot.entries.insert(
                id.clone(),
                Entry {
                    info: FrameInfo {
                        id: id.into(),
                        parent_id: parent.map(FrameId::from),
                        url: tree.frame.full_url(),
                        name: tree.frame.name,
                    },
                    session,
                    attachment,
                },
            );
        }
        Ok(snapshot)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    backend_node_id: i64,
}

#[derive(Deserialize)]
struct Geometry {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale_x: f64,
    scale_y: f64,
    unsupported: bool,
}

const OWNER_GEOMETRY: &str = r"function() {
    let unsupported = typeof this.checkVisibility !== 'function' || !this.checkVisibility({checkOpacity:true,checkVisibilityCSS:true,contentVisibilityAuto:true});
    let depth = 0;
    for (let e = this; e; e = e.assignedSlot || e.parentElement || e.getRootNode().host) {
        if (++depth > 64) { unsupported = true; break; }
        const s = getComputedStyle(e);
        if (s.transform !== 'none') {
            const m = new DOMMatrixReadOnly(s.transform);
            if (!m.is2D || Math.abs(m.b) > 1e-8 || Math.abs(m.c) > 1e-8 || m.a <= 0 || m.d <= 0) unsupported = true;
        }
        if (s.scale && s.scale !== 'none' && s.scale.split(/\s+/).some(v => !(parseFloat(v) > 0))) unsupported = true;
        if (s.perspective !== 'none' || (s.rotate && s.rotate !== 'none' && s.rotate !== '0deg') ||
            s.visibility !== 'visible' || s.display === 'none' || Number(s.opacity) === 0 ||
            s.contentVisibility === 'hidden') unsupported = true;
    }
    const s = getComputedStyle(this), r = this.getBoundingClientRect();
    const n = v => parseFloat(v) || 0;
    const pl=n(s.paddingLeft), pr=n(s.paddingRight), pt=n(s.paddingTop), pb=n(s.paddingBottom);
    const bl=n(s.borderLeftWidth), br=n(s.borderRightWidth), bt=n(s.borderTopWidth), bb=n(s.borderBottomWidth);
    const bw=n(s.width)+(s.boxSizing==='border-box'?0:pl+pr+bl+br);
    const bh=n(s.height)+(s.boxSizing==='border-box'?0:pt+pb+bt+bb);
    const sx=bw>0?r.width/bw:0, sy=bh>0?r.height/bh:0;
    return {x:r.left+(bl+pl)*sx, y:r.top+(bt+pt)*sy,
        width:bw-pl-pr-bl-br, height:bh-pt-pb-bt-bb, scale_x:sx, scale_y:sy,
        unsupported:unsupported || !this.getClientRects().length};
}";

const OWNER_HIT_TEST: &str = r"function(x, y) {
    let hit = this.ownerDocument.elementFromPoint(x, y);
    const roots = [];
    for (let root = this.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    for (let depth = 0; hit && depth < 64; depth++) {
        const inner = (hit.shadowRoot || roots.find(r => r.host === hit))?.elementFromPoint(x, y);
        if (!inner || inner === hit) break;
        hit = inner;
    }
    return hit === this;
}";

impl Page {
    pub(crate) async fn frame_target_id(&self, frame_id: &str) -> Result<String> {
        let snapshot = Snapshot::containing(self, frame_id).await?;
        Ok(snapshot
            .get(frame_id)?
            .session
            .target_id()
            .as_str()
            .to_owned())
    }

    /// Convert frame-local CSS coordinates to top-level viewport coordinates.
    /// Accounts for borders, padding, scrolling, positive axis-aligned scale
    /// and translation. Unsupported owner transforms and hidden owners fail,
    /// including reflection through closed shadow slots. Points outside any
    /// ancestor viewport are rejected.
    ///
    /// [`PointCheck::Geometry`] stops there: it is not an overlay hit-test
    /// guarantee. [`PointCheck::Input`] also requires each parent document to
    /// hit its owning iframe at the mapped point, so a covered iframe owner
    /// fails with `actionability_changed`. Neither hit-tests a leaf element
    /// or prevents mutations after this snapshot; callers must validate their
    /// target and dispatch input without changing the point. Inaccessible
    /// shadow-root hit paths fail closed.
    pub async fn frame_point_to_viewport(
        &self,
        frame_id: &FrameId,
        x: f64,
        y: f64,
        check: PointCheck,
    ) -> Result<(f64, f64)> {
        self.map_frame_point(frame_id.as_str(), x, y, matches!(check, PointCheck::Input))
            .await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one walk up the frame tree; to be split"
    )]
    pub(crate) async fn map_frame_point(
        &self,
        frame_id: &str,
        x: f64,
        y: f64,
        hit_test: bool,
    ) -> Result<(f64, f64)> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::invalid_argument("Frame coordinates must be finite"));
        }
        let snapshot = Snapshot::containing(self, frame_id).await?;
        let mut id = frame_id;
        let (mut x, mut y) = (x, y);
        loop {
            let entry = snapshot.get(id)?;
            let context = entry.session.create_isolated_world(id).await?;
            let size: [f64; 2] = decode_lenient(
                entry
                    .session
                    .evaluate("[innerWidth, innerHeight]", Some(context), true)
                    .await?,
            )?;
            if x < 0.0 || y < 0.0 || x >= size[0] || y >= size[1] {
                return Err(Error::coded(
                    ErrorCode::TargetUnavailable,
                    "Frame point is outside a viewport in its ancestor chain",
                ));
            }
            let Some(parent_id) = entry.info.parent_id.as_ref().map(FrameId::as_str) else {
                return Ok((x, y));
            };
            let parent = snapshot.get(parent_id)?;
            let owner: Owner = parent
                .session
                .send("DOM.getFrameOwner", &json!({"frameId": id}))
                .await?;
            let parent_context = parent.session.create_isolated_world(parent_id).await?;
            let objects = ObjectGroup::new(&parent.session);
            let resolved: Value = parent.session.send("DOM.resolveNode", &json!({
                "backendNodeId": owner.backend_node_id, "executionContextId": parent_context,
                "objectGroup":objects.name,
            })).await?;
            let object_id = resolved["object"]["objectId"].as_str().ok_or_else(|| {
                Error::coded(
                    ErrorCode::TargetUnavailable,
                    "Frame owner could not be resolved",
                )
            })?;
            let model: Value = parent
                .session
                .send("DOM.getBoxModel", &json!({"objectId":object_id}))
                .await?;
            let quad: [f64; 8] = serde_json::from_value(model["model"]["content"].clone())?;
            if quad[2] <= quad[0]
                || quad[5] <= quad[3]
                || (quad[1] - quad[3]).abs() > 1e-6
                || (quad[2] - quad[4]).abs() > 1e-6
                || (quad[5] - quad[7]).abs() > 1e-6
                || (quad[6] - quad[0]).abs() > 1e-6
            {
                return Err(Error::coded(
                    ErrorCode::PreconditionFailed,
                    "Unsupported rendered frame owner transform",
                ));
            }
            let result: Result<RuntimeEvaluateResult> = parent
                .session
                .send(
                    "Runtime.callFunctionOn",
                    &json!({
                        "objectId": object_id, "functionDeclaration": OWNER_GEOMETRY,
                        "returnByValue": true,
                    }),
                )
                .await;
            let geometry: Geometry = decode_lenient(result?)?;
            if geometry.unsupported
                || geometry.width <= 0.0
                || geometry.height <= 0.0
                || geometry.scale_x <= 0.0
                || geometry.scale_y <= 0.0
            {
                return Err(Error::coded(
                    ErrorCode::PreconditionFailed,
                    "Unsupported transformed or hidden frame owner",
                ));
            }
            if (geometry.width - size[0]).abs() > 1.0 || (geometry.height - size[1]).abs() > 1.0 {
                return Err(Error::coded(
                    ErrorCode::PreconditionFailed,
                    "Frame owner and viewport dimensions differ",
                ));
            }
            x = geometry.x + x * geometry.scale_x;
            y = geometry.y + y * geometry.scale_y;
            if hit_test {
                let result: RuntimeEvaluateResult = parent
                    .session
                    .send(
                        "Runtime.callFunctionOn",
                        &json!({
                            "objectId": object_id,
                            "functionDeclaration": OWNER_HIT_TEST,
                            "arguments":[{"value":x},{"value":y}],
                            "returnByValue":true,
                        }),
                    )
                    .await?;
                if !decode_lenient::<bool>(result)? {
                    return Err(Error::coded(
                        ErrorCode::ActionabilityChanged,
                        "an iframe owner is covered",
                    ));
                }
            }
            objects.release().await?;
            id = parent_id;
        }
    }

    /// Get this page's frames, including nested out-of-process iframes, in tree
    /// order, each with its [`FrameInfo`] and the CDP session that owns its
    /// document.
    ///
    /// Same-process frames share the page's session; an out-of-process iframe
    /// gets its own, attached for as long as any returned [`FrameSession`] of
    /// that process is alive and detached when the last is dropped. Commands
    /// that take a `frameId`, such as `Accessibility.getFullAXTree`, must be
    /// sent on the frame's own session. Backend node ids belong to that
    /// session's process; pair them with the frame id in a
    /// [`LocatorSpec`](crate::LocatorSpec). This is a snapshot: reacquire it
    /// after navigation.
    pub async fn frames(&self) -> Result<Vec<FrameSession>> {
        let mut snapshot = Snapshot::capture(self).await?;
        Ok(snapshot
            .order
            .iter()
            .filter_map(|id| snapshot.entries.remove(id))
            .map(|entry| FrameSession {
                info: entry.info,
                session: entry.session,
                attachment: entry.attachment,
            })
            .collect())
    }

    /// Evaluate in an isolated world of a frame belonging to this page,
    /// including nested OOPIFs. Detached or unrelated IDs are rejected.
    pub(super) async fn evaluate_in_frame_world(
        &self,
        frame_id: &str,
        expression: &str,
        await_promise: bool,
    ) -> Result<RuntimeEvaluateResult> {
        let snapshot = Snapshot::containing(self, frame_id).await?;
        let entry = snapshot.get(frame_id)?;
        let context = entry.session.create_isolated_world(frame_id).await?;
        entry
            .session
            .evaluate(expression, Some(context), await_promise)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::cdp::test_peer::{self, next_command, send_json, Peer};
    use crate::{Expectation, LocatorSpec};

    /// A page with one iframe, `child`, that is moving to its own process:
    /// the page's frame tree has already dropped it, and Chrome lists its
    /// target only from the `listed_from`th `Target.getTargets` on.
    async fn page_with_moving_frame(listed_from: usize) -> (Page, tokio::task::JoinHandle<()>) {
        let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(5), false).await;
        let chrome = tokio::spawn(async move { serve(&mut peer, listed_from).await });
        let connection = crate::cdp::Connection::new(transport);
        let session = connection.attach_to_target("top").await.unwrap();
        let page = Page::new(session, Arc::new(crate::BrowserConfig::plain()));
        (page, chrome)
    }

    async fn serve(peer: &mut Peer, listed_from: usize) {
        let mut listings = 0;
        loop {
            let command = next_command(peer).await;
            let session = command["sessionId"].as_str().unwrap_or_default();
            let result = match command["method"].as_str().unwrap() {
                "Target.attachToTarget" => json!({"sessionId": command["params"]["targetId"]}),
                "Target.getTargets" => {
                    listings += 1;
                    let child = json!({
                        "targetId": "child", "type": "iframe", "url": "http://b.test/",
                        "parentFrameId": "top",
                    });
                    json!({"targetInfos": if listings < listed_from { vec![] } else { vec![child] }})
                }
                "Page.getFrameTree" => {
                    json!({"frameTree": {"frame": {"id": session, "url": "http://a.test/"}}})
                }
                "Page.createIsolatedWorld" => json!({"executionContextId": 1}),
                "Runtime.callFunctionOn" if command["params"]["returnByValue"] == true => {
                    json!({"result": {"value": true}})
                }
                "Runtime.callFunctionOn" => json!({"result": {"objectId": "iframe"}}),
                "DOM.describeNode" => json!({"node": {"frameId": "child"}}),
                _ => json!({"result": {}}),
            };
            send_json(peer, json!({"id": command["id"], "result": result})).await;
        }
    }

    #[tokio::test]
    async fn a_frame_missed_while_it_changes_process_is_looked_up_again() {
        let (page, chrome) = page_with_moving_frame(2).await;
        assert_eq!(page.frame_target_id("child").await.unwrap(), "child");
        chrome.abort();
    }

    #[tokio::test]
    async fn a_wait_inside_a_moving_iframe_polls_and_an_unknown_frame_still_fails() {
        let (page, chrome) = page_with_moving_frame(usize::MAX).await;
        let scoped = LocatorSpec::css("button").within("iframe");
        let waited = page
            .wait_until(Expectation::visible(scoped))
            .timeout(Duration::from_millis(300))
            .await;
        assert_eq!(waited.unwrap_err().code(), ErrorCode::Timeout);
        // Nothing shows this frame, so a wait on it does not run out its time.
        let pinned = LocatorSpec::css("button").in_frame("gone");
        let waited = page.wait_until(Expectation::visible(pinned)).await;
        assert_eq!(waited.unwrap_err().code(), ErrorCode::PreconditionFailed);
        chrome.abort();
    }
}
