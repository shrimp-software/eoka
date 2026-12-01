use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::{json, Value};

use super::{Action, ActionOptions, ActionReceipt, LocatorQuery, LocatorSpec};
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
pub struct Locator {
    pub(crate) page: Page,
    pub(crate) spec: LocatorSpec,
}

impl Locator {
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

    /// Click once and verify the supplied completion condition.
    pub async fn click(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(Action::click(self.spec.clone(), false), options)
            .await
    }
    /// Replace and verify the target value.
    pub async fn fill(&self, value: &str, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(Action::fill(self.spec.clone(), value), options)
            .await
    }
    /// Set and verify selected option values.
    pub async fn select(
        &self,
        values: Vec<String>,
        options: ActionOptions,
    ) -> Result<ActionReceipt> {
        self.run(
            Action::Select {
                target: self.spec.clone(),
                values,
            },
            options,
        )
        .await
    }
    /// Double-click and verify the supplied completion condition.
    pub async fn double_click(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(
            Action::Click {
                target: self.spec.clone(),
                human: false,
                double: true,
            },
            options,
        )
        .await
    }
    /// Move the pointer over the target and verify hover.
    pub async fn hover(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(Action::hover(self.spec.clone()), options).await
    }
    /// Focus the target and type without clearing; verify the supplied condition.
    pub async fn type_text(&self, text: &str, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(Action::type_text(self.spec.clone(), text), options)
            .await
    }
    /// Focus the target and verify focus.
    pub async fn focus(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(
            Action::Focus {
                target: self.spec.clone(),
            },
            options,
        )
        .await
    }
    /// Focus the target, press Enter and verify the supplied condition.
    pub async fn submit(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(
            Action::Submit {
                target: self.spec.clone(),
            },
            options,
        )
        .await
    }
    /// Scroll the target into the viewport and verify it is there.
    pub async fn scroll_into_view(&self, options: ActionOptions) -> Result<ActionReceipt> {
        self.run(
            Action::ScrollIntoView {
                target: self.spec.clone(),
            },
            options,
        )
        .await
    }
    async fn run(&self, action: Action, options: ActionOptions) -> Result<ActionReceipt> {
        self.page.act(action, options).await
    }
    /// Set and verify the uploaded files.
    pub async fn upload(
        &self,
        files: Vec<String>,
        options: ActionOptions,
    ) -> Result<ActionReceipt> {
        self.run(
            Action::Upload {
                target: self.spec.clone(),
                files,
            },
            options,
        )
        .await
    }
}

impl Page {
    /// Create a lazy CSS locator requiring a unique match.
    pub fn locator(&self, selector: &str) -> Locator {
        self.locator_spec(LocatorSpec::css(selector))
    }
    /// Create a lazy, case-insensitive text locator.
    pub fn locator_text(&self, text: &str) -> Locator {
        self.locator_spec(LocatorSpec::text(text))
    }
    /// Bind a serializable locator to this page.
    pub fn locator_spec(&self, spec: LocatorSpec) -> Locator {
        Locator {
            page: self.clone(),
            spec,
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
    hover_observer: Option<String>,
}

impl Node {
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

    pub(super) async fn arm_hover(&mut self) -> Result<()> {
        let result: Value = self.session.send("Runtime.callFunctionOn", &json!({"objectId":self.object,"objectGroup":self.group,"returnByValue":false,
            "functionDeclaration":"function(){const target=this;const state={seen:false};const doc=this.ownerDocument;const handler=e=>{if(e.isTrusted && (e.target===target || target.contains(e.target))){state.seen=true;state.dispose()}};const timer=setTimeout(()=>state.dispose(),30000);state.dispose=()=>{clearTimeout(timer);doc.removeEventListener('mousemove',handler,true);doc.removeEventListener('mouseover',handler,true)};doc.addEventListener('mousemove',handler,true);doc.addEventListener('mouseover',handler,true);return state}"})).await?;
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
        let observer = self.hover_observer.take();
        crate::util::spawn_detached(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                if let Some(observer)=observer {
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
fn first(mut spec: LocatorSpec) -> LocatorSpec {
    spec.index = Some(0);
    spec
}

/// The first element `spec` matches, without the strict-uniqueness check.
pub(crate) async fn first_element(page: &Page, spec: LocatorSpec) -> Result<Option<Element>> {
    match resolve(page, &first(spec)).await? {
        Some(node) => Ok(Some(node.element(page).await?)),
        None => Ok(None),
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
    let Some(node) = resolve(page, &first(spec)).await? else {
        return Ok(Visibility::Missing);
    };
    if node.properties().await?["visible"] != true {
        return Ok(Visibility::Hidden);
    }
    Ok(Visibility::Visible(if element {
        Some(node.element(page).await?)
    } else {
        None
    }))
}

/// Every element `spec` matches, in document (or text-priority) order.
pub(crate) async fn all_elements(page: &Page, spec: &LocatorSpec) -> Result<Vec<Element>> {
    let (node, count) = resolve_all(page, spec).await?;
    if count == 0 {
        return Ok(Vec::new());
    }
    // Indexed properties of the isolated-world array, in its object group so
    // dropping `node` releases them too.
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
    let elements =
        futures_util::future::try_join_all(indexed.into_iter().map(|(_, object)| async {
            Ok::<_, Error>(Element {
                page: page.clone(),
                backend_node_id: describe(&node.session, object).await?,
            })
        }))
        .await?;
    drop(node);
    Ok(elements)
}

/// The backend node id of a remote object.
async fn describe(session: &Session, object: &str) -> Result<i64> {
    let described: Value = session
        .send("DOM.describeNode", &json!({ "objectId": object }))
        .await?;
    described["node"]["backendNodeId"]
        .as_i64()
        .ok_or_else(|| Error::cdp("DOM.describeNode", -1, "No backendNodeId returned"))
}

impl Node {
    /// A handle pinned to this node's backend id. Top frame only.
    async fn element(&self, page: &Page) -> Result<Element> {
        Ok(Element {
            page: page.clone(),
            backend_node_id: describe(&self.session, &self.object).await?,
        })
    }
}

/// A fresh node with its own object group, on the session that owns
/// `spec`'s frame, and that frame's id.
async fn start(page: &Page, spec: &LocatorSpec) -> Result<(Node, String)> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut node = Node {
        session: page.session().clone(),
        object: String::new(),
        frame_id: spec.frame_id.clone(),
        group: format!("eoka-action-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
        attached: false,
        hover_observer: None,
    };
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

/// Runs `attempt` in the frame's cached isolated world, replacing the world
/// up to twice when it turns out stale. When it stays stale the last real CDP
/// error is returned, so navigation-race checks still recognise it.
async fn in_world<T, F, Fut>(node: &Node, frame_id: &str, attempt: F) -> Result<T>
where
    F: Fn(World) -> Fut,
    Fut: std::future::Future<Output = Result<Attempt<T>>>,
{
    let mut last = None;
    for _ in 0..3 {
        let world = isolated_world(&node.session, frame_id).await?;
        match attempt(world).await? {
            Attempt::Done(value) => return Ok(value),
            Attempt::Stale(error) => {
                forget_isolated_world(&node.session, frame_id);
                last = error.or(last);
            }
        }
    }
    Err(last.unwrap_or_else(classify::world_replaced))
}

/// The lost-context errors a cached world can produce.
fn stale_context(error: &Error) -> bool {
    classify::is(error, classify::CdpFailure::ContextLost)
}

/// The `DOM.resolveNode` parameters for a pinned query, or `None`.
fn pinned(spec: &LocatorSpec) -> Option<Value> {
    match spec.query {
        LocatorQuery::BackendNode { id } => Some(json!({"backendNodeId": id})),
        LocatorQuery::Node { id } => Some(json!({"nodeId": id})),
        LocatorQuery::Css { .. }
        | LocatorQuery::Text { .. }
        | LocatorQuery::Placeholder { .. }
        | LocatorQuery::Role { .. } => None,
    }
}

pub(super) async fn resolve(page: &Page, spec: &LocatorSpec) -> Result<Option<Node>> {
    if let Some(params) = pinned(spec) {
        return resolve_pinned(page, spec, params, true).await.map(Some);
    }
    let (mut node, count) = resolve_all(page, spec).await?;
    let index = spec.index.unwrap_or(0);
    if count == 0 || index >= count {
        return Ok(None);
    }
    if count > 1 && spec.index.is_none() {
        return Err(Error::coded(
            ErrorCode::AmbiguousTarget,
            "locator matched multiple elements; select first/nth explicitly",
        ));
    }
    let result: Value = node
        .session
        .send(
            "Runtime.callFunctionOn",
            &json!({
                "objectId":node.object,"functionDeclaration":"function(i){return this[i]}",
                "arguments":[{"value":index}],"returnByValue":false,"objectGroup":node.group,
            }),
        )
        .await?;
    node.object = result["result"]["objectId"]
        .as_str()
        .ok_or_else(|| Error::cdp_msg("Locator element disappeared"))?
        .into();
    Ok(Some(node))
}

/// Resolves a pinned node into the frame's isolated world. With `connected`,
/// a node that is no longer in the document is stale, never retargeted.
async fn resolve_pinned(
    page: &Page,
    spec: &LocatorSpec,
    params: Value,
    connected: bool,
) -> Result<Node> {
    let stale = || {
        Error::coded(
            ErrorCode::TargetStale,
            "pinned element no longer refers to a live node",
        )
    };
    let (mut node, frame_id) = start(page, spec).await?;
    let object = in_world(&node, &frame_id, |world| {
        let mut params = params.clone();
        params["objectGroup"] = json!(node.group);
        params["executionContextId"] = json!(world.context);
        let session = node.session.clone();
        async move {
            let resolved = match session.send::<_, Value>("DOM.resolveNode", &params).await {
                Err(error) if stale_context(&error) => return Ok(Attempt::Stale(Some(error))),
                result => result?,
            };
            let object = resolved["object"]["objectId"]
                .as_str()
                .ok_or_else(stale)?
                .to_owned();
            // The token proves the context is still eoka's world, not a
            // reused id that now belongs to the page.
            let checked = session
                .send::<_, Value>(
                    "Runtime.callFunctionOn",
                    &json!({
                        "objectId":object,"returnByValue":true,
                        "functionDeclaration":"function(token,stale){if(globalThis.__eoka_world!==token){throw new Error(stale)}return this.isConnected===true}",
                        "arguments":[{"value":world.token},{"value":WORLD_MISMATCH}],
                    }),
                )
                .await;
            match checked {
                Err(error) if stale_context(&error) => Ok(Attempt::Stale(Some(error))),
                Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
                Ok(reply) => {
                    if connected && call_value(&reply)?.as_bool() != Some(true) {
                        return Err(stale());
                    }
                    Ok(Attempt::Done(object))
                }
                Err(error) => Err(error),
            }
        }
    })
    .await?;
    node.object = object;
    Ok(node)
}

/// Runs a non-pinned query in the frame's isolated world and returns the node
/// holding the array of every match, in order, and its length.
pub(super) async fn resolve_all(page: &Page, spec: &LocatorSpec) -> Result<(Node, usize)> {
    let (mut node, frame_id) = start(page, spec).await?;
    let query = serde_json::to_string(&spec.query)?;
    let expression = format!(
        "({})({query})",
        include_str!("resolve.js").replace(
            "TEXT_CANDIDATES",
            include_str!("../page/text_candidates.js")
        )
    );
    let result: Value = in_world(&node, &frame_id, |world| {
        let guarded = format!(
            "(()=>{{if(globalThis.__eoka_world!=={}){{throw new Error('{WORLD_MISMATCH}')}}return {expression}}})()",
            world.token
        );
        let params = json!({"expression":guarded,"objectGroup":node.group,"returnByValue":false,"contextId":world.context});
        let session = node.session.clone();
        async move {
            match session.send::<_, Value>("Runtime.evaluate", &params).await {
                Err(error) if stale_context(&error) => Ok(Attempt::Stale(Some(error))),
                Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
                result => result.map(Attempt::Done),
            }
        }
    })
    .await?;
    // Any exception other than a stale world means the query itself is
    // invalid, such as a CSS selector that does not parse.
    if result.get("exceptionDetails").is_some() {
        return Err(Error::invalid_argument("invalid locator query"));
    }
    node.object = result["result"]["objectId"]
        .as_str()
        .ok_or_else(|| Error::cdp_msg("Locator did not return an array"))?
        .into();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a JavaScript array length is at most 2^32 - 1, which fits usize on 32- and 64-bit targets"
    )]
    let count = node
        .call("function(){return this.length}", vec![])
        .await?
        .as_u64()
        .ok_or_else(|| Error::cdp_msg("Invalid locator count"))? as usize;
    Ok((node, count))
}

const WORLD_MISMATCH: &str = "eoka: stale isolated world";

#[derive(Clone, Copy)]
struct World {
    context: i64,
    token: u64,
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
    let world = World { context, token };
    let mut cache = worlds();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(key, world);
    Ok(world)
}

fn forget_isolated_world(session: &Session, frame_id: &str) {
    worlds().remove(&(session.session_id().to_owned(), frame_id.to_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    #[ignore = "requires Chrome"]
    async fn chrome_dropping_a_match_list_releases_it_and_its_elements() {
        let browser = crate::Browser::launch_with(|config| {
            config.chrome_path = std::env::var("EOKA_TEST_CHROME_PATH").ok();
            config.cdp_timeout = Duration::from_secs(5);
        })
        .await
        .unwrap();
        let page = browser
            .new_page("data:text/html,<p>a</p><p>b</p>")
            .await
            .unwrap();
        let (node, count) = resolve_all(&page, &LocatorSpec::css("p")).await.unwrap();
        assert_eq!(count, 2);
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
