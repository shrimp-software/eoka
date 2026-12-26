use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use futures_util::future::{join, select, Either};
use serde_json::{json, Value};

use super::{Action, ActionCall, LocatorQuery, LocatorSpec, OptionMatch};
use crate::util::LockExt;
use crate::{
    cdp::Session, error::classify, page::FrameListing, Element, Error, ErrorCode, Page, Result,
};

mod batch;
mod closed;
#[cfg(test)]
mod tests;
mod world;

use batch::*;
use closed::*;
use world::*;

/// Reads an element's state; see [`Node::properties`].
pub(super) const PROPERTIES: &str = include_str!("properties.js");

/// A read-only observation of a resolved control, without its input value.
#[derive(Debug, Clone)]
#[non_exhaustive]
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
    /// The page document an [`Element`] scope belongs to: once the page
    /// commits another one, its node id may name a different element.
    pub(crate) document: Option<u64>,
}

impl Locator {
    /// Fails with `target_stale` once an element scope's document is gone.
    fn live(&self) -> Result<()> {
        match self.document {
            Some(document) if document != self.page.document() => Err(stale()),
            _ => Ok(()),
        }
    }

    /// A locator for `target` inside the one element this locator matches
    /// (its descendants, through shadow roots), in that element's frame; an
    /// `iframe` or `frame` scope searches the document it shows.
    /// This locator stays strict: pick a row with [`nth`](Self::nth), or
    /// scope to each of [`all`](Self::all) with [`Element::locator`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let row = page.locator("tr.order").nth(2);
    /// row.locator("role:button:Cancel").click().await?;
    /// # Ok(()) }
    /// ```
    pub fn locator(&self, target: impl Into<LocatorSpec>) -> Locator {
        Locator {
            page: self.page.clone(),
            spec: target.into().within(self.spec.clone()),
            document: self.document,
        }
    }

    /// The content box of the one match, as four corners `[x1, y1, ..., x4,
    /// y4]` in content corner order (transforms keep it; it is not a
    /// normalized bounding box). Coordinates belong to the viewport of the
    /// match's own CDP session, so an out-of-process frame's are relative to
    /// that frame. Snapshot geometry, with no visibility or hit-testing
    /// guarantee. A missing match fails with `element_not_found`; a fragmented
    /// (more than one client rect) or degenerate box with `target_unavailable`.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page, frame_id: eoka::FrameId) -> eoka::Result<()> {
    /// let quad = page.locator("img").in_frame(frame_id).nth(1).content_quad().await?;
    /// println!("top-left: ({}, {})", quad[0], quad[1]);
    /// # Ok(()) }
    /// ```
    pub async fn content_quad(&self) -> Result<[f64; 8]> {
        self.live()?;
        let node = resolve(&self.page, &self.spec)
            .await?
            .ok_or_else(|| Error::element_not_found(self.spec.to_string()))?;
        let rects = node
            .call("function(){return this.getClientRects().length}", vec![])
            .await?;
        if rects != 1 {
            return Err(Error::coded(
                ErrorCode::TargetUnavailable,
                format!("{} has no single content box", self.spec),
            ));
        }
        let model: Value = node
            .session
            .send("DOM.getBoxModel", &json!({"objectId": node.object}))
            .await?;
        let quad: [f64; 8] = serde_json::from_value(model["model"]["content"].clone())?;
        let checked = crate::cdp::types::Quad(quad);
        if !checked.is_finite() || checked.is_degenerate() {
            return Err(Error::coded(
                ErrorCode::TargetUnavailable,
                format!("{} has a degenerate content box", self.spec),
            ));
        }
        Ok(quad)
    }

    /// The first current match (or the [`nth`](Self::nth) one), as a pinned
    /// handle. Several matches are not an error; no match fails with
    /// `element_not_found`. Unlike actions, this does not wait for a target.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let heading = page.locator("h1").element().await?;
    /// println!("{}", heading.text().await?);
    /// # Ok(()) }
    /// ```
    pub async fn element(&self) -> Result<Element> {
        self.live()?;
        first_element(&self.page, self.spec.clone())
            .await?
            .ok_or_else(|| Error::element_not_found(self.spec.to_string()))
    }

    /// Whether anything matches now (the [`nth`](Self::nth) match, if set).
    /// A miss is `Ok(false)`; a failure to look (a closed connection, an
    /// invalid selector) is an error. Cheaper than [`count`](Self::count),
    /// which pins every match.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// if page.locator("#cookie-banner").exists().await? {
    ///     page.locator("#cookie-banner button").click().await?;
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn exists(&self) -> Result<bool> {
        self.live()?;
        Ok(first_element(&self.page, self.spec.clone())
            .await?
            .is_some())
    }

    /// Every current match, in composed document order, as pinned handles.
    /// Ignores the index; never ambiguous.
    pub async fn all(&self) -> Result<Vec<Element>> {
        self.live()?;
        all_elements(&self.page, &self.spec).await
    }

    /// How many elements match right now.
    pub async fn count(&self) -> Result<usize> {
        Ok(self.all().await?.len())
    }

    /// Inspect the current match without dispatching input or generating a selector.
    pub async fn state(&self) -> Result<Option<ControlState>> {
        self.live()?;
        let Some((_, properties)) = resolve_read(&self.page, &self.spec).await? else {
            return Ok(None);
        };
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
    /// Restrict resolution to a pinned frame identifier (a scoped locator's
    /// outermost scope).
    pub fn in_frame(mut self, frame_id: impl Into<crate::FrameId>) -> Self {
        self.spec = self.spec.in_frame(frame_id);
        self
    }
    /// Return the serializable query.
    pub fn specification(&self) -> LocatorSpec {
        self.spec.clone()
    }

    fn call(&self, action: Action) -> ActionCall {
        let call = ActionCall::new(&self.page, action);
        match self.document {
            Some(document) => call.pinned(document),
            None => call,
        }
    }

    /// Click once.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use eoka::Expectation;
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// page.locator("role:button:Add to cart")
    ///     .click()
    ///     .expect(Expectation::text("#cart-count", "1"))
    ///     .await?;
    /// # Ok(()) }
    /// ```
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
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(page: eoka::Page) -> eoka::Result<()> {
    /// let receipt = page.locator("#search").fill("rust").await?;
    /// assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    /// # Ok(()) }
    /// ```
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
    /// Set the file input's files and verify their names and sizes. A path
    /// that is not valid UTF-8 fails when awaited, before anything is sent.
    pub fn upload<P: AsRef<std::path::Path>>(
        &self,
        files: impl IntoIterator<Item = P>,
    ) -> ActionCall {
        crate::page::upload_call(&self.page, self.spec.clone(), files)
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
            document: None,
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
    /// Records what the page does in the node's document once trusted input
    /// arrives; see [`super::effects`].
    pub(super) effect_probe: Option<String>,
    /// Whether finding the node also reads its properties; see [`resolve_read`].
    read: bool,
    /// The document of the world with this token, which an open search that
    /// missed returned.
    document: Option<(u64, String)>,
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
            read: false,
            document: None,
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
        let mut properties = self.call(PROPERTIES, vec![]).await?;
        if self.hover_observer.is_some() {
            properties["hovered"] = json!(self.pointer_arrived().await?);
        }
        Ok(properties)
    }

    /// Runs `script` on the node and returns the id of the object it returns,
    /// kept in the node's object group.
    pub(super) async fn arm(&self, script: &str) -> Result<Option<String>> {
        let result: Value = self
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({"objectId":self.object,"objectGroup":self.group,"returnByValue":false,
            "functionDeclaration":script}),
            )
            .await?;
        Ok(result["result"]["objectId"].as_str().map(Into::into))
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

    /// Whether the node lives in an out-of-process (cross-site) frame of `page`.
    pub(super) fn out_of_process(&self, page: &Page) -> bool {
        self.session.session_id() != page.session().session_id()
    }

    /// Whether trusted pointer input has reached the node since
    /// [`Self::arm_hover`]; `false` when nothing armed it.
    pub(super) async fn pointer_arrived(&self) -> Result<bool> {
        let Some(observer) = &self.hover_observer else {
            return Ok(false);
        };
        let result: Value = self.session.send("Runtime.callFunctionOn", &json!({"objectId":observer,"functionDeclaration":"function(){return this.seen}","returnByValue":true})).await?;
        Ok(result["result"]["value"] == true)
    }

    pub(super) async fn arm_hover(&mut self) -> Result<()> {
        self.hover_observer = Some(
            self.arm(ARM_HOVER)
                .await?
                .ok_or_else(|| Error::cdp_msg("Could not arm hover observation"))?,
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
    Ok(resolve_read(page, spec)
        .await?
        .is_some_and(|(_, properties)| properties["visible"] == true))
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
    resolve_pinned(page, spec, params, false, false)
        .await?
        .0
        .call(body, args)
        .await
}

/// `spec` with the first index unless it names one, so several matches are
/// not ambiguous.
fn with_first_index(mut spec: LocatorSpec) -> LocatorSpec {
    spec.index.get_or_insert(0);
    spec
}

/// The first element `spec` matches, without the strict-uniqueness check.
pub(crate) async fn first_element(page: &Page, spec: LocatorSpec) -> Result<Option<Element>> {
    let spec = &with_first_index(spec);
    in_one_document(page, |document| async move {
        match resolve(page, spec).await? {
            Some(node) => Ok(Some(element(page, &node, &node.object, document).await?)),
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

/// Every element `spec` matches, in document (or text-priority) order.
pub(crate) async fn all_elements(page: &Page, spec: &LocatorSpec) -> Result<Vec<Element>> {
    in_one_document(page, |document| all_elements_in(page, spec, document)).await
}

async fn all_elements_in(page: &Page, spec: &LocatorSpec, document: u64) -> Result<Vec<Element>> {
    let Some((node, _)) = query(page, spec, Pick::All, false).await? else {
        return Ok(Vec::new());
    };
    if let Some(ids) = batched_backend_ids(&node).await? {
        return Ok(ids
            .into_iter()
            .map(|backend_node_id| Element {
                page: page.clone(),
                backend_node_id,
                frame_id: node.frame_id.clone(),
                document,
            })
            .collect());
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
    futures_util::future::try_join_all(
        indexed
            .into_iter()
            .map(|(_, object)| element(page, &node, object, document)),
    )
    .await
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

/// A fresh node with its own object group, on the session that owns
/// `spec`'s frame, and that frame's id.
async fn start(page: &Page, spec: &LocatorSpec) -> Result<(Node, String)> {
    let mut node = Node::new(
        page.session().clone(),
        spec.frame_id.clone().map(String::from),
        None,
    );
    // Locators always run in an isolated world, so page scripts can neither
    // observe them nor patch the DOM APIs they use. A page target's main
    // frame id is its target id.
    let frame_id = match &spec.frame_id {
        Some(frame_id) => {
            let target = page.frame_target_id(frame_id.as_str()).await?;
            if *page.target_id() != target {
                node.session = page.session().attach_frame_target(&target).await?;
                node.attached = true;
            }
            frame_id.as_str().to_owned()
        }
        None => page.target_id().as_str().to_owned(),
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
        let attempted = if world.fresh {
            // Named by the command ahead of the attempt, which checks the name.
            let (named, attempted) =
                join(name_world(&node.session, frame_id, world), attempt(world)).await;
            named?;
            attempted?
        } else {
            attempt(world).await?
        };
        match attempted {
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

/// Calls `function` once with JSON `args` in the top frame's isolated world
/// and returns its awaited value. A world that is gone before `function`
/// starts is replaced; once it may have run, nothing is retried, so a
/// request it sends is never sent twice.
pub(crate) async fn call_in_top_world(
    page: &Page,
    function: &str,
    args: &[Value],
) -> Result<Value> {
    let node = Node::new(page.session().clone(), None, None);
    let frame_id = page.target_id().as_str();
    let arguments: Vec<Value> = args.iter().map(|value| json!({ "value": value })).collect();
    let reply = in_world(&node, frame_id, |world| {
        let params = json!({
            "functionDeclaration": format!(
                "function(...args){{if(globalThis.__eoka_world!=={}){{throw new Error('{WORLD_MISMATCH}')}}return ({function})(...args)}}",
                world.token
            ),
            "arguments": arguments,
            "executionContextId": world.context,
            "returnByValue": true,
            "awaitPromise": true,
        });
        let session = node.session.clone();
        async move {
            match session.send::<_, Value>("Runtime.callFunctionOn", &params).await {
                Err(error) if classify::context_not_found(&error) => {
                    Ok(Attempt::Stale(Some(error)))
                }
                Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
                result => result.map(Attempt::Done),
            }
        }
    })
    .await?;
    let reply: crate::cdp::types::RuntimeEvaluateResult = serde_json::from_value(reply)?;
    if let Some(exception) = reply.exception_details {
        return Err(Error::javascript(&exception));
    }
    Ok(reply.result.value.unwrap_or(Value::Null))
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
    Ok(find(page, spec, false).await?.map(|(node, _)| node))
}

/// [`resolve`], with the node's properties read as it is found: the read
/// goes out right behind the search and costs no round trip of its own.
pub(super) async fn resolve_read(page: &Page, spec: &LocatorSpec) -> Result<Option<(Node, Value)>> {
    Ok(match find(page, spec, true).await? {
        Some((node, Some(properties))) => Some((node, properties)),
        // The read did not run, so this one tells why.
        Some((node, None)) => {
            let properties = node.properties().await?;
            Some((node, properties))
        }
        None => None,
    })
}

/// A node that was found, and its properties if they were read with it.
type Found = (Node, Option<Value>);

async fn find(page: &Page, spec: &LocatorSpec, read: bool) -> Result<Option<Found>> {
    if let Some(params) = pinned(spec) {
        return resolve_pinned(page, spec, params, true, read)
            .await
            .map(Some);
    }
    let pick = spec.index.map_or(Pick::Strict, Pick::Index);
    Box::pin(query(page, spec, pick, read)).await
}

/// The frame whose owner element (`iframe` or `frame`) `spec` matches.
pub(crate) async fn owned_frame_id(page: &Page, spec: &LocatorSpec) -> Result<String> {
    let node = resolve(page, spec)
        .await?
        .ok_or_else(|| Error::element_not_found(spec.to_string()))?;
    match shown_frame(&node).await? {
        ShownFrame::None => Err(Error::invalid_argument(format!(
            "{spec} is not an iframe or frame element"
        ))),
        ShownFrame::Loading => Err(Error::coded(
            ErrorCode::PreconditionFailed,
            "Selected frame has no attached document",
        )),
        ShownFrame::Id(id) => Ok(id),
    }
}

/// The frame an element shows, if it is an `iframe` or `frame`.
enum ShownFrame {
    /// Not a frame element.
    None,
    /// A frame element with no document yet.
    Loading,
    /// The id of the frame it shows.
    Id(String),
}

async fn shown_frame(node: &Node) -> Result<ShownFrame> {
    let is_frame = node
        .call(
            "function(){return this.localName==='iframe'||this.localName==='frame'}",
            vec![],
        )
        .await?;
    if is_frame != Value::Bool(true) {
        return Ok(ShownFrame::None);
    }
    let described: Value = node
        .session
        .send("DOM.describeNode", &json!({"objectId": node.object}))
        .await?;
    Ok(described["node"]["frameId"]
        .as_str()
        .map_or(ShownFrame::Loading, |id| ShownFrame::Id(id.to_owned())))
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
    read: bool,
) -> Result<Found> {
    let (mut node, frame_id) = start(page, spec).await?;
    node.read = read;
    let found = match pinned_object(&node, &frame_id, &params, connected).await? {
        Pinned::Here(object, properties) => Some((object, properties, None)),
        Pinned::Frame(frame) => match pinned_object(&node, &frame, &params, connected).await? {
            Pinned::Here(object, properties) => Some((object, properties, Some(frame))),
            Pinned::Frame(_) | Pinned::Elsewhere => None,
        },
        Pinned::Elsewhere if spec.frame_id.is_none() => {
            child_frame_object(&node, &params, connected).await?
        }
        Pinned::Elsewhere => None,
    };
    let (object, properties, frame) = found.ok_or_else(stale)?;
    node.object = object;
    if frame.is_some() {
        node.frame_id = frame;
    }
    Ok((node, properties))
}

/// Where a pinned node resolved from one frame's isolated world.
enum Pinned {
    /// In this frame: the node's object, and its properties if asked for.
    Here(String, Option<Value>),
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
) -> Result<Option<(String, Option<Value>, Option<String>)>> {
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
            Ok(Pinned::Here(object, properties)) => {
                return Ok(Some((object, properties, Some(frame))));
            }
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
        let check = if node.read {
            check_and_read()
        } else {
            CHECK_WORLD
        };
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
                        "functionDeclaration":check,
                        "arguments":[{"value":world.token},{"value":WORLD_MISMATCH}],
                    }),
                )
                .await;
            let mut state = match checked {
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
            let properties = Some(state["properties"].take()).filter(|read| !read.is_null());
            Ok(Attempt::Done(Pinned::Here(object, properties)))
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
///
/// The closed roots and the list of child frames are asked for together, but
/// no frame is entered before the closed roots have missed.
async fn query(page: &Page, spec: &LocatorSpec, pick: Pick, read: bool) -> Result<Option<Found>> {
    super::types::validate_query(&spec.query)?;
    if let Some(scope) = &spec.within {
        return query_within(page, scope, spec, pick, read).await;
    }
    let (mut node, frame_id) = start(page, spec).await?;
    node.read = read;
    let node = match query_open(node, &frame_id, spec, pick, None).await? {
        Looked::Found(node, properties) => return Ok(Some((node, properties))),
        Looked::Missed(node) => node,
    };
    Box::pin(query_beyond(page, node, &frame_id, spec, pick)).await
}

/// [`query`] once the open DOM has missed: the closed shadow roots, then the
/// child frames unless `spec` names a frame.
async fn query_beyond(
    page: &Page,
    node: Node,
    frame_id: &str,
    spec: &LocatorSpec,
    pick: Pick,
) -> Result<Option<Found>> {
    let read = node.read;
    let closed = std::pin::pin!(query_closed(node, frame_id, spec, pick, None));
    if spec.frame_id.is_some() {
        return closed.await;
    }
    let listing = std::pin::pin!(FrameListing::read(page));
    let (closed, listing) = match select(closed, listing).await {
        Either::Left((Ok(None), listing)) => (None, listing.await),
        Either::Left((closed, _)) => return closed,
        Either::Right((listing, closed)) => (closed.await?, listing),
    };
    if closed.is_some() {
        return Ok(closed);
    }
    query_child_frames(page, listing, spec, pick, read).await
}

/// Runs `spec` inside the one element `scope` matches, in that element's
/// frame and isolated world. The scope's node carries the query, so its
/// object, frame session and attachment live as long as the result.
async fn query_within(
    page: &Page,
    scope: &LocatorSpec,
    spec: &LocatorSpec,
    pick: Pick,
    read: bool,
) -> Result<Option<Found>> {
    if spec.frame_id.is_some() || is_pinned(spec) {
        return Err(Error::invalid_argument(format!(
            "{spec}: a scoped locator takes its scope's frame and cannot pin a node"
        )));
    }
    let Some(mut node) = Box::pin(resolve(page, scope)).await? else {
        return Ok(None);
    };
    node.read = read;
    // An iframe's descendants are its document's, which lives in its own
    // frame (and maybe its own process).
    match shown_frame(&node).await? {
        ShownFrame::None => {}
        ShownFrame::Loading => return Ok(None),
        ShownFrame::Id(id) => {
            let mut inner = spec.clone();
            inner.within = None;
            inner.frame_id = Some(id.as_str().into());
            let result = async {
                let (mut node, frame_id) = start(page, &inner).await?;
                node.read = read;
                query_frame(node, &frame_id, spec, pick, None).await
            }
            .await;
            return match result {
                // A cross-site frame moves to its own process while it
                // loads; until then Chrome knows no frame by that id.
                Err(error) if error.raised_by_chrome() => {
                    tracing::debug!("scoped search skipped frame {id}: {error}");
                    Ok(None)
                }
                result => result,
            };
        }
    }
    let frame_id = node
        .frame_id
        .clone()
        .unwrap_or_else(|| page.target_id().as_str().to_owned());
    let scope_object = node.object.clone();
    query_frame(node, &frame_id, spec, pick, Some(&scope_object)).await
}

/// The first of the page's child frames, in tree order, where `spec` matches.
async fn query_child_frames(
    page: &Page,
    listing: Result<FrameListing>,
    spec: &LocatorSpec,
    pick: Pick,
    read: bool,
) -> Result<Option<Found>> {
    for frame in page.listed_frames(listing).await?.into_iter().skip(1) {
        let frame_id = frame.info.id.as_str().to_owned();
        let mut node = Node::new(frame.session().clone(), Some(frame_id.clone()), Some(frame));
        node.read = read;
        match query_frame(node, &frame_id, spec, pick, None).await {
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
/// roots when the open DOM has no match. With `scope` (an object in the
/// frame's isolated world), only that element's descendants match.
async fn query_frame(
    node: Node,
    frame_id: &str,
    spec: &LocatorSpec,
    pick: Pick,
    scope: Option<&str>,
) -> Result<Option<Found>> {
    match query_open(node, frame_id, spec, pick, scope).await? {
        Looked::Found(node, properties) => Ok(Some((node, properties))),
        Looked::Missed(node) => Box::pin(query_closed(node, frame_id, spec, pick, scope)).await,
    }
}

/// What a search of one frame's open DOM came to.
enum Looked {
    Found(Node, Option<Value>),
    /// The node, still without an object, to search the closed roots with.
    Missed(Node),
}

/// The part of [`query_frame`] that searches the open DOM.
async fn query_open(
    mut node: Node,
    frame_id: &str,
    spec: &LocatorSpec,
    pick: Pick,
    scope: Option<&str>,
) -> Result<Looked> {
    let search = Search::new(spec, pick, scope)?;
    let (reply, properties, token) = in_world(&node, frame_id, |world| {
        let look = run_query(&node, world, &search, &[]);
        async move {
            Ok(match look.await? {
                Attempt::Done((reply, properties)) => {
                    Attempt::Done((reply, properties, world.token))
                }
                Attempt::Stale(error) => Attempt::Stale(error),
            })
        }
    })
    .await?;
    let object = picked(spec, &reply)?;
    if reply["result"]["description"] == MISSED {
        node.document = object.map(|document| (token, document));
        return Ok(Looked::Missed(node));
    }
    Ok(match object {
        Some(object) => {
            node.object = object;
            Looked::Found(node, properties)
        }
        None => Looked::Missed(node),
    })
}

/// The part of [`query_frame`] that searches again with the closed shadow
/// roots, if there are any.
async fn query_closed(
    mut node: Node,
    frame_id: &str,
    spec: &LocatorSpec,
    pick: Pick,
    scope: Option<&str>,
) -> Result<Option<Found>> {
    let search = Search::new(spec, pick, scope)?;
    let look = in_world(&node, frame_id, |world| {
        let (node, search) = (&node, &search);
        async move {
            let roots = match closed_shadow_roots(node, world).await {
                Ok(roots) if roots.is_empty() => return Ok(Attempt::Done(None)),
                Ok(roots) => roots,
                Err(error) if classify::is_stale_world(&error) => {
                    return Ok(Attempt::Stale(Some(error)))
                }
                Err(error) => return Err(error),
            };
            Ok(match run_query(node, world, search, &roots).await? {
                Attempt::Done(look) => Attempt::Done(Some(look)),
                Attempt::Stale(error) => Attempt::Stale(error),
            })
        }
    })
    .await?;
    // No closed shadow roots: the open search was the whole search.
    let Some((reply, properties)) = look else {
        return Ok(None);
    };
    let object = picked(spec, &reply)?;
    if reply["result"]["description"] == MISSED {
        return Ok(None);
    }
    Ok(object.map(|object| {
        node.object = object;
        (node, properties)
    }))
}

/// The object a search returned, or the error of a query that is ambiguous
/// or invalid.
fn picked(spec: &LocatorSpec, reply: &Value) -> Result<Option<String>> {
    if let Some(exception) = reply.get("exceptionDetails") {
        let description = exception["exception"]["description"].as_str().unwrap_or("");
        if description.contains(AMBIGUOUS) {
            let matches = description
                .split_once(" (")
                .and_then(|(_, rest)| rest.split_once(' '))
                .map_or("several", |(count, _)| count);
            return Err(Error::coded(
                ErrorCode::AmbiguousTarget,
                format!("{spec} matched {matches} elements; pick one with .first() or .nth(i)"),
            ));
        }
        // Any other exception means the query itself is invalid, such
        // as a CSS selector that does not parse.
        return Err(Error::invalid_argument(invalid_query(spec)));
    }
    Ok(reply["result"]["objectId"].as_str().map(str::to_owned))
}

/// The arguments of `resolve.js`.
struct Search<'a> {
    query: Value,
    pick: Value,
    scope: Option<&'a str>,
}

impl<'a> Search<'a> {
    fn new(spec: &LocatorSpec, pick: Pick, scope: Option<&'a str>) -> Result<Self> {
        Ok(Self {
            query: serde_json::to_value(&spec.query)?,
            pick: match pick {
                Pick::All => Value::Null,
                Pick::Strict => json!({ "index": null }),
                Pick::Index(index) => json!({ "index": index }),
            },
            scope,
        })
    }

    /// The parameters of a `Runtime.callFunctionOn` that runs the search in
    /// `world` with these `closed` shadow roots. `body` gets `search`, a
    /// function that runs it, and `group`, the last argument.
    fn call(&self, world: World, closed: &[String], group: Option<&str>, body: &str) -> Value {
        static FUNCTION: OnceLock<String> = OnceLock::new();
        let function = FUNCTION.get_or_init(|| {
            include_str!("resolve.js")
                .replace(
                    "TEXT_CANDIDATES",
                    include_str!("../page/text_candidates.js"),
                )
                .replace("AMBIGUOUS", &format!("'{AMBIGUOUS}'"))
        });
        let scope = self.scope.map_or_else(
            || json!({ "value": null }),
            |object| json!({ "objectId": object }),
        );
        let mut arguments = vec![
            json!({"value":self.query}),
            json!({"value":self.pick}),
            scope,
            json!({"value":group}),
        ];
        arguments.extend(closed.iter().map(|root| json!({"objectId":root})));
        json!({
            "functionDeclaration":format!(
                "function(query,pick,scope,group,...closed){{if(globalThis.__eoka_world!=={}){{throw new Error('{WORLD_MISMATCH}')}}const search=()=>({function})(query,pick,scope,closed);{body}}}",
                world.token
            ),
            "arguments":arguments,
            "executionContextId":world.context,
        })
    }
}

/// How Chrome describes the document, which a search that matches nothing
/// returns: an element's description starts with its tag name.
const MISSED: &str = "#document";

/// One search in `world`: the reply, which holds the match or, on a miss, the
/// document; and the match's properties if the node asks for them. That read
/// is sent right behind the search, which leaves the match for it in the
/// isolated world.
async fn run_query(
    node: &Node,
    world: World,
    search: &Search<'_>,
    closed: &[String],
) -> Result<Attempt<(Value, Option<Value>)>> {
    let group = node.read.then_some(node.group.as_str());
    let mut params = search.call(
        world,
        closed,
        group,
        "const found=search();if(group&&found)(globalThis.__eoka_found??=new Map()).set(group,found);return found??document",
    );
    params["objectGroup"] = json!(node.group);
    let send = |params| async move {
        node.session
            .send::<_, Value>("Runtime.callFunctionOn", &params)
            .await
    };
    let (reply, properties) = if node.read {
        let read = send(json!({
            "functionDeclaration":format!(
                "function(group){{if(globalThis.__eoka_world!=={})return null;const found=globalThis.__eoka_found?.get(group);globalThis.__eoka_found?.delete(group);return found?({PROPERTIES}).call(found):null}}",
                world.token
            ),
            "arguments":[{"value":node.group}],
            "executionContextId":world.context,
            "returnByValue":true,
        }));
        let (reply, properties) = join(send(params), read).await;
        let properties = properties.and_then(|reply| call_value(&reply)).ok();
        (reply, properties.filter(|read| !read.is_null()))
    } else {
        (send(params).await, None)
    };
    match reply {
        Err(error) if classify::is_stale_world(&error) => Ok(Attempt::Stale(Some(error))),
        Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
        result => result.map(|reply| Attempt::Done((reply, properties))),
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
    let mut search = Search::new(spec, Pick::All, None)?;
    search.pick = json!({ "similar": true });
    let reply = in_world(&node, &frame_id, |world| {
        let mut params = search.call(world, &[], None, "return search()");
        params["returnByValue"] = json!(true);
        let session = node.session.clone();
        async move {
            match session
                .send::<_, Value>("Runtime.callFunctionOn", &params)
                .await
            {
                Err(error) if classify::is_stale_world(&error) => Ok(Attempt::Stale(Some(error))),
                Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
                result => result.map(Attempt::Done),
            }
        }
    })
    .await?;
    let value = &reply["result"]["value"];
    // Suggestions from the whole page would point outside a scope.
    let similar = value["similar"]
        .as_array()
        .filter(|_| spec.within.is_none())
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
