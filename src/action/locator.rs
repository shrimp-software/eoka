use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{Action, ActionCall, LocatorQuery, LocatorSpec, OptionMatch};
use crate::util::LockExt;
use crate::{cdp::Session, error::classify, Element, Error, ErrorCode, Page, Result};

/// A read-only observation of a resolved control, without its input value.
#[derive(Debug, Clone)]
pub struct ControlState {
    /// Whether the node is attached to the document.
    pub connected: bool,
    /// Whether the node is rendered and visible.
    pub visible: bool,
    /// Whether the node is not disabled.
    pub enabled: bool,
}

/// A lazy query bound to a page; it holds no cached DOM node.
#[derive(Clone)]
///
/// Each action resolves the target when it runs, requires exactly one match
/// and waits for it to be actionable within one deadline.
///
/// # Examples
///
/// ```no_run
/// use eoka::Expectation;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// page.locator("label:Email").fill("me@example.com").await?;
/// page.locator("role:button:Sign in")
///     .click()
///     .expect(Expectation::visible("text:Welcome back"))
///     .await?;
/// # Ok(()) }
/// ```
pub struct Locator {
    pub(crate) page: Page,
    pub(crate) spec: LocatorSpec,
}

impl Locator {
    /// Every current match, in composed document order, as pinned handles.
    /// Ignores the index; never ambiguous.
    pub async fn all(&self) -> Result<Vec<Element>> {
        all_elements(&self.page, &self.spec).await
    }

    /// How many elements match right now.
    pub async fn count(&self) -> Result<usize> {
        Ok(self.all().await?.len())
    }

    /// Inspect the current match without dispatching input or generating a selector.
    pub async fn state(&self) -> Result<Option<ControlState>> {
        let Some(node) = resolve(&self.page, &self.spec).await? else {
            return Ok(None);
        };
        let properties = node.properties().await?;
        Ok(Some(ControlState {
            connected: properties["connected"] == true,
            visible: properties["visible"] == true,
            enabled: properties["disabled"] != true,
        }))
    }

    /// Explicitly select the first matching element.
    pub fn first(self) -> Self {
        self.nth(0)
    }
    /// Explicitly select a zero-based match.
    pub fn nth(mut self, index: usize) -> Self {
        self.spec.index = Some(index);
        self
    }
    /// Restrict resolution to a pinned frame identifier.
    pub fn in_frame(mut self, frame_id: impl Into<String>) -> Self {
        self.spec.frame_id = Some(frame_id.into());
        self
    }
    /// Return the serializable query.
    pub fn specification(&self) -> LocatorSpec {
        self.spec.clone()
    }

    fn call(&self, action: Action) -> ActionCall {
        ActionCall::new(&self.page, action)
    }

    /// Click once.
    pub fn click(&self) -> ActionCall {
        self.call(Action::click(&self.spec))
    }
    /// Double-click.
    pub fn double_click(&self) -> ActionCall {
        self.call(Action::double_click(&self.spec))
    }
    /// Move the pointer over the target and verify hover.
    pub fn hover(&self) -> ActionCall {
        self.call(Action::hover(&self.spec))
    }
    /// Replace the target's value and verify it.
    pub fn fill(&self, value: impl Into<String>) -> ActionCall {
        self.call(Action::fill(&self.spec, value))
    }
    /// Focus the target and type without clearing it.
    pub fn type_text(&self, text: impl Into<String>) -> ActionCall {
        self.call(Action::type_text(&self.spec, text))
    }
    /// Select the options with these values and verify the selection.
    pub fn select<V: Into<String>>(&self, values: impl IntoIterator<Item = V>) -> ActionCall {
        self.call(Action::select(&self.spec, values))
    }
    /// Select the options with these exact visible labels and verify the selection.
    pub fn select_by_label<V: Into<String>>(
        &self,
        labels: impl IntoIterator<Item = V>,
    ) -> ActionCall {
        self.call(Action::Select {
            target: self.spec.clone(),
            values: labels.into_iter().map(Into::into).collect(),
            by: OptionMatch::Label,
        })
    }
    /// Focus the target and verify focus.
    pub fn focus(&self) -> ActionCall {
        self.call(Action::Focus {
            target: self.spec.clone(),
        })
    }
    /// Focus the target and press Enter.
    pub fn submit(&self) -> ActionCall {
        self.call(Action::Submit {
            target: self.spec.clone(),
        })
    }
    /// Scroll the target into the viewport and verify it is there.
    pub fn scroll_into_view(&self) -> ActionCall {
        self.call(Action::ScrollIntoView {
            target: self.spec.clone(),
        })
    }
    /// Set the file input's files and verify their names and sizes.
    pub fn upload<P: Into<String>>(&self, files: impl IntoIterator<Item = P>) -> ActionCall {
        self.call(Action::Upload {
            target: self.spec.clone(),
            files: files.into_iter().map(Into::into).collect(),
        })
    }
    /// Drag the target by a viewport offset in CSS pixels.
    pub fn drag(&self, dx: f64, dy: f64) -> ActionCall {
        self.call(Action::Drag {
            target: self.spec.clone(),
            dx,
            dy,
        })
    }
}

impl Page {
    /// A lazy locator requiring a unique match, resolved afresh by each
    /// action. Takes a [`LocatorSpec`] or a selector string: CSS, or a
    /// one-line locator such as `text:Save`, `role:button:Save`,
    /// `label:Email` or `placeholder:Search`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use eoka::Expectation;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let receipt = page
    ///     .locator("#save")
    ///     .click()
    ///     .expect(Expectation::visible("#saved"))
    ///     .await?;
    /// assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    /// # Ok(()) }
    /// ```
    pub fn locator(&self, target: impl Into<LocatorSpec>) -> Locator {
        Locator {
            page: self.clone(),
            spec: target.into(),
        }
    }
}

pub(super) fn call_value(result: &Value) -> Result<Value> {
    if let Some(exception) = result.get("exceptionDetails").filter(|v| !v.is_null()) {
        return Err(Error::javascript_exception(exception));
    }
    Ok(result["result"]["value"].clone())
}

pub(super) struct Node {
    pub session: Session,
    pub object: String,
    pub frame_id: Option<String>,
    group: String,
    attached: bool,
    /// Keeps an out-of-process frame's session attached while the node lives.
    frame: Option<crate::FrameSession>,
    hover_observer: Option<String>,
    effect_probe: Option<String>,
}

impl Node {
    /// A node, not yet holding an object, with its own object group.
    fn new(session: Session, frame_id: Option<String>, frame: Option<crate::FrameSession>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            session,
            object: String::new(),
            frame_id,
            group: format!("eoka-action-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            attached: false,
            frame,
            hover_observer: None,
            effect_probe: None,
        }
    }

    pub(super) fn call_params(&self, body: &str, args: Vec<Value>) -> Value {
        json!({
            "objectId":self.object, "functionDeclaration":body,
            "arguments":args.into_iter().map(|value| json!({"value":value})).collect::<Vec<_>>(),
            "returnByValue":true, "awaitPromise":true,
        })
    }

    pub(super) async fn call(&self, body: &str, args: Vec<Value>) -> Result<Value> {
        let result: Value = self
            .session
            .send("Runtime.callFunctionOn", &self.call_params(body, args))
            .await?;
        call_value(&result)
    }

    pub(super) fn property(properties: &Value, field: &str) -> Value {
        let mut actual = properties[field].clone();
        if field == "selected" {
            if let Some(values) = actual.as_array_mut() {
                values.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            }
        }
        actual
    }

    pub(super) async fn properties(&self) -> Result<Value> {
        let mut properties = self.call(include_str!("properties.js"), vec![]).await?;
        if let Some(observer) = &self.hover_observer {
            let result: Value = self.session.send("Runtime.callFunctionOn", &json!({"objectId":observer,"functionDeclaration":"function(){return this.seen}","returnByValue":true})).await?;
            properties["hovered"] = result["result"]["value"].clone();
        }
        Ok(properties)
    }

    /// Starts recording what the page does in this node's document once
    /// trusted input arrives; see [`super::effects`].
    pub(super) async fn arm_effects(&mut self) -> Result<()> {
        let result: Value = self
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({"objectId":self.object,"objectGroup":self.group,"returnByValue":false,
            "functionDeclaration":super::effects::ARM}),
            )
            .await?;
        self.effect_probe = result["result"]["objectId"].as_str().map(Into::into);
        Ok(())
    }

    /// What the armed probe has recorded so far, or `None` without one.
    pub(super) async fn read_effects(&self) -> Result<Option<Value>> {
        let Some(probe) = &self.effect_probe else {
            return Ok(None);
        };
        let result: Value = self
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({"objectId":probe,"functionDeclaration":super::effects::READ,"returnByValue":true}),
            )
            .await?;
        call_value(&result).map(Some)
    }

    pub(super) async fn arm_hover(&mut self) -> Result<()> {
        let result: Value = self
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({"objectId":self.object,"objectGroup":self.group,"returnByValue":false,
            "functionDeclaration":ARM_HOVER}),
            )
            .await?;
        self.hover_observer = Some(
            result["result"]["objectId"]
                .as_str()
                .ok_or_else(|| Error::cdp_msg("Could not arm hover observation"))?
                .into(),
        );
        Ok(())
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let session = self.session.clone();
        let group = std::mem::take(&mut self.group);
        let attached = self.attached;
        let observers = [self.hover_observer.take(), self.effect_probe.take()];
        // Detaches an out-of-process frame's session only after the release.
        let frame = self.frame.take();
        crate::util::spawn_detached(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                for observer in observers.into_iter().flatten() {
                    let _=session.send::<_,Value>("Runtime.callFunctionOn",&json!({"objectId":observer,"functionDeclaration":"function(){this.dispose()}"})).await;
                }
                let _ = session
                    .send::<_, Value>(
                        "Runtime.releaseObjectGroup",
                        &json!({"objectGroup":group}),
                    )
                    .await;
                if attached {
                    let _ = session.detach().await;
                }
            })
            .await;
            drop(frame);
        });
    }
}

pub(crate) async fn is_visible(page: &Page, spec: &LocatorSpec) -> Result<bool> {
    let Some(node) = resolve(page, spec).await? else {
        return Ok(false);
    };
    Ok(node.properties().await?["visible"] == true)
}

/// Calls `body` on the element `spec` pins, in the isolated world, and
/// returns its result by value. A node removed from the document can still be
/// read. The node's object group is released on drop.
pub(crate) async fn call_on(
    page: &Page,
    spec: &LocatorSpec,
    body: &str,
    args: Vec<Value>,
) -> Result<Value> {
    let params = pinned(spec).ok_or_else(|| Error::cdp_msg("element reads need a pinned node"))?;
    resolve_pinned(page, spec, params, false)
        .await?
        .call(body, args)
        .await
}

/// `spec` with an explicit first index, so several matches are not ambiguous.
fn with_first_index(mut spec: LocatorSpec) -> LocatorSpec {
    spec.index = Some(0);
    spec
}

/// The first element `spec` matches, without the strict-uniqueness check.
pub(crate) async fn first_element(page: &Page, spec: LocatorSpec) -> Result<Option<Element>> {
    let spec = &with_first_index(spec);
    in_one_document(page, |document| async move {
        match resolve(page, spec).await? {
            Some(node) => Ok(Some(node.element(page, document).await?)),
            None => Ok(None),
        }
    })
    .await
}

/// Runs `find` with the page's document count until the count is the same
/// after it, so a handle is never pinned to a count from before a navigation
/// that committed while it was being found. After three tries the last result
/// stands: its handles fail with `target_stale` rather than guess.
async fn in_one_document<T, F, Fut>(page: &Page, find: F) -> Result<T>
where
    F: Fn(u64) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut tries = 0;
    loop {
        let document = page.document();
        let found = find(document).await?;
        tries += 1;
        if tries == 3 || page.document() == document {
            return Ok(found);
        }
    }
}

/// The first match's visibility, by the rule `properties.js` gives actions.
pub(crate) enum Visibility {
    /// Nothing matches.
    Missing,
    /// The first match is not visible.
    Hidden,
    /// The first match is visible; a handle to it when one was asked for.
    Visible(Option<Element>),
}

/// The visibility of the first element `spec` matches, read from the same
/// resolved node. With `element`, a visible match comes with its handle.
pub(crate) async fn first_visibility(
    page: &Page,
    spec: LocatorSpec,
    element: bool,
) -> Result<Visibility> {
    let spec = &with_first_index(spec);
    in_one_document(page, |document| async move {
        let Some(node) = resolve(page, spec).await? else {
            return Ok(Visibility::Missing);
        };
        if node.properties().await?["visible"] != true {
            return Ok(Visibility::Hidden);
        }
        Ok(Visibility::Visible(if element {
            Some(node.element(page, document).await?)
        } else {
            None
        }))
    })
    .await
}

/// Every element `spec` matches, in document (or text-priority) order.
pub(crate) async fn all_elements(page: &Page, spec: &LocatorSpec) -> Result<Vec<Element>> {
    in_one_document(page, |document| all_elements_in(page, spec, document)).await
}

async fn all_elements_in(page: &Page, spec: &LocatorSpec, document: u64) -> Result<Vec<Element>> {
    let Some(node) = query(page, spec, Pick::All).await? else {
        return Ok(Vec::new());
    };
    if let Some(ids) = batched_backend_ids(&node).await? {
        let elements = ids
            .into_iter()
            .map(|backend_node_id| Element {
                page: page.clone(),
                backend_node_id,
                frame_id: node.frame_id.clone(),
                document,
            })
            .collect();
        drop(node);
        return Ok(elements);
    }
    // Indexed properties of the isolated-world array, in its object group so
    // dropping `node` releases them too. An empty array has none.
    let properties: Value = node
        .session
        .send(
            "Runtime.getProperties",
            &json!({"objectId":node.object,"ownProperties":true}),
        )
        .await?;
    let mut indexed: Vec<(usize, &str)> = properties["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|property| {
            let index = property["name"].as_str()?.parse().ok()?;
            Some((index, property["value"]["objectId"].as_str()?))
        })
        .collect();
    indexed.sort_unstable_by_key(|(index, _)| *index);
    // `node` stays alive, keeping the objects, until every id is described.
    let elements = futures_util::future::try_join_all(
        indexed
            .into_iter()
            .map(|(_, object)| element(page, &node, object, document)),
    )
    .await?;
    drop(node);
    Ok(elements)
}

/// Fewest matches worth one subtree lookup instead of a call per match.
const BATCH_MINIMUM: usize = 32;
/// Deepest path from the matches' common ancestor a batched lookup walks.
/// A shadow root may not count towards `DOM.describeNode`'s depth, so a reply
/// nests at most twice this many nodes, each two JSON levels: well inside
/// `serde_json`'s 128-level limit.
const BATCH_MAX_DEPTH: usize = 25;
/// How many elements the described subtree may hold per match.
const BATCH_RATIO: usize = 10;

/// A described node, as far as the batched lookup walks it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathNode {
    #[serde(default)]
    backend_node_id: i64,
    #[serde(default)]
    node_type: u32,
    #[serde(default)]
    local_name: String,
    #[serde(default)]
    shadow_root_type: Option<String>,
    #[serde(default)]
    shadow_roots: Vec<PathNode>,
    #[serde(default)]
    children: Vec<PathNode>,
}

#[derive(serde::Deserialize)]
struct DescribedPath {
    node: PathNode,
}

#[derive(serde::Deserialize)]
struct BatchPlan {
    paths: Vec<Vec<i64>>,
    names: Vec<String>,
    depth: usize,
}

impl PathNode {
    /// The node `path` leads to: element-child indexes, -1 for the author
    /// shadow root.
    fn follow(&self, path: &[i64]) -> Option<&Self> {
        path.iter().try_fold(self, |node, &step| {
            if step < 0 {
                node.shadow_roots
                    .iter()
                    .find(|root| root.shadow_root_type.as_deref() != Some("user-agent"))
            } else {
                node.children
                    .iter()
                    .filter(|child| child.node_type == 1)
                    .nth(usize::try_from(step).ok()?)
            }
        })
    }
}

/// The backend ids of every element in `node`'s array from one
/// `DOM.describeNode` of their common ancestor, instead of a call per match.
/// `None` when that is not cheaper or safer (see `find_all_plan.js`), or when
/// any path fails to lead to an element of the expected name; the caller then
/// describes each match.
async fn batched_backend_ids(node: &Node) -> Result<Option<Vec<i64>>> {
    let plan_js = include_str!("find_all_plan.js");
    let args = |root: bool| {
        vec![
            json!(root),
            json!(BATCH_MINIMUM),
            json!(BATCH_MAX_DEPTH),
            json!(BATCH_RATIO),
        ]
    };
    let plan = node.call(plan_js, args(false)).await?;
    if plan.is_null() {
        return Ok(None);
    }
    let plan: BatchPlan = serde_json::from_value(plan)?;
    let mut params = node.call_params(plan_js, args(true));
    params["returnByValue"] = json!(false);
    params["objectGroup"] = json!(node.group);
    let root: Value = node.session.send("Runtime.callFunctionOn", &params).await?;
    call_value(&root)?;
    let Some(root) = root["result"]["objectId"].as_str() else {
        return Ok(None);
    };
    let described: DescribedPath = node
        .session
        .send(
            "DOM.describeNode",
            &json!({"objectId": root, "depth": plan.depth, "pierce": true}),
        )
        .await?;
    tracing::trace!(
        matches = plan.paths.len(),
        "find_all: one describe of the common ancestor"
    );
    Ok(plan
        .paths
        .iter()
        .zip(&plan.names)
        .map(|(path, name)| {
            described
                .node
                .follow(path)
                .filter(|found| found.node_type == 1 && found.local_name == *name)
                .map(|found| found.backend_node_id)
        })
        .collect())
}

/// A handle pinned to the backend id of `object`, held by `node`'s frame,
/// in the page document `document` counted before the object was found.
async fn element(page: &Page, node: &Node, object: &str, document: u64) -> Result<Element> {
    Ok(Element {
        page: page.clone(),
        backend_node_id: describe(&node.session, object).await?,
        frame_id: node.frame_id.clone(),
        document,
    })
}

/// The backend node id of a remote object.
async fn describe(session: &Session, object: &str) -> Result<i64> {
    let described: Value = session
        .send(
            "DOM.describeNode",
            &json!({ "objectId": object, "depth": 0 }),
        )
        .await?;
    described["node"]["backendNodeId"]
        .as_i64()
        .ok_or_else(|| Error::cdp("DOM.describeNode", -1, "No backendNodeId returned"))
}

impl Node {
    /// A handle pinned to this node's backend id, in the page document
    /// `document` counted before the node was found.
    async fn element(&self, page: &Page, document: u64) -> Result<Element> {
        element(page, self, &self.object, document).await
    }
}

/// A fresh node with its own object group, on the session that owns
/// `spec`'s frame, and that frame's id.
async fn start(page: &Page, spec: &LocatorSpec) -> Result<(Node, String)> {
    let mut node = Node::new(page.session().clone(), spec.frame_id.clone(), None);
    // Locators always run in an isolated world, so page scripts can neither
    // observe them nor patch the DOM APIs they use. A page target's main
    // frame id is its target id.
    let frame_id = match &spec.frame_id {
        Some(frame_id) => {
            let target = page.frame_target_id(frame_id).await?;
            if target != page.target_id() {
                node.session = page.session().attach_frame_target(&target).await?;
                node.attached = true;
            }
            frame_id.clone()
        }
        None => page.target_id().to_owned(),
    };
    Ok((node, frame_id))
}

/// Whether a CDP reply carries eoka's stale-world exception.
fn world_mismatch(reply: &Value) -> bool {
    reply["exceptionDetails"]["exception"]["description"]
        .as_str()
        .is_some_and(|text| text.contains(WORLD_MISMATCH))
}

/// What an attempt in a stale world returns: Chrome's lost-context error, or
/// a mismatched world token.
enum Attempt<T> {
    Done(T),
    Stale(Option<Error>),
}

/// Runs `attempt` in the frame's cached isolated world. A cached world that
/// turns out stale is replaced once; a world created for this attempt is
/// never retried, so a failing read creates at most one world. When the
/// world stays stale the last real CDP error is returned, so navigation-race
/// checks still recognise it.
async fn in_world<T, F, Fut>(node: &Node, frame_id: &str, attempt: F) -> Result<T>
where
    F: Fn(World) -> Fut,
    Fut: std::future::Future<Output = Result<Attempt<T>>>,
{
    let mut last = None;
    loop {
        let world = isolated_world(&node.session, frame_id).await?;
        match attempt(world).await? {
            Attempt::Done(value) => return Ok(value),
            Attempt::Stale(error) => {
                forget_isolated_world(&node.session, frame_id);
                last = error.or(last);
                if world.fresh {
                    return Err(last.unwrap_or_else(classify::world_replaced));
                }
            }
        }
    }
}

/// The `DOM.resolveNode` parameters for a pinned query, or `None`.
fn pinned(spec: &LocatorSpec) -> Option<Value> {
    match spec.query {
        LocatorQuery::BackendNode { id } => Some(json!({"backendNodeId": id})),
        LocatorQuery::Node { id } => Some(json!({"nodeId": id})),
        LocatorQuery::Css { .. }
        | LocatorQuery::Text { .. }
        | LocatorQuery::Placeholder { .. }
        | LocatorQuery::Role { .. }
        | LocatorQuery::Label { .. } => None,
    }
}

/// Whether `spec` pins a node (from an element handle) rather than querying.
pub(super) fn is_pinned(spec: &LocatorSpec) -> bool {
    pinned(spec).is_some()
}

pub(super) async fn resolve(page: &Page, spec: &LocatorSpec) -> Result<Option<Node>> {
    if let Some(params) = pinned(spec) {
        return resolve_pinned(page, spec, params, true).await.map(Some);
    }
    query(page, spec, spec.index.map_or(Pick::Strict, Pick::Index)).await
}

pub(crate) fn stale() -> Error {
    Error::coded(
        ErrorCode::TargetStale,
        "pinned element no longer refers to a live node",
    )
}

/// Resolves a pinned node into the isolated world of the frame whose
/// document holds it. With `connected`, a node that is no longer in the
/// document is stale, never retargeted.
///
/// Without a `frame_id` the top frame is tried first. A node of a
/// same-origin child frame resolves there too, but its reads and input
/// coordinates belong to its own frame, so it moves to that frame's world;
/// a cross-origin child frame's node does not resolve in the top world at
/// all, so the page's other frames are searched for it.
async fn resolve_pinned(
    page: &Page,
    spec: &LocatorSpec,
    params: Value,
    connected: bool,
) -> Result<Node> {
    let (mut node, frame_id) = start(page, spec).await?;
    let found = match pinned_object(&node, &frame_id, &params, connected).await? {
        Pinned::Here(object) => Some((object, None)),
        Pinned::Frame(frame) => match pinned_object(&node, &frame, &params, connected).await? {
            Pinned::Here(object) => Some((object, Some(frame))),
            Pinned::Frame(_) | Pinned::Elsewhere => None,
        },
        Pinned::Elsewhere if spec.frame_id.is_none() => {
            child_frame_object(&node, &params, connected).await?
        }
        Pinned::Elsewhere => None,
    };
    let (object, frame) = found.ok_or_else(stale)?;
    node.object = object;
    if frame.is_some() {
        node.frame_id = frame;
    }
    Ok(node)
}

/// Where a pinned node resolved from one frame's isolated world.
enum Pinned {
    /// In this frame: the node's object.
    Here(String),
    /// In a child frame's document, reached through this one (same origin).
    Frame(String),
    /// Not reachable from this frame: another frame's or a replaced document.
    Elsewhere,
}

/// Searches the session's child frames, in tree order, for the one whose
/// isolated world resolves the pinned node; returns its object and frame.
async fn child_frame_object(
    node: &Node,
    params: &Value,
    connected: bool,
) -> Result<Option<(String, Option<String>)>> {
    fn collect(tree: &crate::cdp::FrameTree, frames: &mut Vec<String>) {
        for child in &tree.child_frames {
            frames.push(child.frame.id.clone());
            collect(child, frames);
        }
    }
    let mut frames = Vec::new();
    collect(&node.session.get_frame_tree().await?, &mut frames);
    for frame in frames {
        match pinned_object(node, &frame, params, connected).await {
            Ok(Pinned::Here(object)) => return Ok(Some((object, Some(frame)))),
            Ok(Pinned::Frame(_) | Pinned::Elsewhere) => {}
            // A frame this session cannot reach, such as one that just went
            // away or lives in another process.
            Err(error) if error.raised_by_chrome() => {
                tracing::debug!("pinned node search skipped frame {frame}: {error}");
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Resolves a pinned node in one frame's isolated world.
async fn pinned_object(
    node: &Node,
    frame_id: &str,
    params: &Value,
    connected: bool,
) -> Result<Pinned> {
    in_world(node, frame_id, |world| {
        let mut params = params.clone();
        params["objectGroup"] = json!(node.group);
        params["executionContextId"] = json!(world.context);
        let session = node.session.clone();
        let group = node.group.clone();
        async move {
            let resolved = match session.send::<_, Value>("DOM.resolveNode", &params).await {
                Err(error) if classify::is_stale_world(&error) => {
                    return Ok(Attempt::Stale(Some(error)))
                }
                // Chrome gives this both for a node this world cannot reach
                // and for a context that no longer exists. A world created
                // for this attempt, or one whose token still answers, is
                // live: the node is elsewhere.
                Err(error) if classify::node_left_document(&error) => {
                    return if world.fresh || world_answers(&session, world).await {
                        Ok(Attempt::Done(Pinned::Elsewhere))
                    } else {
                        Ok(Attempt::Stale(Some(error)))
                    };
                }
                // A pinned node is never retargeted, so one that is gone is
                // stale now, not "not yet" for a wait.
                Err(error) if classify::is(&error, classify::CdpFailure::NodeGone) => {
                    return Err(stale());
                }
                result => result?,
            };
            // A null object: the node's document is not this world's to
            // reach (a cross-origin frame's, or a replaced one).
            let Some(object) = resolved["object"]["objectId"].as_str() else {
                return Ok(Attempt::Done(Pinned::Elsewhere));
            };
            let object = object.to_owned();
            // The token proves the context is still eoka's world, not a
            // reused id that now belongs to the page.
            let checked = session
                .send::<_, Value>(
                    "Runtime.callFunctionOn",
                    &json!({
                        "objectId":object,"returnByValue":true,
                        "functionDeclaration":CHECK_WORLD,
                        "arguments":[{"value":world.token},{"value":WORLD_MISMATCH}],
                    }),
                )
                .await;
            let state = match checked {
                // The object was just created in this world, so losing it
                // means the world went too.
                Err(error) if classify::is(&error, classify::CdpFailure::ContextLost) => {
                    return Ok(Attempt::Stale(Some(error)));
                }
                Ok(reply) if world_mismatch(&reply) => return Ok(Attempt::Stale(None)),
                reply => call_value(&reply?)?,
            };
            if state["own"] != true {
                if let Some(frame) = owner_frame(&session, &object, &group).await? {
                    return Ok(Attempt::Done(Pinned::Frame(frame)));
                }
                // Another frame's document whose owner this world cannot
                // see (it sits in a cross-origin document): that frame's own
                // world has to resolve it. A template's or a detached
                // document has no window and stays here.
                if state["framed"] == true {
                    return Ok(Attempt::Done(Pinned::Elsewhere));
                }
            }
            if connected && state["connected"] != true {
                return Err(stale());
            }
            Ok(Attempt::Done(Pinned::Here(object)))
        }
    })
    .await
}

/// The id of the frame whose document holds `object`, when that document
/// belongs to a frame (not a template's or a detached one).
async fn owner_frame(session: &Session, object: &str, group: &str) -> Result<Option<String>> {
    let owner: Value = session
        .send(
            "Runtime.callFunctionOn",
            &json!({
                "objectId":object,"objectGroup":group,"returnByValue":false,
                "functionDeclaration":"function(){return this.ownerDocument.defaultView?.frameElement ?? null}",
            }),
        )
        .await?;
    let Some(owner) = owner["result"]["objectId"].as_str() else {
        return Ok(None);
    };
    let described: Value = session
        .send("DOM.describeNode", &json!({ "objectId": owner }))
        .await?;
    Ok(described["node"]["frameId"].as_str().map(str::to_owned))
}

/// The one-line locator a CSS-only string meant, when it is not CSS:
/// `text:Log in`, `label:Email`, `role:button:Save` or `css:#save`. A string
/// that parses as CSS never gets here, so it keeps its CSS meaning.
fn one_line_form(spec: &LocatorSpec) -> Option<LocatorSpec> {
    let LocatorQuery::Css { selector } = &spec.query else {
        return None;
    };
    let meant = selector.parse::<LocatorSpec>().ok()?;
    (meant.query != spec.query).then(|| LocatorSpec {
        query: meant.query,
        ..spec.clone()
    })
}

/// Names the locator that did not parse.
fn invalid_query(spec: &LocatorSpec) -> String {
    match &spec.query {
        LocatorQuery::Css { selector } => format!("invalid CSS selector {selector:?}"),
        _ => format!("invalid locator {spec}"),
    }
}

/// What a non-pinned query returns.
#[derive(Clone, Copy)]
pub(super) enum Pick {
    /// The array of every match, in order.
    All,
    /// The only match; several matches are ambiguous.
    Strict,
    /// The match at a zero-based index.
    Index(usize),
}

/// Runs a non-pinned query. Returns the node holding the picked element,
/// or the array of every match for [`Pick::All`]; `None` when nothing
/// matches.
///
/// The search widens only on a miss, so a page whose top document matches
/// pays for nothing more: first the frame's document and its open shadow
/// roots, then the same with its closed shadow roots, which only CDP can
/// hand to the isolated world. Without a `frame_id` the page's other frames
/// follow in tree order, same-process and out-of-process alike, and the
/// first frame with a match answers alone: a strict query is ambiguous only
/// within that frame.
pub(super) async fn query(page: &Page, spec: &LocatorSpec, pick: Pick) -> Result<Option<Node>> {
    let (node, frame_id) = start(page, spec).await?;
    match query_frame(node, &frame_id, spec, pick).await {
        Err(error) if error.code() == ErrorCode::InvalidArgument => {
            // A string that is not CSS but is a one-line locator
            // (`page.click("text:Log in")`) means that locator.
            match one_line_form(spec) {
                Some(meant) => Box::pin(query(page, &meant, pick)).await,
                None => Err(error),
            }
        }
        Ok(None) if spec.frame_id.is_none() => query_child_frames(page, spec, pick).await,
        result => result,
    }
}

/// The first of the page's child frames, in tree order, where `spec` matches.
async fn query_child_frames(page: &Page, spec: &LocatorSpec, pick: Pick) -> Result<Option<Node>> {
    for frame in page.frame_sessions().await?.into_iter().skip(1) {
        let frame_id = frame.info.id.clone();
        let node = Node::new(frame.session().clone(), Some(frame_id.clone()), Some(frame));
        match query_frame(node, &frame_id, spec, pick).await {
            Ok(None) => {}
            // A frame that went away or navigated while it was searched.
            Err(error) if error.raised_by_chrome() => {
                tracing::debug!("locator search skipped frame {frame_id}: {error}");
            }
            result => return result,
        }
    }
    Ok(None)
}

/// Runs the query in one frame: its open DOM, then with its closed shadow
/// roots when the open DOM has no match.
async fn query_frame(
    mut node: Node,
    frame_id: &str,
    spec: &LocatorSpec,
    pick: Pick,
) -> Result<Option<Node>> {
    let query = serde_json::to_value(&spec.query)?;
    let pick = match pick {
        Pick::All => Value::Null,
        Pick::Strict => json!({ "index": null }),
        Pick::Index(index) => json!({ "index": index }),
    };
    for closed in [false, true] {
        let Some(result) = in_world(&node, frame_id, |world| {
            run_query(&node, world, &query, &pick, closed, false)
        })
        .await?
        else {
            // No closed shadow roots: the open search was the whole search.
            return Ok(None);
        };
        if let Some(exception) = result.get("exceptionDetails") {
            if exception["exception"]["description"]
                .as_str()
                .is_some_and(|text| text.contains(AMBIGUOUS))
            {
                return Err(Error::coded(
                    ErrorCode::AmbiguousTarget,
                    "locator matched multiple elements; select first/nth explicitly",
                ));
            }
            // Any other exception means the query itself is invalid, such
            // as a CSS selector that does not parse.
            return Err(Error::invalid_argument(invalid_query(spec)));
        }
        // A miss is `null`, which has no object id.
        if let Some(object) = result["result"]["objectId"].as_str() {
            node.object = object.into();
            return Ok(Some(node));
        }
    }
    Ok(None)
}

/// One `Runtime.callFunctionOn` of `resolve.js` in `world`. With `closed`,
/// the document's closed shadow roots are resolved into the world first and
/// passed in; `None` when it has none, so the query need not run again.
async fn run_query(
    node: &Node,
    world: World,
    query: &Value,
    pick: &Value,
    closed: bool,
    by_value: bool,
) -> Result<Attempt<Option<Value>>> {
    static FUNCTION: OnceLock<String> = OnceLock::new();
    let function = FUNCTION.get_or_init(|| {
        include_str!("resolve.js")
            .replace(
                "TEXT_CANDIDATES",
                include_str!("../page/text_candidates.js"),
            )
            .replace("AMBIGUOUS", &format!("'{AMBIGUOUS}'"))
    });
    let roots = if closed {
        match closed_shadow_roots(node, world).await {
            Ok(roots) if roots.is_empty() => return Ok(Attempt::Done(None)),
            Ok(roots) => roots,
            Err(error) if classify::is_stale_world(&error) => {
                return Ok(Attempt::Stale(Some(error)))
            }
            Err(error) => return Err(error),
        }
    } else {
        Vec::new()
    };
    let mut arguments = vec![json!({"value":query}), json!({"value":pick})];
    arguments.extend(roots.iter().map(|root| json!({"objectId":root})));
    let params = json!({
        "functionDeclaration":format!(
            "function(query,pick,...closed){{if(globalThis.__eoka_world!=={}){{throw new Error('{WORLD_MISMATCH}')}}return ({function})(query,pick,closed)}}",
            world.token
        ),
        "arguments":arguments,
        "executionContextId":world.context,
        "objectGroup":node.group,
        "returnByValue":by_value,
    });
    match node
        .session
        .send::<_, Value>("Runtime.callFunctionOn", &params)
        .await
    {
        Err(error) if classify::is_stale_world(&error) => Ok(Attempt::Stale(Some(error))),
        Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
        result => result.map(|reply| Attempt::Done(Some(reply))),
    }
}

/// Levels of the DOM one `DOM.describeNode` call returns while looking for
/// closed shadow roots. Each level nests the reply's JSON twice, so this keeps
/// a reply well inside `serde_json`'s 128-level limit; deeper documents are
/// walked in more calls instead of failing.
const DESCRIBE_DEPTH: u32 = 40;

/// The parts of a described node the closed-root walk reads; every other
/// field (attributes, names, values, frame documents) is skipped unbuilt.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TreeNode {
    #[serde(default)]
    backend_node_id: i64,
    #[serde(default)]
    child_node_count: u64,
    #[serde(default)]
    shadow_root_type: Option<String>,
    #[serde(default)]
    shadow_roots: Vec<TreeNode>,
    children: Option<Vec<TreeNode>>,
}

#[derive(serde::Deserialize)]
struct Described {
    node: TreeNode,
}

impl TreeNode {
    /// Collect closed roots into `roots` and, into `cut`, nodes whose
    /// children the depth limit left out.
    fn collect(&self, roots: &mut Vec<i64>, cut: &mut Vec<i64>) {
        for root in &self.shadow_roots {
            if root.shadow_root_type.as_deref() == Some("closed") {
                roots.push(root.backend_node_id);
            }
            root.collect(roots, cut);
        }
        match &self.children {
            Some(children) => {
                for child in children {
                    child.collect(roots, cut);
                }
            }
            None if self.child_node_count > 0 => cut.push(self.backend_node_id),
            None => {}
        }
        // `contentDocument` is another frame's: not followed.
    }
}

/// The closed shadow roots of the world's document, nested ones included,
/// as objects in the world (and the node's object group). Child frames'
/// documents are left to their own worlds.
async fn closed_shadow_roots(node: &Node, world: World) -> Result<Vec<String>> {
    let document: Value = node
        .session
        .send(
            "Runtime.evaluate",
            &json!({"expression":"document","contextId":world.context,"objectGroup":node.group}),
        )
        .await?;
    let Some(document) = document["result"]["objectId"].as_str() else {
        return Ok(Vec::new());
    };
    let key = (
        node.session.session_id().to_owned(),
        world.context,
        world.token,
    );
    let cached = closed_scans()
        .get(&key)
        .filter(|scan| scan.reusable())
        .map(|scan| scan.ids.clone());
    let ids = if let Some(ids) = cached {
        ids
    } else {
        let started = Instant::now();
        let ids = scan_closed_roots(node, document).await?;
        let scan = ClosedScan {
            finished: Instant::now(),
            cost: started.elapsed(),
            ids: ids.clone(),
        };
        let mut scans = closed_scans();
        if scans.len() >= 512 {
            scans.clear();
        }
        scans.insert(key, scan);
        ids
    };
    let mut roots = Vec::with_capacity(ids.len());
    for id in ids {
        let resolved: Value = match node
            .session
            .send(
                "DOM.resolveNode",
                &json!({"backendNodeId":id,"executionContextId":world.context,"objectGroup":node.group}),
            )
            .await
        {
            Ok(resolved) => resolved,
            Err(error) if classify::is_stale_world(&error) => return Err(error),
            // A root removed since the scan.
            Err(_) => continue,
        };
        roots.extend(resolved["object"]["objectId"].as_str().map(str::to_owned));
    }
    Ok(roots)
}

/// One scan of a world's document for closed shadow roots.
///
/// Describing the whole document costs Chrome tens of milliseconds on a large
/// page, and a wait for a missing target would otherwise repeat it on every
/// poll, keeping the page's renderer busy. A scan that cost at least
/// [`CLOSED_SCAN_SLOW`] is reused for five times its cost (at most
/// [`CLOSED_SCAN_REUSE`]), so scanning takes at most about a sixth of a
/// wait; a closed root attached meanwhile is found by the next scan. Cheap
/// scans are never reused.
struct ClosedScan {
    finished: Instant,
    cost: Duration,
    ids: Vec<i64>,
}

const CLOSED_SCAN_SLOW: Duration = Duration::from_millis(20);
const CLOSED_SCAN_REUSE: Duration = Duration::from_millis(500);

impl ClosedScan {
    fn reusable(&self) -> bool {
        self.cost >= CLOSED_SCAN_SLOW
            && self.finished.elapsed() < (self.cost * 5).min(CLOSED_SCAN_REUSE)
    }
}

/// The last closed-root scan of each world, keyed by (session id, world
/// context, world token).
type ClosedScans = HashMap<(String, i64, u64), ClosedScan>;

fn closed_scans() -> MutexGuard<'static, ClosedScans> {
    static SCANS: OnceLock<Mutex<ClosedScans>> = OnceLock::new();
    SCANS.get_or_init(Default::default).lock_unpoisoned()
}

/// Backend ids of the closed shadow roots under `document`, walked in
/// [`DESCRIBE_DEPTH`]-level calls.
async fn scan_closed_roots(node: &Node, document: &str) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut cut = Vec::new();
    describe_subtree(node, json!({"objectId":document}), DESCRIBE_DEPTH)
        .await?
        .collect(&mut ids, &mut cut);
    // Deeper than one call reaches: continue from each cut node, a level of
    // cut nodes at a time.
    while !cut.is_empty() {
        let described = futures_util::future::try_join_all(
            cut.drain(..)
                .map(|id| describe_subtree(node, json!({"backendNodeId":id}), DESCRIBE_DEPTH)),
        )
        .await?;
        for tree in &described {
            tree.collect(&mut ids, &mut cut);
        }
    }
    Ok(ids)
}

/// Describe `target` (an `objectId` or `backendNodeId`) `depth` levels
/// down, piercing shadow roots. A reply nested too deeply to parse (shadow
/// roots and frame documents don't use up depth) is asked for again at half
/// the depth; the cut nodes it leaves are walked by the caller.
async fn describe_subtree(node: &Node, mut target: Value, mut depth: u32) -> Result<TreeNode> {
    loop {
        target["depth"] = json!(depth);
        target["pierce"] = json!(true);
        match node
            .session
            .send::<_, Described>("DOM.describeNode", &target)
            .await
        {
            Err(error) if error.code() == ErrorCode::Serialization && depth > 1 => depth /= 2,
            result => return result.map(|described| described.node),
        }
    }
}

/// What the page holds when a locator matches nothing.
pub(super) struct Miss {
    /// Whether the document has finished loading (`readyState` complete).
    pub(super) loaded: bool,
    /// Up to three one-line locators of the same kind whose text resembles
    /// the query's, best first.
    pub(super) similar: Vec<String>,
}

/// Inspects the page after `spec` matched nothing: whether its document has
/// loaded, and which elements of the same kind look like what was meant.
pub(super) async fn miss(page: &Page, spec: &LocatorSpec) -> Result<Miss> {
    let (node, frame_id) = start(page, spec).await?;
    let query = serde_json::to_value(&spec.query)?;
    let pick = json!({ "similar": true });
    let reply = in_world(&node, &frame_id, |world| {
        run_query(&node, world, &query, &pick, false, true)
    })
    .await?
    .unwrap_or_default();
    let value = &reply["result"]["value"];
    let similar = value["similar"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(Miss {
        // An unreadable state (a throwing page) must not keep the action waiting.
        loaded: value["loaded"].as_bool().unwrap_or(true),
        similar,
    })
}

const AMBIGUOUS: &str = "eoka: ambiguous locator";
const WORLD_MISMATCH: &str = "eoka: stale isolated world";
/// Returns an observer whose `seen` turns true on the first trusted
/// `mousemove` or `mouseover` at the target; `dispose` (or 30s) removes it.
const ARM_HOVER: &str = "function(){const target=this;const state={seen:false};const doc=this.ownerDocument;const handler=e=>{if(e.isTrusted && (e.target===target || target.contains(e.target))){state.seen=true;state.dispose()}};const timer=setTimeout(()=>state.dispose(),30000);state.dispose=()=>{clearTimeout(timer);doc.removeEventListener('mousemove',handler,true);doc.removeEventListener('mouseover',handler,true)};doc.addEventListener('mousemove',handler,true);doc.addEventListener('mouseover',handler,true);return state}";
/// Throws `stale` unless the world's token is `token`; otherwise reports
/// whether the node is connected, in this world's document, or in another
/// frame's document.
const CHECK_WORLD: &str = "function(token,stale){if(globalThis.__eoka_world!==token){throw new Error(stale)}const view=this.ownerDocument.defaultView;return {connected:this.isConnected===true,own:this.ownerDocument===document,framed:view!==null&&view!==window}}";

#[derive(Clone, Copy)]
struct World {
    context: i64,
    token: u64,
    /// Created by this lookup rather than taken from the cache.
    fresh: bool,
}

/// Whether `world` still exists and is eoka's: its token answers.
async fn world_answers(session: &Session, world: World) -> bool {
    session
        .send::<_, Value>(
            "Runtime.evaluate",
            &json!({"expression":"globalThis.__eoka_world","contextId":world.context,"returnByValue":true}),
        )
        .await
        .is_ok_and(|reply| reply["result"]["value"].as_u64() == Some(world.token))
}

/// Cached worlds keyed by (session id, frame id).
fn worlds() -> MutexGuard<'static, HashMap<(String, String), World>> {
    static WORLDS: OnceLock<Mutex<HashMap<(String, String), World>>> = OnceLock::new();
    WORLDS.get_or_init(Default::default).lock_unpoisoned()
}

/// The cached eoka isolated world for a frame, created on first use.
///
/// Creating a world per poll grew Chrome's world list on every 25ms retry.
/// A navigation destroys the world; callers detect that through the token
/// check or a lost-context error and call [`forget_isolated_world`]. The
/// token, set inside the world, also catches a reused context id.
async fn isolated_world(session: &Session, frame_id: &str) -> Result<World> {
    let key = (session.session_id().to_owned(), frame_id.to_owned());
    if let Some(world) = worlds().get(&key).copied() {
        return Ok(world);
    }
    let context = session.create_isolated_world(frame_id).await?;
    let token = fastrand::u64(1..u64::MAX >> 11);
    session
        .send::<_, Value>(
            "Runtime.evaluate",
            &json!({"expression":format!("globalThis.__eoka_world={token}"),"contextId":context}),
        )
        .await?;
    let world = World {
        context,
        token,
        fresh: false,
    };
    let mut cache = worlds();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(key, world);
    Ok(World {
        fresh: true,
        ..world
    })
}

fn forget_isolated_world(session: &Session, frame_id: &str) {
    worlds().remove(&(session.session_id().to_owned(), frame_id.to_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_selector_that_is_a_one_line_locator_means_that_locator() {
        let meant = |selector: &str| one_line_form(&LocatorSpec::css(selector).nth(1));
        let text = meant("text:Log in").unwrap();
        assert_eq!(text.to_string(), "text:Log in [match 1]");
        assert_eq!(
            meant("css:#save").unwrap().to_string(),
            "css:#save [match 1]"
        );
        assert_eq!(
            meant("label:Email").unwrap().to_string(),
            "label:Email [match 1]"
        );
        assert!(meant("#save").is_none());
        assert_eq!(
            invalid_query(&LocatorSpec::css("a[[")),
            "invalid CSS selector \"a[[\""
        );
    }

    /// A local HTTP server answering every GET with `page(path)` as HTML.
    async fn serve(page: fn(&str) -> String) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = vec![0u8; 4096];
                    let read = stream.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]);
                    let path = request.split_whitespace().nth(1).unwrap_or("/");
                    let body = page(path);
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        base
    }

    async fn launch() -> crate::Browser {
        crate::Browser::launch_with(|config| {
            config.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
            config.cdp_timeout = Duration::from_secs(5);
        })
        .await
        .unwrap()
    }

    #[test]
    fn property_sorts_only_selected_values() {
        let properties = json!({"selected": ["b", "a", "c"], "files": ["b", "a"]});
        assert_eq!(
            Node::property(&properties, "selected"),
            json!(["a", "b", "c"])
        );
        assert_eq!(Node::property(&properties, "files"), json!(["b", "a"]));
        assert_eq!(Node::property(&properties, "missing"), Value::Null);
        // A non-array `selected` is returned as it is.
        assert_eq!(
            Node::property(&json!({"selected": "a"}), "selected"),
            json!("a")
        );
    }

    #[test]
    fn world_mismatch_reads_only_the_exception_description() {
        let reply = |description: &str| json!({"exceptionDetails": {"exception": {"description": description}}});
        assert!(world_mismatch(&reply(&format!(
            "Error: {WORLD_MISMATCH}\n    at x"
        ))));
        assert!(!world_mismatch(&reply("Error: something else")));
        assert!(!world_mismatch(
            &json!({"result": {"value": WORLD_MISMATCH}})
        ));
        assert!(!world_mismatch(&json!({})));
    }

    #[test]
    fn only_node_and_backend_node_queries_are_pinned() {
        let spec = |query| LocatorSpec {
            query,
            frame_id: None,
            index: None,
        };
        let backend = spec(LocatorQuery::BackendNode { id: 7 });
        assert_eq!(pinned(&backend), Some(json!({"backendNodeId": 7})));
        assert!(is_pinned(&backend));
        let node = spec(LocatorQuery::Node { id: 3 });
        assert_eq!(pinned(&node), Some(json!({"nodeId": 3})));
        assert!(is_pinned(&node));
        for query in [
            LocatorQuery::Css {
                selector: "a".into(),
            },
            LocatorQuery::Text {
                text: "a".into(),
                exact: false,
            },
            LocatorQuery::Placeholder { text: "a".into() },
            LocatorQuery::Role {
                role: "button".into(),
                name: None,
                exact: false,
            },
            LocatorQuery::Label {
                text: "a".into(),
                exact: false,
            },
        ] {
            let spec = spec(query);
            assert_eq!(pinned(&spec), None);
            assert!(!is_pinned(&spec));
        }
    }

    #[test]
    fn with_first_index_overrides_any_index() {
        let mut spec = LocatorSpec::css("p");
        assert_eq!(with_first_index(spec.clone()).index, Some(0));
        spec.index = Some(4);
        assert_eq!(with_first_index(spec).index, Some(0));
    }

    /// The context id of the page's cached top-frame world, if any.
    fn cached_world(page: &Page) -> Option<i64> {
        let key = (
            page.session().session_id().to_owned(),
            page.target_id().to_owned(),
        );
        worlds().get(&key).map(|world| world.context)
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_an_element_from_a_previous_document_is_stale_at_once() {
        let base = serve(|path| format!("<p id=p>{}</p>", path.trim_start_matches('/'))).await;
        let browser = launch().await;
        let page = browser.new_page(&format!("{base}/old")).await.unwrap();
        let old = page.find("p").await.unwrap();
        assert_eq!(old.text().await.unwrap(), "old");
        let dead = cached_world(&page).expect("the first find caches a world");
        page.goto(format!("{base}/new")).await.unwrap();

        // A live node of the new document, pinned before any locator ran
        // there: the cached world died with the old document, so the read
        // replaces it once and succeeds.
        let new = Element {
            page: page.clone(),
            backend_node_id: backend_id_in_frames(&page, "p").await,
            frame_id: None,
            document: page.document(),
        };
        assert_eq!(new.text().await.unwrap(), "new");
        let world = cached_world(&page).expect("the replacement world is cached");
        assert_ne!(world, dead);

        // The old node is stale at once.
        let start = std::time::Instant::now();
        let error = old.text().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
        assert_eq!(cached_world(&page), Some(world));
        // Later reads keep that world: no new world per read, no waiting.
        for _ in 0..3 {
            assert_eq!(old.text().await.unwrap_err().code(), ErrorCode::TargetStale);
            assert_eq!(
                old.is_visible().await.unwrap_err().code(),
                ErrorCode::TargetStale
            );
        }
        assert_eq!(cached_world(&page), Some(world));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        // A wait on the pinned node fails at once instead of polling.
        let pinned = LocatorSpec {
            query: LocatorQuery::BackendNode {
                id: old.backend_node_id,
            },
            frame_id: None,
            index: None,
        };
        let start = std::time::Instant::now();
        let error = page
            .wait_for_expectation(
                &crate::Expectation::Visible { target: pinned },
                Duration::from_secs(10),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        // The new document resolves in the same world.
        assert_eq!(page.find("p").await.unwrap().text().await.unwrap(), "new");
        assert_eq!(cached_world(&page), Some(world));
        browser.close().await.unwrap();
    }

    /// The backend node id of the element with `id` anywhere in the page,
    /// child frames included, once it exists.
    async fn backend_id_in_frames(page: &Page, id: &str) -> i64 {
        fn find(node: &Value, id: &str) -> Option<i64> {
            let attributes = node["attributes"].as_array();
            if attributes.is_some_and(|a| a.chunks(2).any(|pair| pair[0] == "id" && pair[1] == id))
            {
                return node["backendNodeId"].as_i64();
            }
            let children = node["children"].as_array().into_iter().flatten();
            children
                .chain(node.get("contentDocument"))
                .find_map(|child| find(child, id))
        }
        for _ in 0..100 {
            let document: Value = page
                .session()
                .send("DOM.getDocument", &json!({"depth":-1,"pierce":true}))
                .await
                .unwrap();
            if let Some(found) = find(&document["root"], id) {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no element #{id} in any frame");
    }

    /// An Element pinned by backend id with no frame, as eoka-tools builds
    /// from accessibility refs, works inside a child frame: reads run in that
    /// frame's isolated world and a click lands on the element, not at its
    /// frame-local coordinates.
    async fn pinned_frame_element_works(page: &Page) {
        let button = Element {
            page: page.clone(),
            backend_node_id: backend_id_in_frames(page, "go").await,
            frame_id: None,
            document: page.document(),
        };
        let field = Element {
            page: page.clone(),
            backend_node_id: backend_id_in_frames(page, "field").await,
            frame_id: None,
            document: page.document(),
        };
        assert!(button.is_visible().await.unwrap());
        assert_eq!(button.text().await.unwrap(), "go");
        assert_eq!(
            button.get_attribute("id").await.unwrap().as_deref(),
            Some("go")
        );
        assert_eq!(field.value().await.unwrap(), "inner");
        let receipt = button
            .click()
            .expect(crate::Expectation::Text {
                target: LocatorSpec {
                    query: LocatorQuery::BackendNode {
                        id: button.backend_node_id,
                    },
                    frame_id: None,
                    index: None,
                },
                value: "clicked".into(),
                contains: false,
            })
            .timeout(Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(receipt.outcome, crate::ActionOutcome::VerifiedComplete);
        assert_eq!(button.text().await.unwrap(), "clicked");
        // The top frame's own clicks were not hit.
        assert_eq!(page.eval::<u32>("window.topClicks").await.unwrap(), 0);
    }

    fn framed_page(inner: &str) -> String {
        format!(
            "<body onclick='window.topClicks++'><script>window.topClicks=0</script>\
             <div style='margin:200px 0 0 300px'><iframe src='{inner}' style='width:300px;height:150px'></iframe></div></body>"
        )
    }

    /// Pages for nested-frame layouts; the query carries the next URL, so
    /// one router serves every origin.
    fn frames_router(path: &str) -> String {
        if let Some(next) = path.strip_prefix("/top?") {
            framed_page(next)
        } else if let Some(next) = path.strip_prefix("/mid?") {
            format!("<iframe src='{next}' style='margin:10px;width:260px;height:120px'></iframe>")
        } else if let Some(other) = path.strip_prefix("/two?") {
            format!(
                "<body onclick='window.topClicks++'><script>window.topClicks=0</script>\
                 <iframe src='{other}/blank'></iframe>\
                 <div style='margin:100px 0 0 300px'><iframe src='{other}/inner' style='width:300px;height:150px'></iframe></div></body>"
            )
        } else if path == "/blank" {
            "<p>blank</p>".into()
        } else {
            inner_page()
        }
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_a_pinned_node_resolves_in_its_own_frame_among_nested_and_sibling_frames() {
        let a = serve(frames_router).await;
        let b = serve(frames_router).await;
        let browser = launch().await;
        // Top a, child b, grandchild a: the top world can wrap the node but
        // cannot see its frame owner, which sits in b's document.
        let page = browser
            .new_page(&format!("{a}/top?{b}/mid?{a}/inner"))
            .await
            .unwrap();
        pinned_frame_element_works(&page).await;
        // Two b siblings under a: the first sibling's world can wrap the
        // second's node, but the node belongs to the second.
        page.goto(format!("{a}/two?{b}")).await.unwrap();
        pinned_frame_element_works(&page).await;
        browser.close().await.unwrap();
    }

    fn inner_page() -> String {
        "<button id=go style='margin:40px' onclick=\"this.textContent='clicked'\">go</button><input id=field value=inner>".into()
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_a_pinned_node_in_a_same_origin_frame_resolves_in_its_frame() {
        let base = serve(|path| {
            if path == "/inner" {
                inner_page()
            } else {
                framed_page("/inner")
            }
        })
        .await;
        let browser = launch().await;
        let page = browser.new_page(&format!("{base}/")).await.unwrap();
        pinned_frame_element_works(&page).await;
        browser.close().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_a_pinned_node_in_a_cross_origin_frame_resolves_in_its_frame() {
        // Another port on the same host is cross-origin but same-site, so
        // the frame stays in the page's process and session.
        let inner = serve(|_| inner_page()).await;
        let base = serve(|path| framed_page(path.strip_prefix("/?").unwrap_or_default())).await;
        let browser = launch().await;
        let page = browser
            .new_page(&format!("{base}/?{inner}/"))
            .await
            .unwrap();
        pinned_frame_element_works(&page).await;
        browser.close().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_dropping_a_match_list_releases_it_and_its_elements() {
        let browser = launch().await;
        let page = browser
            .new_page("data:text/html,<p>a</p><p>b</p>")
            .await
            .unwrap();
        let node = query(&page, &LocatorSpec::css("p"), Pick::All)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            all_elements(&page, &LocatorSpec::css("p"))
                .await
                .unwrap()
                .len(),
            2
        );
        let session = node.session.clone();
        let array = node.object.clone();
        // An element object derived from the array, as all_elements gets them.
        let properties: Value = session
            .send(
                "Runtime.getProperties",
                &json!({"objectId":array,"ownProperties":true}),
            )
            .await
            .unwrap();
        let element = properties["result"]
            .as_array()
            .unwrap()
            .iter()
            .find(|property| property["name"] == "0")
            .and_then(|property| property["value"]["objectId"].as_str())
            .unwrap()
            .to_owned();
        let call = |object: String| {
            let session = session.clone();
            async move {
                session
                    .send::<_, Value>(
                        "Runtime.callFunctionOn",
                        &json!({"objectId":object,"functionDeclaration":"function(){return 1}","returnByValue":true}),
                    )
                    .await
            }
        };
        call(element.clone()).await.unwrap();
        drop(node);
        tokio::time::timeout(Duration::from_secs(2), async {
            while call(element.clone()).await.is_ok() || call(array.clone()).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("dropping the node must release the array and its element objects");
        browser.close().await.unwrap();
    }
}
