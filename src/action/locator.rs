use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use futures_util::stream::FuturesOrdered;
use futures_util::{FutureExt, StreamExt};
use serde_json::{json, Value};

use super::{Action, ActionCall, LocatorQuery, LocatorSpec, OptionMatch};
use crate::error::{classify, Motion};
use crate::page::{AttachedFrame, FrameRoute, FrameSession, Outline, PathFrame, Unmapped};
use crate::util::LockExt;
use crate::{cdp::Session, Element, Error, ErrorCode, Page, Result};

mod batch;
mod closed;
#[cfg(test)]
mod tests;
mod unread;
mod world;

use batch::*;
use closed::*;
pub(super) use unread::Unread;
use world::*;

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
        let node = resolve(&self.page, &self.spec, None)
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
    /// invalid selector) is an error.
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
        let spec = &with_first_index(self.spec.clone());
        in_one_document(&self.page, |_| async {
            Ok(sure(&self.page, spec, Pick::one(spec), None)
                .await?
                .is_some())
        })
        .await
    }

    /// Every current match, in composed document order, as pinned handles.
    /// Ignores the index; never ambiguous.
    pub async fn all(&self) -> Result<Vec<Element>> {
        self.live()?;
        all_elements(&self.page, &self.spec).await
    }

    /// How many elements match right now.
    pub async fn count(&self) -> Result<usize> {
        self.live()?;
        in_one_document(&self.page, |_| async {
            let Some(matches) = sure(&self.page, &self.spec, Pick::All, None).await? else {
                return Ok(0);
            };
            let length = matches
                .call("function(){return this.length}", vec![])
                .await?;
            Ok(serde_json::from_value(length)?)
        })
        .await
    }

    /// Inspect the current match without dispatching input or generating a selector.
    pub async fn state(&self) -> Result<Option<ControlState>> {
        self.live()?;
        let look = Some(Look::state());
        let pick = Pick::whole(&self.spec);
        let Some(mut node) = sure(&self.page, &self.spec, pick, look.as_ref()).await? else {
            return Ok(None);
        };
        let properties = node.look().await?;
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
    /// Focus the target, a field of the form, and press Enter. An element that
    /// can never take focus, such as the `<form>` itself, fails at once.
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
    /// Set the file input's files and verify that their names and sizes
    /// reached it; the page may empty or replace the input right after. A path
    /// that is not valid UTF-8 fails when awaited, before anything is sent.
    pub fn upload<P: AsRef<std::path::Path>>(
        &self,
        files: impl IntoIterator<Item = P>,
    ) -> ActionCall {
        crate::page::upload_call(&self.page, self.spec.clone(), files)
    }
    /// Drag the target by a viewport offset in CSS pixels. The pointer slows
    /// into the end point and never passes it. A target the page marks
    /// `draggable` takes part in HTML drag and drop.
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

/// What a press may land on to count as reaching a [`Node`]; `spot.js` tells.
#[derive(Clone, Copy)]
pub(super) enum Press {
    /// The node itself.
    Target,
    /// Also the node's own label, where that covers it.
    Label,
    /// The node, a piece of a hidden control's label, but no link or other
    /// control in it.
    Part,
}

impl Press {
    const fn name(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::Label => "label",
            Self::Part => "part",
        }
    }
}

/// A script that calls `spot` or `focused`, which `spot.js` (with
/// `written_on.js` and `area.js`) and `focus.js` define for it.
macro_rules! with_helpers {
    ($file:literal) => {
        concat!(
            "function(...args){",
            include_str!("written_on.js"),
            include_str!("drawn_by.js"),
            include_str!("area.js"),
            include_str!("spot.js"),
            include_str!("focus.js"),
            include_str!("tucked_in.js"),
            "return (",
            include_str!($file),
            ").apply(this,args)}"
        )
    };
}
/// Where a person's pointer goes on its target; see `aim.js`.
const AIM: &str = concat!(
    "function(...args){",
    include_str!("hover_route.js"),
    "return (",
    with_helpers!("aim.js"),
    ").apply(this,args)}"
);

/// [`Node::properties`], and whether the node's document still has scripts to
/// run before its first input.
const BEFORE_INPUT: &str = concat!(
    "function(by){const properties=(",
    with_helpers!("properties.js"),
    ").call(this,by);",
    include_str!("first_input.js"),
    "properties.scriptsPending=scriptsPending();return properties}"
);

/// [`Node::properties`], and whether the node shows a text in the page's own
/// spelling, for a text expectation.
const SPELLED: &str = concat!(
    "function(by,wanted,exact){",
    include_str!("unseen.js"),
    include_str!("spelled_in.js"),
    "const properties=(",
    with_helpers!("properties.js"),
    ").call(this,by);properties.spelled=(",
    include_str!("spelled.js"),
    ").call(this,properties.text,wanted,exact);return properties}"
);

/// What to read of a node in the round trip that finds it.
#[derive(Clone)]
pub(super) struct Look {
    script: &'static str,
    args: Vec<Value>,
    press: Press,
}

impl Look {
    /// [`Node::properties`].
    pub(super) fn state() -> Self {
        Self::by(PROPERTIES, Press::Target)
    }

    /// [`Node::properties`], where `spelled` tells whether the node shows `wanted`
    /// as the page spells it, in letters that CSS changes.
    pub(super) fn text(wanted: &str, exact: bool) -> Self {
        let mut look = Self::by(SPELLED, Press::Target);
        look.args.extend([json!(wanted), json!(exact)]);
        look
    }

    /// [`Node::properties_before_input`]. With `Press::Label` a press on the
    /// node's own label counts as one on the node.
    pub(super) fn before_input(press: Press) -> Self {
        Self::by(BEFORE_INPUT, press)
    }

    fn by(script: &'static str, press: Press) -> Self {
        Self {
            script,
            args: vec![json!(press.name())],
            press,
        }
    }
}

/// [`Node::properties`].
pub(super) const PROPERTIES: &str = with_helpers!("properties.js");

/// The same question about the top document alone.
const SCRIPTS_PENDING: &str = concat!(
    "()=>{",
    include_str!("first_input.js"),
    "return scriptsPending()}"
);

/// The way from a node's frame up to the page.
enum Way {
    Unknown,
    /// The frames on it, from looking up the node's own.
    Frames(Vec<PathFrame>),
    Found(Arc<FrameRoute>),
}

pub(super) struct Node {
    pub session: Session,
    pub object: String,
    pub frame_id: Option<String>,
    group: String,
    /// Keeps an out-of-process frame's session attached while the node lives.
    frame: Option<Arc<AttachedFrame>>,
    way: Mutex<Way>,
    press: Press,
    /// The functions kept by the world that holds `object`.
    kept: Kept,
    /// Whether only the wider search found it; see [`Reach`].
    pub unusual: bool,
    /// The properties that made it ready for the action. They are older than
    /// the action's own reads: nothing may be pressed on their word alone.
    pub prepared: Option<Value>,
    look: Option<Look>,
    /// What `look` read as the node was found.
    looked: Option<Value>,
    hover_observer: Option<String>,
    effect_probe: Option<String>,
    effects_armed: Option<tokio::time::Instant>,
}

/// `focus.js` answers for an editable node, `false` for any other.
pub(super) const TAKES_TEXT: &str = concat!(
    "function(){",
    include_str!("focus.js"),
    "return (",
    include_str!("input_target.js"),
    ").call(this)}"
);

impl Node {
    /// A node, not yet holding an object, with its own object group.
    fn new(session: Session, frame_id: Option<String>, frame: Option<Arc<AttachedFrame>>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            session,
            object: String::new(),
            frame_id,
            group: format!("eoka-action-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            frame,
            way: Mutex::new(Way::Unknown),
            press: Press::Target,
            kept: Kept::default(),
            unusual: false,
            prepared: None,
            look: None,
            looked: None,
            hover_observer: None,
            effect_probe: None,
            effects_armed: None,
        }
    }

    /// The parameters of a `Runtime.callFunctionOn` of `body` on the node.
    /// Report its reply with [`Self::called`].
    pub(super) fn call_params(&self, body: &'static str, args: Vec<Value>) -> Value {
        self.params(&self.kept.method(body), args)
    }

    /// Chrome answered a call of `body`: from now on the world keeps it.
    pub(super) fn called(&self, body: &'static str) {
        self.kept.note(body);
    }

    fn params(&self, declaration: &str, args: Vec<Value>) -> Value {
        json!({
            "objectId":self.object, "functionDeclaration":declaration,
            "arguments":args.into_iter().map(|value| json!({"value":value})).collect::<Vec<_>>(),
            "returnByValue":true, "awaitPromise":true,
        })
    }

    pub(super) async fn call(&self, body: &'static str, args: Vec<Value>) -> Result<Value> {
        let result: Value = self
            .session
            .send("Runtime.callFunctionOn", &self.call_params(body, args))
            .await?;
        self.called(body);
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

    /// Whether a contenteditable editor shows `text`, line breaks included
    /// (its `value` property is `textContent`, which has none). `false` for
    /// any other element.
    pub(super) async fn editor_shows(&self, properties: &Value, text: &Value) -> Result<bool> {
        Ok(self
            .editor_text(properties, text)
            .await?
            .is_some_and(|(shown, text)| shown == text))
    }

    /// [`Self::editor_shows`], where lines that `CodeMirror` does not draw, out
    /// of view, may read anything.
    pub(super) async fn editor_agrees(&self, properties: &Value, text: &Value) -> Result<bool> {
        let texts = self.editor_text(properties, text).await?;
        Ok(texts.is_some_and(|(shown, text)| agrees(&shown, &text)))
    }

    /// Whether this is an editable number, such as the day of a date in parts,
    /// that stands at `wanted`: "7" may show as "07", or as a month's name.
    pub(super) async fn counts_as(&self, wanted: &Value) -> Result<bool> {
        const COUNTS: &str = "function(wanted){const now=this.getAttribute('role')==='spinbutton'&&this.getAttribute('aria-valuenow');return !!now&&/^\\d+$/.test(wanted)&&Number(now)===Number(wanted)}";
        Ok(self.call(COUNTS, vec![wanted.clone()]).await? == true)
    }

    /// What a contenteditable editor shows, and `text` spelled the same way.
    async fn editor_text(
        &self,
        properties: &Value,
        text: &Value,
    ) -> Result<Option<(String, String)>> {
        let (true, Some(text)) = (properties["editor"] == true, text.as_str()) else {
            return Ok(None);
        };
        let shown = self.call(include_str!("editor_text.js"), vec![]).await?;
        let shown = shown.as_str().unwrap_or_default().to_owned();
        Ok(Some((shown, text.replace('\u{a0}', " "))))
    }

    /// Whether keys go to the node, given what `focus.js` answered: the pages
    /// around its frame are asked when only they know.
    pub(super) async fn has_focus(&self, page: &Page, focused: &Value) -> Result<bool> {
        match &self.frame_id {
            Some(frame) if focused.is_null() => page.frame_has_focus(frame).await,
            // Without a frame, the page itself is an iframe's target.
            _ => Ok(*focused != false),
        }
    }

    /// Whether the page replaces the node between the next press and its
    /// release, which then makes no click. Answers at the release.
    pub(super) async fn click_lost(&self) -> Result<bool> {
        let mut params = self.call_params(include_str!("click_lost.js"), vec![]);
        params["awaitPromise"] = json!(true);
        let result = self.session.send("Runtime.callFunctionOn", &params).await?;
        Ok(call_value(&result)? == true)
    }

    /// `focus.js` answers for an editable node, `false` for any other.
    pub(super) async fn takes_text(&self) -> Result<Value> {
        self.call(TAKES_TEXT, vec![]).await
    }

    /// The property `field`, with `focused` decided by [`Self::has_focus`].
    pub(super) async fn settled_property(
        &self,
        page: &Page,
        properties: &Value,
        field: &str,
    ) -> Result<Value> {
        if field == "focused" {
            return Ok(json!(self.has_focus(page, &properties[field]).await?));
        }
        Ok(Self::property(properties, field))
    }

    fn with_look(mut self, look: Option<&Look>) -> Self {
        if let Some(look) = look {
            self.press = look.press;
            self.look = Some(look.clone());
        }
        self
    }

    /// What the [`Look`] that this node was found with reads of it: the
    /// answer that came with the node, if one did.
    pub(super) async fn look(&mut self) -> Result<Value> {
        match (self.looked.take(), &self.look) {
            (Some(looked), _) => Ok(looked),
            (None, Some(look)) => self.call(look.script, look.args.clone()).await,
            (None, None) => self.properties().await,
        }
    }

    pub(super) async fn properties(&self) -> Result<Value> {
        self.read(PROPERTIES).await
    }

    /// [`Self::properties`] for a node about to get input: `scriptsPending`
    /// tells whether to wait for its document; see `first_input.js`.
    pub(super) async fn properties_before_input(&self) -> Result<Value> {
        self.read(BEFORE_INPUT).await
    }

    /// Calls `script` with what counts as a hit, as `properties.js` takes it.
    pub(super) async fn call_by_press(&self, script: &'static str) -> Result<Value> {
        self.call(script, vec![json!(self.press.name())]).await
    }

    async fn read(&self, script: &'static str) -> Result<Value> {
        if self.hover_observer.is_none() {
            return self.call_by_press(script).await;
        }
        let (properties, arrived) =
            futures_util::future::join(self.call_by_press(script), self.pointer_arrived()).await;
        let mut properties = properties?;
        properties["hovered"] = json!(arrived?);
        Ok(properties)
    }

    /// Runs `script` on the node and returns the id of the object it returns,
    /// kept in the node's object group.
    async fn arm(&self, script: &'static str) -> Result<Option<String>> {
        let armed = self.call_at(&self.object, script, vec![]).await?;
        Ok(armed["objectId"].as_str().map(Into::into))
    }

    /// Runs `script` on another object of the node's world and returns what
    /// it returns as a `RemoteObject`, kept in the node's object group.
    pub(super) async fn call_at(
        &self,
        object: &str,
        script: &'static str,
        args: Vec<Value>,
    ) -> Result<Value> {
        let returned = self.returned(object, self.call_params(script, args)).await;
        if returned.is_ok() {
            self.called(script);
        }
        returned
    }

    /// Sends `params` for `object` and returns what the call returns.
    async fn returned(&self, object: &str, mut params: Value) -> Result<Value> {
        params["objectId"] = json!(object);
        params["objectGroup"] = json!(self.group);
        params["returnByValue"] = json!(false);
        let mut result: Value = self.session.send("Runtime.callFunctionOn", &params).await?;
        call_value(&result)?;
        Ok(result["result"].take())
    }

    /// For a checkbox or radio button that the page hides: makes this node the
    /// visible piece of its label, which a person clicks instead. For a slider,
    /// the thumb that its input is tucked away in. False,
    /// changing nothing, if there is none or the control itself shows.
    pub(super) async fn stand_in(&mut self) -> Result<bool> {
        let Some(part) = self.arm(with_helpers!("stand_in.js")).await? else {
            return Ok(false);
        };
        self.object = part;
        self.press = Press::Part;
        Ok(true)
    }

    /// The value the field holds once `value` is assigned, or null if it cannot;
    /// with a key to press for some sliders. See `normalize_fill.js`.
    pub(super) async fn normalized(&self, value: &str) -> Result<Value> {
        self.call(with_helpers!("normalize_fill.js"), vec![json!(value)])
            .await
    }

    /// Whether a press at `offset`, which [`Self::aim`] gave, would still go to
    /// the target and to no control that has shown up inside it since.
    pub(super) async fn still_clear(&self, offset: (f64, f64)) -> Result<bool> {
        let none = Value::Null;
        let args = vec![
            json!(self.press.name()),
            json!(0),
            json!(0),
            none,
            json!(offset),
        ];
        Ok(self.call(AIM, args).await? == true)
    }

    /// What `aim.js` gives for these fractions of the target's half-size and
    /// a pointer that is `from` away from the target's point.
    pub(super) async fn aim(
        &self,
        fx: f64,
        fy: f64,
        from: Option<(f64, f64)>,
    ) -> Result<super::perform::Aim> {
        let args = vec![json!(self.press.name()), json!(fx), json!(fy), json!(from)];
        Ok(serde_json::from_value(self.call(AIM, args).await?)?)
    }

    /// Starts recording what the page does in this node's document once
    /// trusted input arrives; see [`super::effects`].
    pub(super) async fn arm_effects(&mut self) -> Result<()> {
        self.effects_armed = Some(tokio::time::Instant::now());
        let params = self.params(super::effects::ARM, vec![]);
        let probe = self.returned(&self.object, params).await?;
        self.effect_probe = probe["objectId"].as_str().map(Into::into);
        Ok(())
    }

    /// When [`Self::arm_effects`] began.
    pub(super) fn effects_armed(&self) -> Option<tokio::time::Instant> {
        self.effects_armed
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

    /// Whether the node is in a frame of the page, not in its top document.
    pub(super) fn in_child_frame(&self, page: &Page) -> bool {
        self.frame_id
            .as_deref()
            .is_some_and(|frame| frame != page.target_id().as_str())
    }

    /// Whether the node lives in an out-of-process (cross-site) frame of `page`.
    pub(super) fn out_of_process(&self, page: &Page) -> bool {
        self.session.session_id() != page.session().session_id()
    }

    /// The way from the node's frame, which is `frame`, up to the page. It is
    /// looked up once: the frame keeps it for as long as the node lives.
    async fn route(&self, page: &Page, frame: &str) -> Result<Arc<FrameRoute>> {
        let way = std::mem::replace(&mut *self.way.lock_unpoisoned(), Way::Unknown);
        let known = match way {
            Way::Found(route) => {
                *self.way.lock_unpoisoned() = Way::Found(Arc::clone(&route));
                return Ok(route);
            }
            Way::Frames(path) => Some(path),
            Way::Unknown => None,
        };
        let known = known.filter(|path| path.first().is_some_and(|first| first.is(frame)));
        let route = Arc::new(Box::pin(page.frame_route(frame, known)).await?);
        *self.way.lock_unpoisoned() = Way::Found(Arc::clone(&route));
        Ok(route)
    }

    /// Looks up the way to the page ahead of [`Self::on_page`].
    pub(super) async fn find_route(&self, page: &Page) {
        if let Some(frame) = &self.frame_id {
            if let Err(error) = self.route(page, frame).await {
                tracing::debug!("the way from frame {frame} is not known yet: {error}");
            }
        }
    }

    /// Scrolls to the iframe the node is in, if any. Chrome lays nothing out in
    /// one in a part of the page it skips (`content-visibility: auto`).
    pub(super) async fn show_frame(&self, page: &Page) {
        let Some(frame) = &self.frame_id else {
            return;
        };
        let shown = async { self.route(page, frame).await?.show().await };
        if let Err(error) = shown.await {
            tracing::debug!("frame {frame} was not scrolled to: {error}");
        }
    }

    /// `local`, a point of the node's frame, on the page. Fails unless every
    /// document on the way hits its iframe there.
    pub(super) async fn on_page(
        &self,
        page: &Page,
        local: (f64, f64),
    ) -> std::result::Result<(f64, f64), Unmapped> {
        let Some(frame) = &self.frame_id else {
            return Ok(local);
        };
        let known = matches!(*self.way.lock_unpoisoned(), Way::Found(_));
        match self.route(page, frame).await?.map(local, true).await {
            Err(Unmapped::Failed(error)) if known && error.raised_by_chrome() => {
                tracing::debug!("looking the way from frame {frame} up again: {error}");
                *self.way.lock_unpoisoned() = Way::Unknown;
                self.route(page, frame).await?.map(local, true).await
            }
            mapped => mapped,
        }
    }

    /// The known way to the page if [`FrameRoute::is_single`].
    pub(super) fn single_route(&self) -> Option<Arc<FrameRoute>> {
        match &*self.way.lock_unpoisoned() {
            Way::Found(route) if route.is_single() => Some(Arc::clone(route)),
            _ => None,
        }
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

    /// Makes [`Self::pointer_arrived`] wait for input that comes from now on.
    pub(super) async fn forget_pointer(&self) -> Result<()> {
        if let Some(observer) = &self.hover_observer {
            let _: Value = self
                .session
                .send(
                    "Runtime.callFunctionOn",
                    &json!({"objectId":observer,"functionDeclaration":"function(){this.listen()}"}),
                )
                .await?;
        }
        Ok(())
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
            })
            .await;
            drop(frame);
        });
    }
}

pub(crate) async fn is_visible(page: &Page, spec: &LocatorSpec) -> Result<bool> {
    let Some(mut node) = resolve(page, spec, Some(&Look::state())).await? else {
        return Ok(false);
    };
    Ok(node.look().await?["visible"] == true)
}

/// Calls `body` on the element `spec` pins, in the isolated world, and
/// returns its result by value. A node removed from the document can still be
/// read. The node's object group is released on drop.
///
/// `remembered` is the key of the search that found it, for a node of the top
/// document: one call then does, instead of two.
pub(crate) async fn call_on(
    page: &Page,
    spec: &LocatorSpec,
    remembered: Option<&str>,
    body: &'static str,
    args: Vec<Value>,
) -> Result<Value> {
    if let Some(key) = remembered {
        if let Some(value) = call_on_remembered(page.session(), key, body, &args).await? {
            return Ok(value);
        }
    }
    let params = pinned(spec).ok_or_else(|| Error::cdp_msg("element reads need a pinned node"))?;
    let look = Look {
        script: body,
        args,
        press: Press::Target,
    };
    resolve_pinned(page, spec, Some(&look), params, false)
        .await?
        .look()
        .await
}

/// `None` if the world no longer has the node, or is gone itself: the node's
/// backend id then tells what became of it.
async fn call_on_remembered(
    session: &Session,
    key: &str,
    body: &'static str,
    args: &[Value],
) -> Result<Option<Value>> {
    let world = isolated_world(session, session.target_id().as_str()).await?;
    if world.fresh {
        return Ok(None);
    }
    let mut arguments = vec![json!({ "value": world.token }), json!({ "value": key })];
    arguments.extend(args.iter().map(|arg| json!({ "value": arg })));
    let params = json!({
        "functionDeclaration":world.kept.on_remembered(body),
        "arguments":arguments,
        "executionContextId":world.context,
        "returnByValue":true,
    });
    let reply = match session
        .send::<_, Value>("Runtime.callFunctionOn", &params)
        .await
    {
        Err(error) if classify::is_stale_world(&error) => return Ok(None),
        reply => reply?,
    };
    let mut value = call_value(&reply)?;
    let Some(value) = value.get_mut(0).map(Value::take) else {
        return Ok(None);
    };
    world.kept.note(body);
    Ok(Some(value))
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
        match resolve(page, spec, None).await? {
            Some(node) => Ok(Some(element(page, &node, &node.object, document).await?)),
            None => Ok(None),
        }
    })
    .await
}

/// Runs `find` with the page's document count until the count is the same
/// after it, so a handle is never pinned to a count from before a navigation
/// that committed while it was being found, and again if the document went away
/// under it. After three tries the last result stands: its handles fail with
/// `target_stale` rather than guess, and so does a search whose document went.
async fn in_one_document<T, F, Fut>(page: &Page, find: F) -> Result<T>
where
    F: Fn(u64) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut tries = 0;
    loop {
        let document = page.document();
        let found = find(document).await;
        tries += 1;
        let left = match &found {
            Ok(_) => page.document() != document,
            Err(error) => classify::is_navigation_race(error),
        };
        if !left {
            return found;
        }
        if tries == 3 {
            return found.map_err(|_| super::stale());
        }
    }
}

/// Every element `spec` matches, in document (or text-priority) order.
pub(crate) async fn all_elements(page: &Page, spec: &LocatorSpec) -> Result<Vec<Element>> {
    in_one_document(page, |document| all_elements_in(page, spec, document)).await
}

async fn all_elements_in(page: &Page, spec: &LocatorSpec, document: u64) -> Result<Vec<Element>> {
    let Some(node) = sure(page, spec, Pick::All, None).await? else {
        return Ok(Vec::new());
    };
    // Indexed properties of the isolated-world array, in its object group so
    // dropping `node` releases them too. An empty array has none.
    let list = json!({"objectId":node.object,"ownProperties":true});
    let list = node.session.send("Runtime.getProperties", &list);
    // From afar both are asked for at once: few matches need the list.
    let (ids, listed): (_, Option<Result<Value>>) = if node.session.transport().distance().is_some()
    {
        let (ids, listed) = futures_util::future::join(batched_backend_ids(&node), list).await;
        (ids?, Some(listed))
    } else {
        let ids = batched_backend_ids(&node).await?;
        let listed = if ids.is_none() {
            Some(list.await)
        } else {
            None
        };
        (ids, listed)
    };
    if let Some(ids) = ids {
        return Ok(ids
            .into_iter()
            .map(|backend_node_id| Element {
                page: page.clone(),
                backend_node_id,
                frame_id: node.frame_id.clone(),
                document,
                remembered: None,
            })
            .collect());
    }
    let properties = listed.transpose()?.unwrap_or_default();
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
        // Only the search's own result is remembered, not a list's elements.
        remembered: (object == node.object && node.frame_id.is_none()).then(|| node.group.clone()),
    })
}

/// The backend node id of a remote object.
pub(super) async fn describe(session: &Session, object: &str) -> Result<i64> {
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
            let (session, frame, path) = page.frame_session(frame_id.as_str()).await?;
            (node.session, node.frame) = (session, frame);
            node.way = Mutex::new(Way::Frames(path));
            frame_id.as_str().to_owned()
        }
        None => page.target_id().as_str().to_owned(),
    };
    Ok((node, frame_id))
}

/// Runs `read`, which must only read, on a fresh node of `spec`'s frame and
/// that frame's id, with `look` to read as it is found. A session the page already holds on the frame is tried
/// first; when the frame turns out to have left it, the frame is looked up and
/// `read` runs again.
async fn on_frame<T, F, Fut>(
    page: &Page,
    spec: &LocatorSpec,
    look: Option<&Look>,
    read: F,
) -> Result<T>
where
    F: Fn(Node, String) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let id = spec.frame_id.as_ref().map(crate::FrameId::as_str);
    if let Some((id, held)) = id.and_then(|id| Some((id, page.session().held_frame(id)?))) {
        let node = Node::new(held.session, Some(id.to_owned()), None).with_look(look);
        match read(node, id.to_owned()).await {
            Err(error) if classify::frame_left_session(&error) => {
                tracing::debug!("looking frame {id} up again: {error}");
            }
            result => return result,
        }
    }
    let (node, frame_id) = start(page, spec).await?;
    read(node.with_look(look), frame_id).await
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
    Fut: Future<Output = Result<Attempt<T>>>,
{
    let mut last = None;
    loop {
        let world = isolated_world(&node.session, frame_id).await?;
        let fresh = world.fresh;
        let result = attempt(world.clone()).await;
        remember_world(&node.session, frame_id, world);
        match result? {
            Attempt::Done(value) => return Ok(value),
            Attempt::Stale(error) => {
                forget_isolated_world(&node.session, frame_id);
                last = error.or(last);
                if fresh {
                    return Err(last.unwrap_or_else(classify::world_replaced));
                }
            }
        }
    }
}

/// Creates the world [`call_in_top_world`] uses, ahead of the first call.
pub(crate) async fn open_top_world(session: &crate::cdp::Session) -> Result<()> {
    let frame_id = session.target_id().as_str();
    let mut world = isolated_world(session, frame_id).await?;
    if world.fresh {
        claim_world(session, &mut world).await?;
        remember_world(session, frame_id, world);
    }
    Ok(())
}

/// Calls `function` once with JSON `args` in the top frame's isolated world
/// and returns its awaited value. A world that is gone before `function`
/// starts is replaced; once it may have run, nothing is retried, so a
/// request it sends is never sent twice.
pub(crate) async fn call_in_top_world(
    session: &Session,
    function: &'static str,
    args: &[Value],
) -> Result<Value> {
    let node = Node::new(session.clone(), None, None);
    let frame_id = session.target_id().as_str();
    let reply = in_world(&node, frame_id, |world| {
        let mut arguments = vec![json!({ "value": world.token })];
        arguments.extend(args.iter().map(|value| json!({ "value": value })));
        let params = json!({
            "functionDeclaration": world.kept.checked(function),
            "arguments": arguments,
            "executionContextId": world.context,
            "returnByValue": true,
            "awaitPromise": true,
        });
        let session = node.session.clone();
        async move {
            match session
                .send::<_, Value>("Runtime.callFunctionOn", &params)
                .await
            {
                Err(error) if classify::context_not_found(&error) => {
                    Ok(Attempt::Stale(Some(error)))
                }
                Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
                result => {
                    let reply = result?;
                    world.kept.note_claim();
                    world.kept.note(function);
                    Ok(Attempt::Done(reply))
                }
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

/// Whether the top document still has scripts to run before its first input.
/// `false` if it cannot tell: the input then goes out as it would have.
pub(super) async fn scripts_pending(session: &Session) -> bool {
    call_in_top_world(session, SCRIPTS_PENDING, &[])
        .await
        .unwrap_or_else(|error| Value::Bool(classify::document_gone(&error)))
        == true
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

/// The node `spec` names, if there is one. `look` is what the caller asks
/// [`Node::look`] for next.
pub(super) async fn resolve(
    page: &Page,
    spec: &LocatorSpec,
    look: Option<&Look>,
) -> Result<Option<Node>> {
    let unread = Unread::default();
    resolve_as(page, spec, Pick::one(spec), look, &unread).await
}

/// [`resolve`] with the match to `pick`.
async fn resolve_as(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    look: Option<&Look>,
    unread: &Unread,
) -> Result<Option<Node>> {
    if let Some(params) = pinned(spec) {
        let node = resolve_pinned(page, spec, look, params, true).await?;
        return Ok(Some(node));
    }
    Box::pin(query(page, spec, pick, look, unread)).await
}

/// [`resolve_as`] for an answer that a miss gives too: it fails if the match
/// may be in an iframe that hangs.
async fn sure(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    look: Option<&Look>,
) -> Result<Option<Node>> {
    let unread = Unread::default();
    let found = resolve_as(page, spec, pick, look, &unread).await?;
    match unread.frame().filter(|_| found.is_none()) {
        Some(frame) => Err(Error::coded(
            ErrorCode::Unresponsive,
            format!("{spec} was not found, but {frame}"),
        )),
        None => Ok(found),
    }
}

/// How long several matches may animate before they count as ambiguous.
const ANIMATING_GRACE: Duration = Duration::from_secs(2);
/// Looks that may find several matches just before the animation starts, or
/// just after it ended.
const LOOKS_AROUND_ANIMATION: u32 = 3;
/// How long several matches may stay after an animation was seen running:
/// frameworks remove the item in a later task, which a busy machine delays.
const REMOVAL_GRACE: Duration = Duration::from_millis(500);

/// [`resolve`] for actions and expectations. A list item that animates out
/// matches beside its replacement for a moment, so while one of several
/// matches animates this looks again, calling `on_wait` before each pause,
/// instead of failing with `ambiguous_target`.
pub(super) async fn resolve_settled(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    look: &Look,
    unread: &Unread,
    on_wait: impl Fn(),
) -> Result<Option<Node>> {
    let started = Instant::now();
    let mut looks_left = None;
    let mut last_running: Option<Instant> = None;
    loop {
        let error = match resolve_as(page, spec, pick, Some(look), unread).await {
            Err(error) if error.code() == ErrorCode::AmbiguousTarget => error,
            result => return result,
        };
        let looks = match error.motion() {
            Motion::Running => {
                last_running = Some(Instant::now());
                LOOKS_AROUND_ANIMATION
            }
            Motion::Possible => looks_left.unwrap_or(LOOKS_AROUND_ANIMATION),
            Motion::None => looks_left.unwrap_or(0),
        };
        let removing = last_running.is_some_and(|at| at.elapsed() < REMOVAL_GRACE);
        if (looks == 0 && !removing) || started.elapsed() >= ANIMATING_GRACE {
            return Err(error);
        }
        looks_left = Some(looks.saturating_sub(1));
        on_wait();
        super::perform::pause().await;
    }
}

/// The frame whose owner element (`iframe` or `frame`) `spec` matches.
pub(crate) async fn owned_frame_id(page: &Page, spec: &LocatorSpec) -> Result<String> {
    let node = resolve(page, spec, None)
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
    look: Option<&Look>,
    params: Value,
    connected: bool,
) -> Result<Node> {
    let top = spec.frame_id.is_none();
    on_frame(page, spec, look, |node, frame_id| {
        pinned_node(node, frame_id, top, &params, connected)
    })
    .await
}

/// [`resolve_pinned`] from one frame, whose node and id these are; `top` when
/// the page's other frames are searched too.
async fn pinned_node(
    mut node: Node,
    frame_id: String,
    top: bool,
    params: &Value,
    connected: bool,
) -> Result<Node> {
    let found = match pinned_object(&node, &frame_id, params, connected).await? {
        Pinned::Here(found) => Some((found, None)),
        Pinned::Frame(frame) => match pinned_object(&node, &frame, params, connected).await? {
            Pinned::Here(found) => Some((found, Some(frame))),
            Pinned::Frame(_) | Pinned::Elsewhere => None,
        },
        Pinned::Elsewhere if top => child_frame_object(&node, params, connected).await?,
        Pinned::Elsewhere => None,
    };
    let (found, frame) = found.ok_or_else(stale)?;
    node.object = found.object;
    node.kept = found.kept;
    node.looked = found.looked;
    if frame.is_some() {
        node.frame_id = frame;
    }
    Ok(node)
}

/// A node as one frame's isolated world has it.
struct Found {
    object: String,
    /// What the world keeps.
    kept: Kept,
    /// What the node's [`Look`] read.
    looked: Option<Value>,
}

/// Where a pinned node resolved from one frame's isolated world.
enum Pinned {
    /// In this frame.
    Here(Found),
    /// In a child frame's document, reached through this one (same origin).
    Frame(String),
    /// Not reachable from this frame: another frame's or a replaced document.
    Elsewhere,
}

/// Searches the session's child frames, in tree order, for the one whose
/// isolated world resolves the pinned node; returns it and the frame.
async fn child_frame_object(
    node: &Node,
    params: &Value,
    connected: bool,
) -> Result<Option<(Found, Option<String>)>> {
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
            Ok(Pinned::Here(found)) => return Ok(Some((found, Some(frame)))),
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
        let look = node.look.clone();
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
                    if world.fresh {
                        drop(claim_world(&session, &mut world.clone()).await);
                        return Ok(Attempt::Done(Pinned::Elsewhere));
                    }
                    return if world_answers(&session, &world).await {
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
            let script = look.as_ref().map(|look| look.script);
            let mut arguments = vec![json!({ "value": world.token })];
            let args = look.iter().flat_map(|look| &look.args);
            arguments.extend(args.map(|arg| json!({ "value": arg })));
            let checked = session
                .send::<_, Value>(
                    "Runtime.callFunctionOn",
                    &json!({
                        "objectId":object,"returnByValue":true,
                        "functionDeclaration":check_world(&world.kept, script, connected),
                        "arguments":arguments,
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
            world.kept.note_claim();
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
            let looked = state["looked"].get_mut(0).map(Value::take);
            if let (Some(script), Some(_)) = (script, &looked) {
                world.kept.note(script);
            }
            Ok(Attempt::Done(Pinned::Here(Found {
                object,
                kept: world.kept,
                looked,
            })))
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
    /// The only match, or the one at an index, to look at or search in: the box
    /// around a drawing for a text on its labels, on however many it is.
    Whole(Option<usize>),
    /// The only match, or the one at an index, to upload files to: also a file
    /// input that is hidden behind its label.
    File(Option<usize>),
}

impl Pick {
    /// The match that `spec` names, to act on.
    pub(super) fn one(spec: &LocatorSpec) -> Self {
        spec.index.map_or(Self::Strict, Self::Index)
    }

    /// The match that `spec` names, to look at or search in.
    pub(super) fn whole(spec: &LocatorSpec) -> Self {
        Self::Whole(spec.index)
    }
}

/// How far a text or role query goes. For text, controls and the usual text
/// elements come first, in every frame and shadow root. Any other element
/// (`<pre>`, `<section>`, a custom element, `<body>`) answers only when those
/// hold the text nowhere, so it never takes the place of a match among them.
/// For a role, a name in the control's own text or label comes first, then one
/// that takes the full computation (`exposed_names.js`), such as an icon's,
/// and last a control that is inert.
struct Reach<'a> {
    wider: bool,
    /// Set by a search that is not `wider` when a wider one finds something. A
    /// miss thus costs no second search.
    more: AtomicBool,
    unread: &'a Unread,
}

impl<'a> Reach<'a> {
    fn new(wider: bool, unread: &'a Unread) -> Self {
        Self {
            wider,
            more: AtomicBool::new(false),
            unread,
        }
    }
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
/// within that frame. A text or role query that found nothing then looks
/// further; see [`Reach`].
///
/// `look` is asked for along with the query, but not in the page's other
/// frames: a node found there has yet to be looked at.
async fn query(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    look: Option<&Look>,
    unread: &Unread,
) -> Result<Option<Node>> {
    super::types::validate_query(&spec.query)?;
    let reach = Reach::new(false, unread);
    let found = query_reach(page, spec, pick, look, &reach).await?;
    if found.is_some() || !reach.more.load(Ordering::Relaxed) {
        return Ok(found);
    }
    let reach = Reach::new(true, unread);
    query_reach(page, spec, pick, look, &reach).await
}

/// [`query`] among the elements `reach` allows.
async fn query_reach(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    look: Option<&Look>,
    reach: &Reach<'_>,
) -> Result<Option<Node>> {
    if let Some(scope) = &spec.within {
        return query_within(page, scope, spec, pick, look, reach).await;
    }
    let found = on_frame(page, spec, look, |node, frame_id| {
        query_frame(node, frame_id, spec, pick, reach, None)
    });
    match found.await {
        Ok(None) if spec.frame_id.is_none() => {
            let found = query_child_frames(page, spec, pick, reach).await?;
            Ok(found.map(|node| node.with_look(look)))
        }
        result => result,
    }
}

/// Runs `spec` inside the one element `scope` matches, in that element's
/// frame and isolated world. The scope's node carries the query, so its
/// object, frame session and attachment live as long as the result.
async fn query_within(
    page: &Page,
    scope: &LocatorSpec,
    spec: &LocatorSpec,
    pick: Pick,
    look: Option<&Look>,
    reach: &Reach<'_>,
) -> Result<Option<Node>> {
    if spec.frame_id.is_some() || is_pinned(spec) {
        return Err(Error::invalid_argument(format!(
            "{spec}: a scoped locator takes its scope's frame and cannot pin a node"
        )));
    }
    let Some(node) = Box::pin(resolve_as(
        page,
        scope,
        Pick::whole(scope),
        None,
        reach.unread,
    ))
    .await?
    else {
        return Ok(None);
    };
    // An iframe's descendants are its document's, which lives in its own
    // frame (and maybe its own process).
    match shown_frame(&node).await? {
        ShownFrame::None => {}
        ShownFrame::Loading => return Ok(None),
        ShownFrame::Id(id) => {
            let mut inner = spec.clone();
            inner.within = None;
            inner.frame_id = Some(id.as_str().into());
            let result = on_frame(page, &inner, look, |node, frame_id| {
                query_frame(node, frame_id, spec, pick, reach, None)
            })
            .await;
            return match result {
                // A cross-site frame moves to its own process while it
                // loads; until then Chrome knows no frame by that id, or
                // lists it nowhere (`PreconditionFailed`). The element just
                // showed it, so this is a miss, not a wrong id.
                Err(error)
                    if error.raised_by_chrome()
                        || error.code() == ErrorCode::PreconditionFailed =>
                {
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
    let node = node.with_look(look);
    query_frame(node, frame_id, spec, pick, reach, Some(&scope_object)).await
}

/// Child frames a search looks at together: at first in a distant browser, and
/// at most.
const FIRST_FRAMES: usize = 8;
const MOST_FRAMES: usize = 32;
/// A browser that takes longer to list the page's frames is distant.
const NEAR: Duration = Duration::from_millis(5);
/// A frame that takes longer counts as slow.
const FRAME_ANSWERS_SOON: Duration = Duration::from_secs(2);

/// The first of the page's child frames, in tree order, where `spec` matches.
///
/// Several frames are searched together, because in a distant browser each
/// takes a few round trips. They are read in tree order, so the result is that
/// of searching them in turn. What is searched past the match is wasted, so a
/// near browser starts with one frame. Same-process frames share one thread,
/// and large ones a slow link: when they answer slowly, fewer are searched
/// together, or the last would wait long enough to look hung.
async fn query_child_frames(
    page: &Page,
    spec: &LocatorSpec,
    pick: Pick,
    reach: &Reach<'_>,
) -> Result<Option<Node>> {
    let started = Instant::now();
    let mut frames = page.frames().await?;
    let near = started.elapsed() < NEAR;
    let outline = Outline::of(&frames);
    // What a frame that hangs shows cannot be read; it is searched again once
    // it answers.
    frames.retain(|frame| {
        let silent = frame.session().is_silent();
        if silent {
            reach.unread.passed_over(page, frame);
        }
        !silent
    });
    let mut frames = frames.into_iter().skip(1);
    let mut together = if near { 1 } else { FIRST_FRAMES };
    let mut searches = FuturesOrdered::new();
    loop {
        let free = together.saturating_sub(searches.len());
        searches.extend(
            frames
                .by_ref()
                .take(free)
                .map(|frame| query_child_frame(frame, spec, pick, reach).boxed()),
        );
        let Some((frame_id, took, found)) = searches.next().await else {
            return Ok(None);
        };
        match found {
            Ok(None) => {}
            // A frame that went away or navigated while it was searched, or
            // that crashed: it shows nothing to find.
            Err(error) if error.raised_by_chrome() || error.code() == ErrorCode::TargetCrashed => {
                tracing::debug!("locator search skipped frame {frame_id}: {error}");
            }
            Ok(found) => {
                if found.is_some() {
                    outline.found_in(page, &frame_id);
                }
                return Ok(found);
            }
            Err(error) => return Err(error),
        }
        together = frames_together(together, took);
    }
}

/// How many frames to search together after one that `took` this long.
fn frames_together(now: usize, took: Duration) -> usize {
    if took < FRAME_ANSWERS_SOON {
        (now + 1).min(MOST_FRAMES)
    } else {
        (now / 2).max(1)
    }
}

/// Searches one child frame; also returns its id and how long that took.
async fn query_child_frame(
    frame: FrameSession,
    spec: &LocatorSpec,
    pick: Pick,
    reach: &Reach<'_>,
) -> (String, Duration, Result<Option<Node>>) {
    let started = Instant::now();
    let frame_id = frame.info.id.as_str().to_owned();
    let node = Node::new(
        frame.session().clone(),
        Some(frame_id.clone()),
        frame.into_attachment(),
    );
    let found = query_frame(node, frame_id.clone(), spec, pick, reach, None).await;
    (frame_id, started.elapsed(), found)
}

/// Runs the query in one frame: its open DOM, then with its closed shadow
/// roots when the open DOM has no match. With `scope` (an object in the
/// frame's isolated world), only that element's descendants match.
async fn query_frame(
    mut node: Node,
    frame_id: String,
    spec: &LocatorSpec,
    pick: Pick,
    reach: &Reach<'_>,
    scope: Option<&str>,
) -> Result<Option<Node>> {
    let mut query = serde_json::to_value(&spec.query)?;
    query["wider"] = json!(reach.wider);
    let pick = match pick {
        Pick::All => Value::Null,
        Pick::Strict => json!({ "index": null }),
        Pick::Index(index) => json!({ "index": index }),
        Pick::Whole(index) => json!({ "index": index, "whole": true }),
        Pick::File(index) => json!({ "index": index, "file": true }),
    };
    for closed in [false, true] {
        let Some(Reply {
            result,
            kept,
            looked,
        }) = in_world(&node, &frame_id, |world| {
            run_query(&node, world, &query, &pick, scope, closed, false)
        })
        .await?
        else {
            // No closed shadow roots: the open search was the whole search.
            return Ok(None);
        };
        if let Some(exception) = result.get("exceptionDetails") {
            let description = exception["exception"]["description"].as_str().unwrap_or("");
            if description.contains(AMBIGUOUS) {
                let matches = description
                    .split_once(" (")
                    .and_then(|(_, rest)| rest.split_once(' '))
                    .map_or("several", |(count, _)| count);
                let motion = if description.contains("motion running)") {
                    Motion::Running
                } else if description.contains("motion possible)") {
                    Motion::Possible
                } else {
                    Motion::None
                };
                return Err(Error::ambiguous_target(
                    format!("{spec} matched {matches} elements; pick one with .first() or .nth(i)"),
                    motion,
                ));
            }
            // Any other exception means the query itself is invalid, such
            // as a CSS selector that does not parse.
            return Err(Error::invalid_argument(invalid_query(spec)));
        }
        // A miss is `null`, or `true` when a wider search finds something;
        // neither has an object id.
        if result["result"]["value"] == true {
            reach.more.store(true, Ordering::Relaxed);
        }
        if let Some(object) = result["result"]["objectId"].as_str() {
            node.object = object.into();
            node.kept = kept;
            node.looked = looked;
            node.unusual = reach.wider;
            return Ok(Some(node));
        }
    }
    Ok(None)
}

/// What one query in one world gave.
struct Reply {
    result: Value,
    kept: Kept,
    looked: Option<Value>,
}

/// One `Runtime.callFunctionOn` of `resolve.js` in `world`. With `closed`,
/// the document's closed shadow roots are resolved into the world first and
/// passed in; `None` when it has none, so the query need not run again.
/// The node's [`Look`] goes out right behind it, for the same round trip, and
/// reads the element that the query found.
async fn run_query(
    node: &Node,
    world: World,
    query: &Value,
    pick: &Value,
    scope: Option<&str>,
    closed: bool,
    by_value: bool,
) -> Result<Attempt<Option<Reply>>> {
    // Only the part that this kind of query runs: with all of them one source is
    // larger than the 32 KB that compression looks back, so every frame and every
    // page of a distant Chrome would get it whole.
    static FUNCTIONS: [OnceLock<String>; 3] = [const { OnceLock::new() }; 3];
    let (function, text, names, roles) = match query["kind"].as_str() {
        Some("text") => (
            &FUNCTIONS[1],
            include_str!("../page/text_candidates.js"),
            "null",
            "",
        ),
        Some("role") => (
            &FUNCTIONS[2],
            "null",
            include_str!("exposed_names.js"),
            include_str!("role_names.js"),
        ),
        _ => (&FUNCTIONS[0], "null", "null", ""),
    };
    let function = function.get_or_init(|| {
        include_str!("resolve.js")
            .replace("TEXT_CANDIDATES", text)
            .replace("EXPOSED_NAMES", names)
            .replace("ROLE_NAMES;", roles)
            .replace("DRAWN_BY;", include_str!("drawn_by.js"))
            .replace("UNSEEN_TEXT;", include_str!("unseen.js"))
            .replace("SPELLED_IN;", include_str!("spelled_in.js"))
            .replace("ARIA_ROLES", &json!(super::types::ARIA_ROLES).to_string())
            .replace("AMBIGUOUS", &format!("'{AMBIGUOUS}'"))
    });
    let roots = if closed {
        match closed_shadow_roots(node, &world).await {
            Ok(None) => return Ok(Attempt::Done(None)),
            Ok(Some(roots)) => roots,
            Err(error) if classify::is_stale_world(&error) => {
                return Ok(Attempt::Stale(Some(error)))
            }
            Err(error) => return Err(error),
        }
    } else {
        Vec::new()
    };
    let scope = scope.map_or_else(
        || json!({ "value": null }),
        |object| json!({ "objectId": object }),
    );
    let mut arguments = vec![json!({ "value": world.token })];
    if !by_value {
        // What the declarations below keep the node under.
        arguments.push(json!({ "value": node.group }));
    }
    let mut query = query.clone();
    query["closed"] = json!(closed);
    arguments.extend([json!({ "value": query }), json!({ "value": pick }), scope]);
    arguments.extend(roots.iter().map(|(_, root)| json!({"objectId":root})));
    let look = node.look.as_ref().filter(|_| !by_value);
    let declaration = if look.is_some() {
        world.kept.checked_and_held(function)
    } else if by_value {
        world.kept.checked(function)
    } else {
        world.kept.checked_and_remembered(function)
    };
    let params = json!({
        "functionDeclaration":declaration,
        "arguments":arguments,
        "executionContextId":world.context,
        "objectGroup":node.group,
        "returnByValue":by_value,
    });
    let found = node
        .session
        .send::<_, Value>("Runtime.callFunctionOn", &params);
    let looked = async {
        match look {
            Some(look) => look_at_held(node, &world, look).await,
            None => None,
        }
    };
    let (found, looked) = futures_util::future::join(found, looked).await;
    match found {
        Err(error) if classify::is_stale_world(&error) => Ok(Attempt::Stale(Some(error))),
        Ok(reply) if world_mismatch(&reply) => Ok(Attempt::Stale(None)),
        result => {
            let reply = result?;
            world.kept.note_claim();
            world.kept.note(function);
            note_handed(&world, &roots);
            Ok(Attempt::Done(Some(Reply {
                result: reply,
                kept: world.kept,
                looked,
            })))
        }
    }
}

/// What `look` reads of the element that the query sent just before found.
/// `None` if there is none, or if the look failed: [`Node::look`] then asks
/// again, and reports why.
async fn look_at_held(node: &Node, world: &World, look: &Look) -> Option<Value> {
    let mut arguments = vec![
        json!({ "value": world.token }),
        json!({ "value": node.group }),
    ];
    arguments.extend(look.args.iter().map(|arg| json!({ "value": arg })));
    let params = json!({
        "functionDeclaration":world.kept.on_held(look.script),
        "arguments":arguments,
        "executionContextId":world.context,
        "returnByValue":true,
    });
    let reply = node
        .session
        .send::<_, Value>("Runtime.callFunctionOn", &params)
        .await
        .ok()?;
    let looked = call_value(&reply).ok()?.get_mut(0)?.take();
    world.kept.note(look.script);
    Some(looked)
}

/// What the page holds when a locator matches nothing.
pub(super) struct Miss {
    /// Whether the document has finished loading (`readyState` complete).
    pub(super) loaded: bool,
    /// Up to three one-line locators of the same kind whose text resembles
    /// the query's, best first.
    pub(super) similar: Vec<String>,
    /// Whether the text looked for is a choice of a drop-down, which draws
    /// only the chosen one.
    pub(super) choice: bool,
}

/// Inspects the page after `spec` matched nothing: whether its document has
/// loaded, and which elements of the same kind look like what was meant.
pub(super) async fn miss(page: &Page, spec: &LocatorSpec) -> Result<Miss> {
    let query = &serde_json::to_value(&spec.query)?;
    let pick = &json!({ "similar": true });
    let reply = on_frame(page, spec, None, |node, frame_id| async move {
        in_world(&node, &frame_id, |world| {
            run_query(&node, world, query, pick, None, false, true)
        })
        .await
    })
    .await?
    .map(|reply| reply.result)
    .unwrap_or_default();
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
        choice: value["choice"] == true && spec.within.is_none(),
        similar,
    })
}

/// Whether `shown`, with a NUL line for each run of lines not drawn, can be
/// `text`.
fn agrees(shown: &str, text: &str) -> bool {
    let Some((first, rest)) = shown.split_once('\0') else {
        return shown == text;
    };
    let (middle, last) = rest.rsplit_once('\0').unwrap_or(("", rest));
    let Some(mut left) = text
        .strip_prefix(first)
        .and_then(|text| text.strip_suffix(last))
    else {
        return false;
    };
    middle.split('\0').all(|part| {
        let found = left.split_once(part);
        left = found.map_or("", |(_, after)| after);
        found.is_some()
    })
}
