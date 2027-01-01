use super::{
    code_boxes::{self, Boxes},
    dispatch::Dispatch,
    locator::{
        is_pinned, resolve, resolve_settled, scripts_pending, Look, Miss, Node, Pick, Press,
        Unread, PROPERTIES,
    },
    popup::{is_open, Route, Way},
    Action, ClickCount, DispatchState, Evidence, LocatorQuery, LocatorSpec, OptionMatch, Pace,
};
use crate::{
    cdp::WindowTurn,
    error::classify::{between_documents, document_gone, target_left},
    page::{
        classify_navigation, once_resized, ActionInput, Area, HeldMoves, NavigationStart, PathEnd,
        Tab, Unmapped, MOUSE_DRAG,
    },
    Error, ErrorCode, Page, Result,
};
use futures_util::{
    future::{select, try_join, Either},
    FutureExt,
};
use serde_json::{json, Value};
use std::{future::Future, path::Path, sync::LazyLock, time::Duration};
use tokio::time::Instant;

/// Focuses the target; see `take_focus.js`. `focus()` is synchronous, so false
/// means that the element did not take the focus.
const TAKE_FOCUS: &str = concat!(
    "function(select){",
    include_str!("focus.js"),
    "return (",
    include_str!("take_focus.js"),
    ").call(this,select)}"
);
/// [`TAKE_FOCUS`] with the content selected. If the page set a timer or asked for
/// a frame meanwhile (Chrome numbers either in one sequence across all worlds),
/// it answers once the page has had [`REDRAWS_SOON`](crate::page::REDRAWS_SOON)
/// to draw. A timer of ours waits for that, as it goes off after the page's
/// earlier ones however busy the page is; in a hidden tab, or without the focus,
/// it answers `scheduled` at once instead.
const WATCH_FOCUS: &str = concat!(
    "function(){const next=()=>{const timer=setTimeout(()=>{});clearTimeout(timer);\
     globalThis.__eoka_timers=(globalThis.__eoka_timers||0)+1;\
     const frame=requestAnimationFrame(()=>{});cancelAnimationFrame(frame);return timer+frame};",
    include_str!("focus.js"),
    "const before=next();const took=(",
    include_str!("take_focus.js"),
    ").call(this,true);if(next()-before<=2)return {took};\
     if(took!==true||this.ownerDocument.hidden)return {took,scheduled:true};\
     return new Promise(done=>setTimeout(done,30,{took}))}"
);
/// Puts the caret behind the text of the field that `type_text` appends to.
const APPEND: &str = concat!(
    "function(step){",
    include_str!("focus.js"),
    "return ",
    include_str!("append.js"),
    "(this,step)}"
);
/// How often a drop-down scrolled into view is looked at before it counts as
/// moving for good.
const SETTLE_CHECKS: u8 = 20;
/// A script that scrolls its target to the middle of the view, then goes on
/// with `$then`.
macro_rules! scroll_to_middle {
    ($then:literal) => {
        concat!(
            "function(){",
            include_str!("drawn_by.js"),
            include_str!("area.js"),
            include_str!("scroll_to_middle.js"),
            "scrollToMiddle(this);",
            $then,
            "}"
        )
    };
}
const SCROLL_CENTER: &str = scroll_to_middle!("");
/// [`SCROLL_CENTER`], and whether that brought the target into view: a list that
/// loads more once its end shows may move it away before another look.
const SCROLL_AND_LOOK: &str = scroll_to_middle!(
    "const rect=boxOf(this);return rect.bottom>0&&rect.right>0&&rect.top<innerHeight&&rect.left<innerWidth"
);
/// [`SCROLL_CENTER`] for a target in a frame. Chrome does not scroll the outer
/// documents for an element that is, or is inside, a fixed one (a modal, a
/// sticky pay button), so for those the frame's root is brought into view too.
const SCROLL_FRAME: &str = scroll_to_middle!("for(let e=drawnBy(this);e;e=e.assignedSlot||e.parentElement||e.getRootNode().host){if(getComputedStyle(e).position==='fixed'){this.ownerDocument.documentElement.scrollIntoView({block:'nearest',inline:'nearest',behavior:'instant'});break}}");
/// Assign `value` and dispatch bubbling `input` and `change` events.
const SET_VALUE: &str = "function(v){this.value=v;this.dispatchEvent(new Event('input',{bubbles:true}));this.dispatchEvent(new Event('change',{bubbles:true}))}";
/// Whether the target's box, or that of the image an `<area>` is drawn on, is
/// unchanged one animation frame later (or a
/// second later when no frame comes: real sites sometimes drew none for a
/// whole action deadline on a visible tab), or `"hidden"` at once in a tab
/// that is hidden or becomes so, which renders no frames.
const STABLE_BOX: &str = concat!("function(){", include_str!("drawn_by.js"), "const shown=drawnBy(this);if(document.visibilityState==='hidden')return 'hidden';const a=shown.getBoundingClientRect();return new Promise(resolve=>{let done=false;const check=()=>{if(done)return;done=true;document.removeEventListener('visibilitychange',check);if(document.visibilityState==='hidden')return resolve('hidden');const b=shown.getBoundingClientRect();resolve(this.isConnected && ['x','y','width','height'].every(k=>Math.abs(a[k]-b[k])<0.5))};requestAnimationFrame(check);document.addEventListener('visibilitychange',check);globalThis.__eoka_timers=(globalThis.__eoka_timers||0)+1;setTimeout(check,1000)})}");
/// What [`STABLE_BOX`] finds, and the target's properties right after it.
static SETTLED: LazyLock<String> = LazyLock::new(|| {
    format!(
        "async function(by){{const stable=await ({STABLE_BOX}).call(this);\
         return [stable,stable==='hidden'?null:({PROPERTIES}).call(this,by)]}}"
    )
});
/// For each entry of `v`, the enabled options matching it by value (with
/// `byValue`), else by exact trimmed label, else by a label that looks the same
/// (as text locators compare: composed accents, any white space as one space, no
/// invisible characters), else by the text that a `label` attribute hides: how
/// many, and the key of the first (see `option_key.js`). Null when there is none.
const SELECT_LOOKUP: &str = concat!("function(v,byValue){", include_str!("option_key.js"), "const values=new Map(),labels=new Map(),texts=new Map();const add=(map,key,option)=>{const found=map.get(key);if(found)found[0]++;else map.set(key,[1,option])};for(const [o,key] of optionKeys(this)){if(o.disabled||o.closest('optgroup[disabled]'))continue;if(byValue)add(values,o.value,key);add(labels,o.label.trim(),key);if(o.text!==o.label)add(texts,o.text.trim(),key)}let like;const squash=s=>s.normalize('NFC').replace(/[\\u00AD\\u061C\\u200B\\u200E\\u200F\\u202A-\\u202E\\u2060\\u2066-\\u2069\\uFEFF]/g,'').replace(/\\s+/g,' ').trim();const alike=t=>{if(!like){like=new Map();for(const [label,[count,option]] of labels){const key=squash(label),found=like.get(key);if(found)found[0]+=count;else like.set(key,[count,option])}}return like.get(squash(t))};return v.map(t=>values.get(t)||labels.get(t)||alike(t)||texts.get(t)||null)}");
/// The labels of a select's enabled options (at most 20), or null for an
/// element that is not a select.
const SELECT_LABELS: &str = "function(){if(!(this instanceof HTMLSelectElement))return null;return Array.from(this.options).filter(o=>!o.disabled&&!o.closest('optgroup[disabled]')).slice(0,20).map(o=>o.label.trim())}";
/// Whether the document has loaded, for a select that lacks some entry of `v`
/// (values with `byValue`, labels with `byLabel`). Null if more options would
/// not help: the element is not a select, takes one option only, or has two
/// with the label.
const OPTIONS_LOADED: &str = "function(v,byValue,byLabel){if(!(this instanceof HTMLSelectElement)||(v.length>1&&!this.multiple))return null;const values=new Set(),labels=new Map();for(const o of Array.from(this.options)){if(o.disabled||o.closest('optgroup[disabled]'))continue;values.add(o.value);const label=o.label.trim();labels.set(label,(labels.get(label)||0)+1)}if(byLabel&&v.some(t=>!(byValue&&values.has(t))&&labels.get(t)>1))return null;return this.ownerDocument.readyState==='complete'}";
/// The keys of the options a select holds (see `option_key.js`), if it can take
/// every one in `v`, each an enabled option. Else null.
const SELECT_HELD: &str = concat!(
    "function(v){",
    include_str!("option_key.js"),
    "if(!(this instanceof HTMLSelectElement)||(!this.multiple&&v.length>1))return null;const keys=optionKeys(this);const enabled=new Set();for(const [o,key] of keys)if(!o.disabled&&!o.closest('optgroup[disabled]'))enabled.add(key);return v.every(x=>enabled.has(x))?chosenKeys(this,keys):null}"
);
/// Select exactly the options in `v` and dispatch bubbling `input` and `change`
/// events. Changes nothing if the page has replaced the select (null) or taken
/// one of the options out of it (false). Else the [`Choice`] once the page has
/// handled the events.
const SELECT_VALUES: &str = concat!(
    "function(v){",
    include_str!("option_key.js"),
    include_str!("choice.js"),
    "if(!this.isConnected)return null;const keys=optionKeys(this);const present=new Set(keys.values());if(!v.every(x=>present.has(x)))return false;globalThis.__eoka_choice?.stop(null);const wanted=new Set(v);for(const o of this.options)o.selected=wanted.has(keys.get(o));this.dispatchEvent(new Event('input',{bubbles:true}));this.dispatchEvent(new Event('change',{bubbles:true}));return choice(this,true)}"
);
/// The [`Choice`] once the page has handled the next `change` that picks the
/// option with the given key; see `next_choice.js`.
const NEXT_CHOICE: &str = concat!(
    "function(wanted,patience){",
    include_str!("option_key.js"),
    include_str!("choice.js"),
    "return (",
    include_str!("next_choice.js"),
    ").call(this,wanted,patience)}"
);
/// The [`Choice`] now. Ends [`NEXT_CHOICE`].
const CHOICE: &str = concat!(
    "function(){",
    include_str!("option_key.js"),
    include_str!("choice.js"),
    "const watch=globalThis.__eoka_choice;delete globalThis.__eoka_choice;watch?.stop(null);return choice(this,!!watch?.picked)}"
);
/// Whether the page still has the target.
const CONNECTED: &str = "function(){return this.isConnected}";
/// Insert the next bulk text as one edit (`true`), or no longer (`false`).
const INSERT_LINES: &str = include_str!("insert_lines.js");
/// Whether the target is a file input that accepts `n` files. If so, notes
/// the files its next `input` event brings; see [`RECEIVED_FILES`].
const ARM_UPLOAD: &str = include_str!("arm_upload.js");
/// The files [`ARM_UPLOAD`] notes for the target, as soon as they arrive.
const ARRIVING_FILES: &str = "function(){return globalThis.eokaUpload?.arrived}";
/// The files [`ARM_UPLOAD`] noted for the target, once; null without any. Ends
/// [`ARRIVING_FILES`].
const RECEIVED_FILES: &str =
    "function(){const noted=globalThis.eokaUpload;delete globalThis.eokaUpload;noted?.stop();return noted?.files??null}";
/// Whether pressing the target can start an HTML drag because it or an
/// ancestor is marked draggable (links and images, draggable by default, do
/// not count). If so, notes in eoka's own world how that drag ends.
const ARM_DRAG: &str = "function(){for(let e=this;e;e=e.assignedSlot||e.parentElement||e.getRootNode().host){if(getComputedStyle(e).webkitUserDrag==='element'){globalThis.__eoka_drop=null;e.addEventListener('dragend',e=>{globalThis.__eoka_drop=e.dataTransfer.dropEffect},{capture:true,once:true});return true}}return false}";
/// [`ARM_DRAG`], else [`MOUSE_DRAG`] from the middle of the target.
static ARM_MOVES: LazyLock<String> = LazyLock::new(|| {
    format!(
        "function(){{if(({ARM_DRAG}).call(this))return 'html';\
         const r=this.getBoundingClientRect();\
         return ({MOUSE_DRAG})(this.ownerDocument,r.x+r.width/2,r.y+r.height/2)}}"
    )
});
/// Resolves once the document has drawn a frame.
const DRAWN: &str = "function(){return new Promise(drawn=>requestAnimationFrame(()=>drawn(true)))}";
/// Whether the straight way from a point crosses an iframe that is, or may
/// hold, one of another site.
const CROSSES_IFRAME: &str = "(x,y,dx,dy)=>{for(let i=0;i<=48;i++){const at=[x+dx*i/48,y+dy*i/48];let e=document.elementFromPoint(...at);while(e?.shadowRoot){const inner=e.shadowRoot.elementFromPoint(...at);if(!inner||inner===e)break;e=inner}if(e?.matches('iframe,frame,object,embed,fencedframe')&&!(e.contentDocument&&!e.contentDocument.querySelector('iframe,frame,object,embed,fencedframe')))return true}return false}";

/// The iframes that hang, if the way of a drag crosses one.
async fn hanging_on_way(page: &Page, (x, y): (f64, f64), (dx, dy): (f64, f64)) -> Vec<Area> {
    let way = [json!(x), json!(y), json!(dx), json!(dy)];
    match super::locator::call_in_top_world(page.session(), CROSSES_IFRAME, &way).await {
        Ok(crosses) if crosses == true => page.hanging_iframes().await.unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// How the drag [`ARM_DRAG`] watched ended: `"none"` when nothing took the
/// drop, null when it has not ended for the source's page.
const DROP_EFFECT: &str = "function(){return globalThis.__eoka_drop}";

/// What `choice.js` tells of a drop-down.
#[derive(serde::Deserialize)]
pub(super) struct Choice {
    /// The page got the event for the wanted option.
    picked: bool,
    /// The keys of the options it holds; see `option_key.js`.
    pub(super) selected: Vec<String>,
    /// It holds none, or an option that is none, such as "Actions...".
    prompt: bool,
    /// It holds its first option, which may be the title of a menu.
    first: bool,
}

/// What a drop-down that no longer holds the choice went back to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Back {
    /// No choice at all.
    Prompt,
    /// The first option, which it had before too: the title of a menu, or a
    /// choice that the page would not give up.
    Start,
    /// An option that is a choice of its own.
    Other,
}

impl Choice {
    /// What the drop-down went back to, if it held `before` at first.
    pub(super) fn back(&self, before: &[String]) -> Back {
        if self.prompt {
            Back::Prompt
        } else if self.first && self.selected == before {
            Back::Start
        } else {
            Back::Other
        }
    }

    pub(super) fn is(&self, expected: &Value) -> bool {
        json!(normalized_values(&self.selected)) == *expected
    }
}

/// Reads the [`Choice`] of a drop-down that holds another option than the page
/// was given.
pub(super) async fn choice_now(node: &Node) -> Result<Choice> {
    Ok(serde_json::from_value(node.call(CHOICE, vec![]).await?)?)
}

pub(super) enum Verification {
    Properties {
        field: Evidence,
        expected: Value,
    },
    /// A field that held text is to hold `expected` instead. It holds `behind`,
    /// both texts, if the page moved the caret behind the old one just after
    /// the field got the focus; then `mode` is how to [`retype`].
    Refilled {
        expected: String,
        behind: String,
        mode: crate::InputMode,
    },
    Navigation {
        loader: Option<String>,
        /// Where in the tab's history it goes, for back and forward.
        step: Option<HistoryStep>,
    },
    /// Chrome answered `net::ERR_ABORTED`: the navigation became a download
    /// or another navigation replaced it, so no commit will follow.
    NavigationAborted {
        download: bool,
    },
    Explicit,
    /// The action itself saw the result.
    Seen(Evidence),
    /// The drop-down held these values after the page had handled the choice,
    /// and `before` until then. A drop-down that is drawn anew has `until` to
    /// show the choice.
    Chosen {
        expected: Value,
        before: Vec<String>,
        until: Instant,
    },
    /// The page got the choice of these values, and set the drop-down back as
    /// it handled it. One that is back at its first option has `until` to show
    /// the choice after all.
    SetBack {
        expected: Value,
        back: Back,
        until: Instant,
    },
    Noop,
    /// The page replaced the target while the button was down.
    ClickLost,
    /// The page had replaced the file input when the files came to it.
    FilesLost,
    /// Nothing was sent: the drop-down lacks a requested option, as `error`
    /// says, but may still get it. `loaded`: its document has finished loading.
    NoOption {
        error: Error,
        loaded: bool,
    },
    /// The page replaced the target as it was pressed, before anything was
    /// chosen or typed, or as the pointer came to it for a hover, so the action
    /// may start over.
    StartOver(Error),
    /// The text went one character each into boxes, the target first.
    Boxes {
        expected: String,
    },
}

const CELL_FOCUSED: &str = include_str!("cell_focused.js");

pub(super) const CLICK_LOST: &str =
    "the page replaced the target between the press and the release, so it got no click";

pub(super) async fn mutation(
    node: &Node,
    dispatch: &Dispatch,
    function: &'static str,
    args: Vec<Value>,
    preparation: bool,
) -> Result<Value> {
    call(
        node,
        dispatch,
        function,
        node.call_params(function, args),
        preparation,
    )
    .await
}

/// Sends `params`, which [`Node::call_params`] made for `function`.
async fn call(
    node: &Node,
    dispatch: &Dispatch,
    function: &'static str,
    params: Value,
    preparation: bool,
) -> Result<Value> {
    let result = dispatch
        .send(&node.session, "Runtime.callFunctionOn", params, preparation)
        .await?;
    node.called(function);
    super::locator::call_value(&result)
}

/// Focuses the node by script, with `select` selecting its content too, and
/// returns what [`TAKE_FOCUS`] answers.
///
/// Chrome ignores a script's `focus()` in a sandboxed iframe, or one whose
/// permissions policy says so, until the frame has the focus or a user gesture.
/// Only a frame that ignored it gets the gesture, because the frame and the
/// pages around it can see one in `navigator.userActivation`.
async fn take_focus(
    node: &Node,
    dispatch: &Dispatch,
    select: bool,
    preparation: bool,
) -> Result<Value> {
    let mut params = node.call_params(TAKE_FOCUS, vec![json!(select)]);
    let took = call(node, dispatch, TAKE_FOCUS, params.clone(), preparation).await?;
    if took == true || node.frame_id.is_none() {
        return Ok(took);
    }
    params["userGesture"] = json!(true);
    call(node, dispatch, TAKE_FOCUS, params, preparation).await
}

/// Focuses the node and selects its content, and tells whether the page may
/// still have to draw for that; see [`WATCH_FOCUS`].
async fn take_focus_watching(node: &Node, dispatch: &Dispatch) -> Result<bool> {
    let watched = mutation(node, dispatch, WATCH_FOCUS, vec![], true).await?;
    if watched["took"] != true && node.frame_id.is_some() {
        take_focus(node, dispatch, true, true).await?;
    }
    Ok(watched["scheduled"] == true)
}

/// With `document` (an element handle's), a target resolved after the page
/// left that document is stale: a new renderer may have reused its node id.
///
/// `wait` is how long a target that matches nothing is waited for (`None`:
/// fail at once). That wait restarts when the page navigates and lasts while
/// the document is still loading, so late elements still resolve, but a
/// typo fails in seconds rather than at the action deadline. A target that
/// exists but is not actionable yet waits out the deadline.
///
/// `turn` is left holding the window's front when tabs contend for it; keep
/// it until the input is out.
pub(super) async fn prepare(
    page: &Page,
    action: &Action,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    wait: Option<Duration>,
    document: Option<u64>,
    turn: &mut Option<WindowTurn>,
) -> Result<Option<Node>> {
    let Some(target) = action.target() else {
        return Ok(None);
    };
    if matches!(action, Action::Fill { .. }) {
        input.let_redraw().await;
    }
    // When to give up on a missing target, and in which document it went missing.
    let mut missing: Option<(Instant, u64)> = None;
    let mut lock = Lock::default();
    // The same for a target found only among unusual elements.
    let mut unusual: Option<(Instant, u64)> = None;
    let mut leaving = None;
    let mut frame_shown = false;
    let scripts_until = scripts_until(dispatch);
    loop {
        // Kept only by a tab just shown: any other wait lets the next tab act.
        let mut held = turn.take().filter(|turn| !turn.is_over());
        let resolved = look_up(page, action, target, wait.is_some(), dispatch).await?;
        if document.is_some_and(|document| document != page.document()) {
            return Err(super::stale());
        }
        // The text is there, but in no element people press, or only an icon
        // has the name. A page that is still being built may be about to add
        // the button with that text.
        let unusual_only = wait.is_some() && resolved.as_ref().is_some_and(|node| node.unusual);
        if unusual_only && !overdue(&mut unusual, page, UNUSUAL_SETTLES) {
            dispatch.note("preparation: waiting for a control with this text");
            pause().await;
            continue;
        }
        let Some(mut node) = resolved else {
            dispatch.note("preparation: target not found");
            let Some(grace) = wait else {
                return Err(Error::element_not_found("Action target"));
            };
            still_missing(page, target, grace, &mut missing).await?;
            pause().await;
            continue;
        };
        missing = None;
        let mut props = pressable(&mut node, action).await?;
        let editable = is_typing(action) && !is_cell(action, &props);
        if editable {
            refuse_unsupported(action, &props)?;
        }
        let opens = editable && wait.is_some() && lock.may_open(page, &props);
        let pointer = opens || needs_pointer(action, &props);
        if unready(action, &props) || (editable && props["editable"] != true && !opens) {
            not_ready(page, &node, &props, dispatch, wait, &mut frame_shown).await?;
            pause().await;
            continue;
        }
        if props["scriptsPending"] == true && Instant::now() < scripts_until {
            pause_for(dispatch, SCRIPTS_PENDING).await;
            continue;
        }
        if pointer || matches!(action, Action::ScrollIntoView { .. }) {
            if props["inViewport"] != true || (pointer && props["receives"] != true) {
                scroll_to(page, &node, is_human(action), input, dispatch).await?;
            }
            if held.is_none() {
                dispatch.note("preparation: waiting for another tab in this window");
                held = page.session().window_turn(false).await;
            }
            dispatch
                .note("preparation: waiting for an animation frame (a hidden tab renders none)");
            // One frame apart: animations advance before rAF callbacks, so a moving
            // target reports a different box in the next frame's callback.
            let (stable, current) = settled(page, &node, pointer).await?;
            if stable == "hidden" {
                // A tab another tab hid (a popup opened in front of it) draws
                // nothing until shown; switch to it, as a user would.
                dispatch.note("preparation: showing the hidden tab");
                if held.as_ref().is_none_or(WindowTurn::is_over) {
                    held = page.session().window_turn(true).await;
                }
                page.session().bring_to_front().await?;
                *turn = held;
                pause().await;
                continue;
            }
            let blocker = blocker(&stable, pointer, &current);
            dispatch.note_blocker(blocker.as_ref().map(|(_, why)| why.clone()));
            if let Some((note, _)) = blocker {
                dispatch.note(note);
                if wait.is_none() {
                    return Err(Error::element_not_visible("Action target"));
                }
                pause().await;
                continue;
            }
            props = current;
        }
        node.prepared = Some(props);
        if leaves(page, dispatch, &mut leaving).await {
            continue;
        }
        if opens {
            open_field(page, &mut node, action, input, dispatch, &mut lock).await?;
            *turn = held;
            continue;
        }
        dispatch.note("input dispatch");
        *turn = held;
        return Ok(Some(node));
    }
}

/// Says what the target lacks, an error if the action does not wait for it. A
/// target without a box may be in an iframe that Chrome skips: shows that, once.
async fn not_ready(
    page: &Page,
    node: &Node,
    props: &Value,
    dispatch: &Dispatch,
    wait: Option<Duration>,
    frame_shown: &mut bool,
) -> Result<()> {
    dispatch.note(not_actionable(props));
    if wait.is_none() {
        return Err(Error::element_not_visible("Action target"));
    }
    if props["boxed"] != true && !std::mem::replace(frame_shown, true) {
        dispatch.prepare().await?;
        node.show_frame(page).await;
    }
    Ok(())
}

/// Whether no action of this kind can start on a target with these properties.
fn unready(action: &Action, props: &Value) -> bool {
    let looks = matches!(action, Action::Hover { .. } | Action::ScrollIntoView { .. });
    props["connected"] != true
        || (props["disabled"] == true && !looks)
        || (props["boxed"] != true && !matches!(action, Action::Upload { .. }))
}

/// How long a read-only field gets to take text by itself, as one does that is
/// locked while its page loads, before it is clicked.
const READ_ONLY_SETTLES: Duration = Duration::from_millis(300);

/// A target that is a read-only field.
#[derive(Default)]
struct Lock {
    /// When it has been one for long enough, and in which document.
    settles: Option<(Instant, u64)>,
    clicked: bool,
}

impl Lock {
    /// Whether the field is still locked and a click might unlock it.
    fn may_open(&mut self, page: &Page, props: &Value) -> bool {
        props["opens"] == true
            && !self.clicked
            && overdue(&mut self.settles, page, READ_ONLY_SETTLES)
    }
}

/// Clicks a read-only field, for a page that unlocks it when it is clicked or
/// gets the focus. A script's `focus()` tells the page nothing in a window behind
/// another. Whether this page does, the next look tells.
async fn open_field(
    page: &Page,
    node: &mut Node,
    action: &Action,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    lock: &mut Lock,
) -> Result<()> {
    lock.clicked = true;
    if node.out_of_process(page) {
        // For `reach`.
        node.arm_hover().await?;
    }
    let human = is_human(action);
    let props = node.properties().await?;
    let append = matches!(action, Action::Type { .. }) && props["value"] != "";
    let opened = async {
        if append {
            node.call(APPEND, vec![json!("arm")]).await?;
        }
        let (x, y) = aim_press(page, node, input, dispatch, human).await?;
        input.click(dispatch, x, y, 1, human).await?;
        if append {
            put_caret_behind(page, node, input, dispatch).await?;
        }
        Ok::<_, Error>(())
    };
    match opened.await {
        Err(error) if error.code() == ErrorCode::ActionabilityChanged => Ok(()),
        opened => opened,
    }
}

/// [`SETTLED`]'s two answers. For a pointer, which needs the target's place on
/// the page next, the way there is looked up meanwhile.
async fn settled(page: &Page, node: &Node, pointer: bool) -> Result<(Value, Value)> {
    let route = async {
        if pointer {
            node.find_route(page).await;
        }
    };
    let (settled, ()) = futures_util::future::join(node.call_by_press(&SETTLED), route).await;
    Ok(serde_json::from_value(settled?)?)
}

/// The action's target, with its properties read as it is found. An action that waits also waits for a list whose rows
/// are animating to settle on one match.
async fn look_up(
    page: &Page,
    action: &Action,
    target: &LocatorSpec,
    waits: bool,
    dispatch: &Dispatch,
) -> Result<Option<Node>> {
    let look = match action {
        Action::Focus { .. } | Action::ScrollIntoView { .. } => Look::state(),
        // These may press the label that covers their control.
        Action::Click { .. } | Action::Fill { .. } | Action::Type { .. } => {
            Look::before_input(Press::Label)
        }
        _ => Look::before_input(Press::Target),
    };
    if !waits {
        return resolve(page, target, Some(&look)).await;
    }
    let pick = match action {
        Action::ScrollIntoView { .. } => Pick::whole(target),
        Action::Upload { .. } => Pick::File(target.index),
        _ => Pick::one(target),
    };
    resolve_settled(page, target, pick, &look, &Unread::default(), || {
        dispatch.note("preparation: target matches several elements, one animating");
    })
    .await
}

/// Fails once a target has been missing for `grace` in a loaded page.
async fn still_missing(
    page: &Page,
    target: &LocatorSpec,
    grace: Duration,
    missing: &mut Option<(Instant, u64)>,
) -> Result<()> {
    if overdue(missing, page, grace) {
        if let Some(error) = give_up(page, target, grace).await? {
            return Err(error);
        }
        // Still loading: look again a little later.
        if let Some((until, _)) = missing {
            *until = Instant::now() + LOADING_RECHECK;
        }
    }
    Ok(())
}

/// The phase of an action that waits for the page's scripts.
const SCRIPTS_PENDING: &str = "preparation: waiting for the page's scripts";

/// The time an action keeps for its input and verification when it waits for
/// the page's scripts, or three quarters of what it has if that is less.
const INPUT_RESERVE: Duration = Duration::from_secs(3);

/// Until when an action that starts now may wait for the page's scripts.
fn scripts_until(dispatch: &Dispatch) -> Instant {
    let deadline = Instant::from_std(dispatch.deadline());
    let left = deadline.saturating_duration_since(Instant::now());
    deadline - INPUT_RESERVE.min(left * 3 / 4)
}

/// How long an action waits, in all, for navigations that its page asked for to start.
const LEAVE_WAIT: Duration = Duration::from_millis(500);

/// Whether the page is about to leave its document, as after a click that
/// submits a form: input would go to the old page, and be lost with it. If so,
/// it returns after a pause, for the caller to look again.
///
/// False once the navigation has started, because Chrome then answers nothing
/// until it commits or stops, and the next look at the page waits for that.
/// Also false [`LEAVE_WAIT`] after `since`, the first time this was true.
async fn leaves(page: &Page, dispatch: &Dispatch, since: &mut Option<Instant>) -> bool {
    let leaving =
        page.is_leaving() && since.get_or_insert_with(Instant::now).elapsed() < LEAVE_WAIT;
    if leaving {
        pause_for(dispatch, "preparation: waiting for the page to navigate").await;
    }
    leaving
}

/// [`prepare`]'s waits for the page's scripts and for a navigation to start,
/// for input that goes to the focus and so has no target: a key press, or text.
pub(super) async fn scripts_ran(page: &Page, action: &Action, dispatch: &Dispatch) {
    if action.target().is_some() || action.is_navigation() {
        return;
    }
    let until = scripts_until(dispatch);
    let mut leaving = None;
    loop {
        if scripts_pending(page.session()).await && Instant::now() < until {
            pause_for(dispatch, SCRIPTS_PENDING).await;
        } else if !leaves(page, dispatch, &mut leaving).await {
            return;
        }
        dispatch.note("preparation");
    }
}

/// Whether what `missing` tracks (when to give up, and in which document it
/// went missing) has been missing for `grace`. A navigation starts it anew.
pub(super) fn overdue(missing: &mut Option<(Instant, u64)>, page: &Page, grace: Duration) -> bool {
    let current = page.document();
    match missing {
        Some((until, seen)) if *seen == current => Instant::now() >= *until,
        _ => {
            *missing = Some((Instant::now() + grace, current));
            false
        }
    }
}

/// The node's properties as [`look_up`] asked for them. A click on a hidden
/// checkbox or radio button turns `node` into the visible part of its label. A
/// pointer on a slider's hidden input goes to its thumb.
async fn pressable(node: &mut Node, action: &Action) -> Result<Value> {
    let props = node.look().await?;
    let stands_in = match props["type"].as_str() {
        Some("checkbox" | "radio") => matches!(action, Action::Click { .. }),
        Some("range") => matches!(
            action,
            Action::Click { .. } | Action::Hover { .. } | Action::Drag { .. }
        ),
        _ => false,
    };
    if stands_in
        && props["disabled"] != true
        && (props["receives"] != true || props["byLabel"] == true)
        && node.stand_in().await?
    {
        return node.properties_before_input().await;
    }
    Ok(props)
}

/// The note for a target that cannot be acted on yet.
fn not_actionable(props: &Value) -> &'static str {
    if props["connected"] != true {
        "preparation: target disconnected"
    } else if props["disabled"] == true {
        "preparation: target disabled"
    } else if props["boxed"] != true {
        "preparation: target hidden"
    } else {
        "preparation: target readonly or not editable"
    }
}

/// What keeps a pointer action from its target after the frame wait: the
/// note for the dispatch and the reason a timeout reports, or `None` when
/// nothing does.
fn blocker(stable: &Value, pointer: bool, current: &Value) -> Option<(&'static str, String)> {
    if *stable == true {
        if !pointer || current["receives"] == true {
            return None;
        }
        if current["inViewport"] == true {
            let why = current["coveredBy"].as_str().map_or_else(
                || "target covered".to_owned(),
                |cover| format!("target covered by {cover}"),
            );
            return Some(("preparation: target covered", why));
        }
        return Some((
            "preparation: target outside the viewport",
            "target outside the viewport (scrolling did not bring it into view)".to_owned(),
        ));
    }
    Some(("preparation: target moving", "target moving".to_owned()))
}

fn refuse_unsupported(action: &Action, props: &Value) -> Result<()> {
    match unsupported_text_input(action, props) {
        Some(why) => Err(Error::coded(ErrorCode::UnsupportedInput, why)),
        None => Ok(()),
    }
}

/// Why a fill or `type_text` can never work on this control, which no wait
/// changes: a `<select>`, a checkbox or a non-text `<input>`.
fn unsupported_text_input(action: &Action, props: &Value) -> Option<&'static str> {
    let kind = props["type"].as_str().unwrap_or_default();
    if kind.starts_with("select") {
        return Some("a <select> is not typed into; use select or select_by_label");
    }
    if props["input"] != true {
        return None;
    }
    if props["fillMode"] == "native" && matches!(action, Action::Type { .. }) {
        return Some(
            "type_text cannot enter a native date, time, range or color control; use fill",
        );
    }
    if !props["fillMode"].is_null() {
        return None;
    }
    Some(match kind {
        "checkbox" | "radio" => "a checkbox or radio button is set by clicking it, not by typing",
        "file" => "a file input takes files; use upload",
        _ => "target does not support this input action",
    })
}

/// A text action's mode. `None` is left only on a page without stealth; see
/// `Action::default_pace`.
fn mode(input_mode: Option<crate::InputMode>) -> crate::InputMode {
    input_mode.unwrap_or(crate::InputMode::Sequential)
}

fn is_typing(action: &Action) -> bool {
    matches!(action, Action::Fill { .. } | Action::Type { .. })
}

/// Whether `action` types into a grid's cell: a click selects the cell, and
/// the first key opens its editor.
fn is_cell(action: &Action, props: &Value) -> bool {
    matches!(action, Action::Type { .. }) && props["cell"] == true
}

/// Whether `action` starts with the pointer on its target. A human fill or
/// typing clicks its field, so it prepares like a click. A native control (a
/// slider, a date) is set by script, with no pointer.
fn needs_pointer(action: &Action, props: &Value) -> bool {
    match action {
        Action::Click { .. } | Action::Hover { .. } | Action::Drag { .. } => true,
        Action::Fill { .. } | Action::Type { .. } => {
            is_cell(action, props) || (is_human(action) && props["fillMode"] != "native")
        }
        _ => false,
    }
}

/// Whether `action` moves at a person's pace.
fn is_human(action: &Action) -> bool {
    match action {
        Action::Click { pace, .. } | Action::Hover { pace, .. } => *pace == Some(Pace::Human),
        Action::Fill { input_mode, .. } | Action::Type { input_mode, .. } => {
            *input_mode == Some(crate::InputMode::Human)
        }
        _ => false,
    }
}

/// Focus an editable target the way a person does, by clicking it, unless it
/// already has focus. A click that leaves focus elsewhere (a label that
/// moves it, a handler that steals it) falls back to focusing it directly, and
/// so does a field that keeps moving: a click might press something else.
///
/// With `append`, returns whether [`APPEND`] is to choose the caret's place:
/// the field did not have the focus, and holds text.
async fn click_to_focus(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    append: bool,
) -> Result<bool> {
    let props = node.properties().await?;
    if node.has_focus(page, &props["focused"]).await? {
        return Ok(false);
    }
    let append = append && props["value"] != "";
    if append {
        node.call(APPEND, vec![json!("arm")]).await?;
    }
    if let Some((x, y)) = follow(page, node, input, dispatch, true).await? {
        input.click(dispatch, x, y, 1, true).await?;
    }
    let focused = &node.properties().await?["focused"];
    if !node.has_focus(page, focused).await? {
        take_focus(node, dispatch, false, true).await?;
    }
    Ok(append)
}

/// Focus a field for text that goes behind what it holds. A field that has the
/// focus keeps its caret, and so does one where the page places it, as input
/// masks do.
async fn focus_to_append(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    human: bool,
) -> Result<()> {
    if !human {
        let mut params = node.call_params(APPEND, vec![json!("focus")]);
        let mut key = call(node, dispatch, APPEND, params.clone(), true).await?;
        if node.frame_id.is_some() {
            if key == "ignored" {
                params["userGesture"] = json!(true);
                key = call(node, dispatch, APPEND, params, true).await?;
            } else {
                // The frame may name the field already and still lack the focus.
                take_focus(node, dispatch, false, true).await?;
            }
        }
        if key == "document" {
            // Slate, for one, puts its own caret back once it learns of the focus.
            pause().await;
            require_focused_editable(page, node).await?;
            input.end_key(dispatch, true, false).await?;
        }
        return Ok(());
    }
    if !click_to_focus(page, node, input, dispatch, true).await? {
        node.call(APPEND, vec![json!("kept")]).await?;
        return Ok(());
    }
    // The hand goes back to the keyboard. Masks place the caret in a timer.
    crate::stealth::human::profile::after_click().await;
    put_caret_behind(page, node, input, dispatch).await
}

/// Moves the caret from where a click put it to behind the field's text, with a
/// key, unless the page placed it. [`APPEND`] was armed before the click.
async fn put_caret_behind(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<()> {
    let replaced = |error| document_replaced(error, "during input");
    let key = node.call(APPEND, vec![json!("choose")]).await;
    let key = key.map_err(replaced)?;
    if key.is_null() {
        return Ok(());
    }
    require_focused_editable(page, node).await?;
    input.end_key(dispatch, key == "document", true).await?;
    let checked = node.call(APPEND, vec![json!("check")]).await;
    checked.map(drop).map_err(replaced)
}

/// How long the pages around a frame get to learn that it has the focus.
const FOCUS_WAIT: Duration = Duration::from_secs(1);

/// [`Node::has_focus`] right after input or a script focused the node. In a
/// tab without the focus, a frame's page hears of that a moment later when it
/// is in another process.
pub(super) async fn kept_focus(page: &Page, node: &Node, mut focused: Value) -> Result<bool> {
    let until = Instant::now() + FOCUS_WAIT;
    loop {
        let has_focus = node.has_focus(page, &focused).await?;
        if has_focus || !focused.is_null() || Instant::now() >= until {
            return Ok(has_focus);
        }
        pause().await;
        focused = node.properties().await?["focused"].clone();
    }
}

/// How often a target is looked for while the pointer is on its way or text is
/// typed: longer than any path at a person's pace takes.
const MOVE_ANSWERS_SOON: Duration = Duration::from_secs(2);

/// Resolves once the node's document is gone, with Chrome's word for it. Chrome
/// may never answer a move or a key that a document took with it, as an iframe
/// that loads anew or is replaced does.
async fn until_gone(page: &Page, node: &Node) -> Error {
    loop {
        tokio::time::sleep(MOVE_ANSWERS_SOON).await;
        if let Err(error) = node.call("function(){}", vec![]).await {
            if document_gone(&error) || node.out_of_process(page) && target_left(&error) {
                return error;
            }
        }
    }
}

/// `moving`, a pointer move to the node, unless the node's document goes away
/// meanwhile. Nothing has been pressed yet: the error lets the action start over
/// in the new document.
async fn unless_gone(
    page: &Page,
    node: &Node,
    moving: impl Future<Output = Result<()>>,
) -> Result<()> {
    let (moving, gone) = (
        std::pin::pin!(moving),
        std::pin::pin!(until_gone(page, node)),
    );
    match select(moving, gone).await {
        Either::Left((moved, _)) => moved,
        Either::Right((error, _)) if document_gone(&error) => Err(error),
        // Its iframe shows a page in another process now.
        Either::Right(_) => Err(actionability_changed(
            "the target's iframe loaded a new page",
        )),
    }
}

/// How often the pointer goes after a target that moves before giving up.
const FOLLOWS: u8 = 5;

/// Move to the target at a person's pace, again if it moved on the way, and
/// return the point to press or (without `press`, one point short of it) to
/// hover; `None` if it kept moving. Whatever took the target's old place is
/// never pressed.
///
/// It follows the node it was given, so it serves pinned targets too, which
/// an action does not start over for.
async fn follow(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    press: bool,
) -> Result<Option<(f64, f64)>> {
    for attempt in 0..FOLLOWS {
        let local = if press && attempt == 0 {
            approach_point(node).await?
        } else {
            frame_point(node, press).await?
        };
        let centre = shown_point(page, node, local, press, dispatch).await?;
        // An offset is the same in the target's own frame.
        let from = input.pointer().map(|(x, y)| (x - centre.0, y - centre.1));
        let (aim, before) = try_join(aim(node, from), node.properties()).await?;
        let (x, y) = (centre.0 + aim.offset.0, centre.1 + aim.offset.1);
        let route = aim.route.map(|route| route.shifted(centre));
        let size = before["rect"][2].as_f64().zip(before["rect"][3].as_f64());
        let end = if press { PathEnd::Press } else { PathEnd::Move };
        unless_gone(
            page,
            node,
            input.human_move(dispatch, x, y, size, end, route),
        )
        .await?;
        if press {
            reach(page, node, input, dispatch, x, y).await?;
            crate::stealth::human::profile::pre_press().await;
        }
        // The middle is where it is; anywhere else a button may have shown up.
        let clear =
            async { Ok(!press || aim.offset == (0.0, 0.0) || node.still_clear(aim.offset).await?) };
        let ((still, drift), clear) =
            try_join(drifted(page, node, press, &before, centre), clear).await?;
        if (still && clear)
            || (press && attempt > 0 && stays_under(node, aim.offset, drift).await?)
        {
            dispatch.note_blocker(None);
            dispatch.note("input dispatch");
            return Ok(Some((x, y)));
        }
        dispatch.note("preparation: target moving");
        dispatch.note_blocker(Some("target moving".to_owned()));
        pause().await;
    }
    Ok(None)
}

/// One click at a person's pace. The button is down for long enough that a page
/// which keeps rebuilding its list can replace the target meanwhile.
async fn human_click(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<Verification> {
    // Sent now, so that it watches by the time of the press.
    let mut lost = std::pin::pin!(node.click_lost());
    let early = lost.as_mut().now_or_never();
    let at = follow(page, node, input, dispatch, true)
        .await?
        .ok_or_else(moved)?;
    if early.is_some() {
        input.click(dispatch, at.0, at.1, 1, true).await?;
        return Ok(Verification::Explicit);
    }
    let lost = input.click_watched(dispatch, at, lost).await?;
    if !matches!(lost, Some(Ok(true))) {
        return Ok(Verification::Explicit);
    }
    dispatch.note_blocker(Some(CLICK_LOST.to_owned()));
    Ok(Verification::ClickLost)
}

/// How far, in pixels, a target may drift under the pointer on its way: a
/// slowly sliding one never stands still. An [`aim`] stays 20% of the
/// target's size away from its edges, so the pointer is still on it.
const DRIFT: f64 = 2.0;

/// How far the target has moved from where it took input: from the point its
/// properties `before` name in its own frame, and from `centre` on the page. And
/// whether that is little enough. Its own place is read last, one round trip
/// before the press.
async fn drifted(
    page: &Page,
    node: &Node,
    require_enabled: bool,
    before: &Value,
    centre: (f64, f64),
) -> Result<(bool, (f64, f64))> {
    let Some(local) = before["x"].as_f64().zip(before["y"].as_f64()) else {
        return Ok((false, (f64::NAN, f64::NAN)));
    };
    let (on_page, now) = match read_together(node, local, require_enabled).await? {
        Some(read) => read,
        None => (
            once_resized(|_| node.on_page(page, local)).await?,
            frame_point(node, require_enabled).await?,
        ),
    };
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs().max((a.1 - b.1).abs()) <= DRIFT;
    let drift = (
        now.0 - local.0 + on_page.0 - centre.0,
        now.1 - local.1 + on_page.1 - centre.1,
    );
    Ok((near(local, now) && near(centre, on_page), drift))
}

/// Whether a press at `offset` from where the target was will hit it although it
/// has moved by `drift` since, and goes on while the press is on its way. Without
/// this a target that slides slowly is never pressed in a distant Chrome, where
/// each look and move takes a round trip.
async fn stays_under(node: &Node, offset: (f64, f64), drift: (f64, f64)) -> Result<bool> {
    if !(drift.0.is_finite() && drift.1.is_finite()) {
        return Ok(false);
    }
    let behind = |times: f64| (offset.0 - times * drift.0, offset.1 - times * drift.1);
    let (now, then) =
        try_join(node.still_clear(behind(1.0)), node.still_clear(behind(2.0))).await?;
    Ok(now && then)
}

/// How long a press waits for pointer input to reach a cross-site frame.
const REACH_WAIT: Duration = Duration::from_secs(2);

/// How long it waits before it has Chrome draw the page anew, and how long
/// that may take.
const REDRAW_AFTER: Duration = Duration::from_millis(500);
const REDRAW_WAIT: Duration = Duration::from_secs(1);

/// A cross-site iframe draws in its own renderer, and for a moment after it
/// loads, Chrome still routes input at its box to the parent page, which
/// drops it. So before pressing into such a frame, wait until the pointer
/// move has reached the target, moving to `(x, y)` again until one does.
///
/// After a nested iframe moved, Chrome sometimes routes its input that way for
/// good, until something makes it draw the page anew.
async fn reach(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    x: f64,
    y: f64,
) -> Result<()> {
    if !node.out_of_process(page) {
        return Ok(());
    }
    let started = Instant::now();
    let until = started + REACH_WAIT;
    while !node.pointer_arrived().await? {
        if Instant::now() >= until {
            if Box::pin(missized(page, node)).await? {
                return Err(Error::coded(
                    ErrorCode::PreconditionFailed,
                    "Chrome keeps pointer input from this iframe while the page's device scale is not the screen's",
                ));
            }
            return Err(actionability_changed(
                "pointer input does not reach the target's frame",
            ));
        }
        dispatch.note("preparation: pointer input has not reached the frame yet");
        if started.elapsed() >= REDRAW_AFTER && input.redraw_once(REDRAW_WAIT).await {
            // For a moment after it, Chrome may send input to the page around the
            // frame again: a move that arrived before it proves nothing.
            node.forget_pointer().await?;
        }
        pause().await;
        input.move_to(dispatch, x, y).await?;
    }
    Ok(())
}

/// Whether the node is in a cross-site iframe that Chrome sized wrongly, and
/// may keep input from.
async fn missized(page: &Page, node: &Node) -> Result<bool> {
    match &node.frame_id {
        Some(frame) if node.out_of_process(page) => page.frame_is_missized(frame).await,
        _ => Ok(false),
    }
}

/// Scroll a target into view: by wheel first at a person's pace, then by
/// `scrollIntoView` when the target still takes no pointer (the wheel left
/// it out of view, or a nested scroller clips it).
async fn scroll_to(
    page: &Page,
    node: &Node,
    human: bool,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<()> {
    if human && node.properties().await?["inViewport"] != true {
        wheel_into_view(page, node, input, dispatch).await?;
    }
    if !human || node.properties().await?["receives"] != true {
        mutation(node, dispatch, SCROLL_CENTER, vec![], true).await?;
    }
    Ok(())
}

/// Most wheel notches one human scroll turns before it gives the rest to
/// `scrollIntoView`.
const MAX_WHEEL_NOTCHES: u32 = 60;

/// Times a target may be found where it was before the last wheel notch until
/// the page counts as unable to scroll to it.
const MAX_UNMOVED_READS: u32 = 5;

/// How long a page that did scroll, and has room to go on, may take to draw a
/// notch: a busy machine can stand still for longer than a few reads.
const SLOW_NOTCH_WAIT: Duration = Duration::from_secs(2);

/// The same for the first notch, which a page that takes the wheel for itself
/// never draws.
const SLOW_FIRST_NOTCH_WAIT: Duration = Duration::from_millis(500);

/// Whether the top document has room to scroll down (or up).
async fn has_scroll_room(page: &Page, down: bool) -> bool {
    let metrics = page
        .session()
        .send::<_, Value>("Page.getLayoutMetrics", &json!({}))
        .await
        .unwrap_or_default();
    let read = |part: &str, key: &str| metrics[part][key].as_f64().unwrap_or(0.0);
    let top = read("cssLayoutViewport", "pageY");
    if down {
        top + read("cssLayoutViewport", "clientHeight") + 1.0 < read("cssContentSize", "height")
    } else {
        top > 1.0
    }
}

/// Wheel notches turned towards a target that [`MAX_WHEEL_NOTCHES`] would not
/// reach, before `scrollIntoView` jumps there: the jump comes either way.
const FAR_WHEEL_NOTCHES: std::ops::RangeInclusive<u32> = 4..=6;

/// Times the pointer gets out of the way of a field on one scroll before the
/// rest is left to `scrollIntoView`.
const MAX_DETOURS: u8 = 3;

/// Where the target is, and where to turn the wheel towards it for a pointer
/// at the given point; see `wheel_place.js`.
const WHEEL_LOOK: &str = concat!(
    "function(x,y,stuck){",
    include_str!("wheel_place.js"),
    include_str!("drawn_by.js"),
    include_str!("area.js"),
    "const {top,height}=boxOf(this);",
    "return {top,height,place:wheelPlace(this,x,y,top+height/2>innerHeight/2,stuck)}}"
);

/// [`WHEEL_LOOK`] without a target: `down` or not, whatever scrolls there.
const WHEEL_PLACE: &str = concat!(
    "function(x,y,down){",
    include_str!("wheel_place.js"),
    "return wheelPlace(null,x,y,down)}"
);

/// Where the wheel does no harm.
#[derive(serde::Deserialize)]
#[serde(from = "WheelAnswer")]
pub(crate) enum WheelPlace {
    /// Where the pointer is.
    Here,
    /// At this point, to which the pointer has to go first.
    At((f64, f64)),
    /// Nowhere in the viewport.
    Nowhere,
}

/// The answer of `wheel_place.js`: null, a point or false.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum WheelAnswer {
    Point((f64, f64)),
    Found(Option<bool>),
}

impl From<WheelAnswer> for WheelPlace {
    fn from(answer: WheelAnswer) -> Self {
        match answer {
            WheelAnswer::Point(at) => Self::At(at),
            WheelAnswer::Found(None) => Self::Here,
            WheelAnswer::Found(Some(_)) => Self::Nowhere,
        }
    }
}

/// Where to turn the wheel for a pointer at `(x, y)` when no target tells.
pub(crate) async fn wheel_place(
    session: &crate::cdp::Session,
    (x, y): (f64, f64),
    down: bool,
) -> Result<WheelPlace> {
    let args = [json!(x), json!(y), json!(down)];
    let place = super::call_in_top_world(session, WHEEL_PLACE, &args).await?;
    Ok(serde_json::from_value(place)?)
}

/// What [`WHEEL_LOOK`] returns.
#[derive(serde::Deserialize)]
struct WheelLook {
    top: f64,
    height: f64,
    place: WheelPlace,
}

/// Bring a top-frame target into view with wheel notches at the pointer, as
/// a person scrolls, instead of a script scroll that fires `scroll` events
/// with no wheel input. The pointer first leaves a field whose value the wheel
/// would change. Stops when the target is in the middle of the
/// viewport, when a notch moves nothing (the pointer is over another
/// scroller, or the page cannot scroll further) or after
/// [`MAX_WHEEL_NOTCHES`] ([`FAR_WHEEL_NOTCHES`] if those would leave the target
/// out of view); the caller finishes with `scrollIntoView` if the target is
/// still out of view. Frame targets keep the script scroll.
async fn wheel_into_view(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<()> {
    if node.frame_id.is_some() {
        return Ok(());
    }
    let metrics = page
        .session()
        .send::<_, Value>("Page.getLayoutMetrics", &json!({}))
        .await
        .ok();
    let (width, height) = crate::stealth::human::profile::viewport_size(metrics.as_ref());
    let notch = input.wheel_notch();
    let mut origin = match input.pointer() {
        Some((x, y)) if x >= 0.0 && y >= 0.0 && x < width && y < height => (x, y),
        _ => {
            let x = width * crate::stealth::human::profile::random_f64_range(0.3, 0.7);
            let y = height * crate::stealth::human::profile::random_f64_range(0.3, 0.7);
            input
                .human_move(dispatch, x, y, None, PathEnd::Wheel, None)
                .await?;
            (x, y)
        }
    };
    let mut last: Option<f64> = None;
    let mut notches = MAX_WHEEL_NOTCHES;
    let mut turned = 0;
    let mut unmoved = 0;
    let mut turned_at = Instant::now();
    let mut detours = 0;
    while turned < notches {
        let look = node
            .call(
                WHEEL_LOOK,
                vec![json!(origin.0), json!(origin.1), json!(unmoved > 0)],
            )
            .await?;
        let WheelLook {
            top,
            height: rect_height,
            place,
        } = serde_json::from_value(look)?;
        let offset = top + rect_height / 2.0 - height / 2.0;
        if offset.abs() <= height / 4.0 {
            return Ok(());
        }
        match place {
            WheelPlace::Here => {}
            WheelPlace::At((x, y)) if detours < MAX_DETOURS => {
                detours += 1;
                input
                    .human_move(dispatch, x, y, None, PathEnd::Wheel, None)
                    .await?;
                origin = (x, y);
                if unmoved > 0 {
                    // The last notch went elsewhere, so another is due.
                    (last, unmoved) = (None, 0);
                }
                continue;
            }
            _ => return Ok(()),
        }
        if last.is_some_and(|previous| (previous - top).abs() < 1.0) {
            // A slow page draws the last notch late; one that cannot scroll
            // never does.
            let patience = if turned > 1 {
                SLOW_NOTCH_WAIT
            } else {
                SLOW_FIRST_NOTCH_WAIT
            };
            let slow = turned_at.elapsed() < patience;
            if unmoved >= MAX_UNMOVED_READS && !(slow && has_scroll_room(page, offset > 0.0).await)
            {
                return Ok(());
            }
            unmoved += 1;
            crate::stealth::human::profile::wheel_gap().await;
            continue;
        }
        unmoved = 0;
        let reach = f64::from(MAX_WHEEL_NOTCHES) * notch + f64::midpoint(height, rect_height);
        if last.is_none() && offset.abs() > reach {
            notches = fastrand::u32(FAR_WHEEL_NOTCHES);
        }
        last = Some(top);
        input
            .wheel(dispatch, origin, (0.0, notch.copysign(offset)))
            .await?;
        turned_at = Instant::now();
        crate::stealth::human::profile::wheel_gap().await;
        turned += 1;
    }
    Ok(())
}

/// Where a human move goes, as offsets from its target's centre.
#[derive(serde::Deserialize)]
pub(super) struct Aim {
    offset: (f64, f64),
    /// The way there, if the usual one would leave the menu the target is in.
    route: Option<crate::stealth::human::profile::Steering>,
}

/// Where a human pointer aims inside its target, as a pixel offset from the
/// centre: biased towards the centre and inside the inner 60% of the visible
/// box, so repeated clicks do not all land on one pixel. Chosen once per
/// action, so the pre-press check still compares centres: a target that grows
/// on hover keeps its centre. No offset when the aimed point would miss.
///
/// `from` is where the pointer is now, also as an offset from the centre.
async fn aim(node: &Node, from: Option<(f64, f64)>) -> Result<Aim> {
    let fraction = || (fastrand::f64() + fastrand::f64() - 1.0) * 0.6;
    node.aim(fraction(), fraction(), from).await
}

/// The target's centre in its own frame's viewport now.
async fn frame_point(node: &Node, require_enabled: bool) -> Result<(f64, f64)> {
    point_in(&node.call_by_press(PROPERTIES).await?, require_enabled)
}

/// Where to move the pointer for a press: the target's centre as
/// [`prepare`] saw it. Only for a press that looks again once it is there.
async fn approach_point(node: &Node) -> Result<(f64, f64)> {
    match &node.prepared {
        Some(props) => point_in(props, true),
        None => frame_point(node, true).await,
    }
}

/// The target's centre in its own frame's viewport, if `props` let it take input.
fn point_in(props: &Value, require_enabled: bool) -> Result<(f64, f64)> {
    if props["receives"] != true || (require_enabled && props["disabled"] == true) {
        return Err(actionability_changed("target no longer receives input"));
    }
    props["x"]
        .as_f64()
        .zip(props["y"].as_f64())
        .ok_or_else(|| Error::cdp_msg("Invalid input coordinate"))
}

/// The viewport point of the target's centre, where non-human input goes.
pub(super) async fn point(page: &Page, node: &Node, require_enabled: bool) -> Result<(f64, f64)> {
    once_resized(|_| async {
        let local = frame_point(node, require_enabled).await?;
        node.on_page(page, local).await
    })
    .await
}

/// `local` on the page, and the target's centre in its frame, both read in the
/// one round trip before a press. `None` where that is not possible: outside an
/// iframe there is one thing to read, and each further iframe on the way
/// takes a round trip, after which the centre would be out of date.
async fn read_together(
    node: &Node,
    local: (f64, f64),
    require_enabled: bool,
) -> Result<Option<((f64, f64), (f64, f64))>> {
    let Some(route) = node.single_route() else {
        return Ok(None);
    };
    once_resized(|_| async {
        let on_page = route.map(local, true);
        match futures_util::future::join(on_page, frame_point(node, require_enabled)).await {
            (Err(Unmapped::Failed(error)), _) if error.raised_by_chrome() => Ok(None),
            (on_page, now) => Ok(Some((on_page?, now?))),
        }
    })
    .await
}

/// How far the target has moved from where it took a press: from `local` in its
/// own frame, and from `centre` on the page. `None` if it has not.
async fn moved_by(
    page: &Page,
    node: &Node,
    local: (f64, f64),
    centre: (f64, f64),
) -> Result<Option<(f64, f64)>> {
    let Some((on_page, now)) = read_together(node, local, true).await? else {
        let now = point(page, node, true).await?;
        let drift = (now.0 - centre.0, now.1 - centre.1);
        return Ok((!same_point(centre, now)).then_some(drift));
    };
    let same = same_point(local, now) && same_point(centre, on_page);
    let drift = (
        on_page.0 - centre.0 + now.0 - local.0,
        on_page.1 - centre.1 + now.1 - local.1,
    );
    Ok((!same).then_some(drift))
}

/// How long the documents around a cross-site frame get to follow a scroll
/// that started inside it.
const OUTER_SCROLL_WAIT: Duration = Duration::from_secs(1);

/// The viewport point of `local`, the target's centre in its own frame,
/// bringing that frame into view first where needed.
///
/// `properties.js` sees only the frame's own viewport, so a target in an
/// iframe that is below the fold, scrolled out of its container or under a
/// fixed header passes `prepare`. Mapping its point out of the frame is what
/// finds out, so a frame in view costs nothing more. [`SCROLL_FRAME`] scrolls
/// every ancestor document, across processes too.
async fn shown_point(
    page: &Page,
    node: &Node,
    local: (f64, f64),
    require_enabled: bool,
    dispatch: &Dispatch,
) -> Result<(f64, f64)> {
    let hidden = |error: &Error| error.code() == ErrorCode::ActionabilityChanged;
    let mapped = once_resized(|again| async move {
        let local = if again {
            frame_point(node, require_enabled).await?
        } else {
            local
        };
        node.on_page(page, local).await
    });
    match mapped.await {
        Err(error) if hidden(&error) => {}
        mapped => return mapped,
    }
    dispatch.note("preparation: target covered");
    dispatch.note_blocker(Some(
        "the target's iframe is covered or out of view".to_owned(),
    ));
    mutation(node, dispatch, SCROLL_FRAME, vec![], true).await?;
    let shown = if node.out_of_process(page) {
        // The outer documents scroll in processes of their own, after the
        // reply: wait until the point is shown and stays where it is.
        let until = Instant::now() + OUTER_SCROLL_WAIT;
        let mut last: Option<(f64, f64)> = None;
        loop {
            match point(page, node, require_enabled).await {
                // A frame that keeps moving is left to the check before the press.
                Ok(at)
                    if Instant::now() >= until || last.is_some_and(|last| same_point(last, at)) =>
                {
                    break at
                }
                Ok(at) => last = Some(at),
                Err(error) if !hidden(&error) || Instant::now() >= until => return Err(error),
                Err(_) => last = None,
            }
            pause().await;
        }
    } else {
        point(page, node, require_enabled).await?
    };
    dispatch.note_blocker(None);
    dispatch.note("input dispatch");
    Ok(shown)
}

/// Whether two readings of a target's centre agree.
fn same_point(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() <= 0.5 && (a.1 - b.1).abs() <= 0.5
}

/// The values of the options with these keys; see `option_key.js`.
pub(super) fn option_values(keys: &Value) -> Value {
    let keys = keys.as_array().into_iter().flatten();
    keys.filter_map(|key| key.as_str()?.split('\0').next())
        .collect()
}

/// `values` sorted and deduplicated, the form a select's `selected`
/// property is compared in.
pub(super) fn normalized_values(values: &[String]) -> Vec<String> {
    let mut values = values.to_vec();
    values.sort();
    values.dedup();
    values
}

fn moved() -> Error {
    actionability_changed("target moved before input")
}

fn actionability_changed(message: &str) -> Error {
    Error::coded(ErrorCode::ActionabilityChanged, message)
}

pub(super) fn retryable_preparation(action: &Action, error: &Error) -> bool {
    let Some(target) = action.target() else {
        return false;
    };
    if is_pinned(target) {
        return false;
    }
    if error.code() == ErrorCode::ActionabilityChanged && error.receipt().is_none() {
        return true;
    }
    match error.cdp_context() {
        // `createIsolatedWorld` fails when the target's frame moved to
        // another process as it was looked up.
        Some(
            (Some("Runtime.evaluate" | "Runtime.callFunctionOn" | "DOM.resolveNode"), Some(-32000))
            | (Some("Page.createIsolatedWorld"), _),
        ) => document_gone(error),
        _ => false,
    }
}

/// Checked before every typed character, so it reads only what it needs:
/// `input_target.js` is the connected/focused/editable part of
/// `properties.js`, without the layout reads that would force a layout per
/// character.
async fn require_focused_editable(page: &Page, node: &Node) -> Result<()> {
    let ready = async { kept_focus(page, node, node.takes_text().await?).await };
    if !ready
        .await
        .map_err(|error| document_replaced(error, "during input"))?
    {
        return Err(actionability_changed(
            "input target detached, lost focus or became readonly",
        ));
    }
    Ok(())
}

/// Up to this many line breaks, `Input.insertText` alone is quick enough.
const FEW_LINES: usize = 200;

/// A fill of a textarea with more than this presses no keys unless asked to:
/// each takes about 3 ms, so 10,000 come close to the default deadline.
const MANY_CHARACTERS: usize = 5000;

/// Whether `text` cannot be typed key by key before the deadline, so that a fill
/// would leave part of it. Such a text is pasted, as a person would. A few
/// thousand characters may just fit on a fast host, and are typed.
fn too_long_to_type(node: &Node, dispatch: &Dispatch, text: &str) -> bool {
    use crate::stealth::human::profile::{typing_end, typing_fits};
    const MAY_FIT: usize = 2000;
    let distance = node.session.transport().distance();
    let count = text.chars().count();
    (count > MAY_FIT || distance.is_some())
        && !typing_fits(count, distance, typing_end(dispatch.deadline()))
}

/// How a fill focuses the field, and how it puts `value` in.
fn fill_modes(
    node: &Node,
    dispatch: &Dispatch,
    props: &Value,
    value: &str,
    input_mode: Option<crate::InputMode>,
) -> (crate::InputMode, crate::InputMode) {
    use crate::InputMode::{Bulk, Human};
    let mode = mode(input_mode);
    if props["type"] != "textarea" {
        return (mode, mode);
    }
    // A key press per character takes such a text past the default deadline.
    let long = || many_lines(value) || value.chars().nth(MANY_CHARACTERS).is_some();
    match input_mode {
        None if long() || too_long_to_type(node, dispatch, value) => (Bulk, Bulk),
        Some(Human) if too_long_to_type(node, dispatch, value) => (Human, Bulk),
        _ => (mode, mode),
    }
}

fn many_lines(text: &str) -> bool {
    text.matches(['\n', '\r']).nth(FEW_LINES).is_some()
}

/// Has a bulk insertion of many lines into a textarea run as one edit; see
/// `insert_lines.js`. Left to Chrome, 2,000 lines take seconds and 4,000
/// miss the default deadline. Best effort: without it the text still goes in.
async fn insert_lines_at_once(page: &Page, node: &Node, text: &str) {
    // HTML, which carries the text, cannot hold a NUL.
    if text.contains('\0') || !many_lines(text) {
        return;
    }
    let frame = node.frame_id.as_deref();
    let status = json!({"frameId":frame.unwrap_or(page.target_id().as_str())});
    let (status, armed) = futures_util::future::join(
        node.session
            .send::<_, Value>("Network.getSecurityIsolationStatus", &status),
        node.call(INSERT_LINES, vec![json!(true)]),
    )
    .await;
    // Under Trusted Types the insertion is refused, and the page is told.
    let refused = match &status {
        Ok(reply) => {
            let status = &reply["status"];
            let policies = status["csp"].to_string().to_ascii_lowercase();
            status["coop"].is_null() || policies.contains("require-trusted-types-for")
        }
        Err(_) => true,
    };
    let disarmed = if refused {
        node.call(INSERT_LINES, vec![json!(false)]).await
    } else {
        Ok(Value::Null)
    };
    if let Err(error) = armed.and(disarmed) {
        tracing::debug!(%error, "many lines are left to Chrome to insert");
    }
}

/// Type `text` into the node of `boxes`, which was made for it, or one
/// character each into the row of boxes that starts with the node.
async fn type_into(
    boxes: &Boxes<'_>,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: crate::InputMode,
    tab: Tab,
) -> Result<()> {
    if mode == crate::InputMode::Bulk {
        insert_lines_at_once(boxes.page, boxes.node, text).await;
    }
    let typing = std::pin::pin!(input.text(dispatch, text, mode, tab, boxes));
    let gone = std::pin::pin!(until_gone(boxes.page, boxes.node));
    match select(typing, gone).await {
        Either::Left((typed, _)) => typed,
        Either::Right((error, _)) => Err(document_replaced(error, "during input")),
    }
}

/// Moves the pointer to the target and returns the point to press.
async fn aim_press(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    human: bool,
) -> Result<(f64, f64)> {
    if human {
        return follow(page, node, input, dispatch, true)
            .await?
            .ok_or_else(moved);
    }
    let local = approach_point(node).await?;
    let (x, y) = shown_point(page, node, local, true, dispatch).await?;
    unless_gone(page, node, input.move_to(dispatch, x, y)).await?;
    reach(page, node, input, dispatch, x, y).await?;
    if let Some(drift) = moved_by(page, node, local, (x, y)).await? {
        if !dispatch.missed_again() || !stays_under(node, (0.0, 0.0), drift).await? {
            return Err(moved());
        }
    }
    Ok((x, y))
}

/// Click a grid's cell, unless it has the focus, and type to it. The text
/// replaces what the cell holds, as it does for a person.
async fn type_into_cell(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: crate::InputMode,
) -> Result<()> {
    if mode == crate::InputMode::Bulk {
        return Err(super::typed_focus::keys_only());
    }
    let replaced = |error| document_replaced(error, "during input");
    if node.call(CELL_FOCUSED, vec![json!(false)]).await? != true {
        let human = mode == crate::InputMode::Human;
        let (x, y) = aim_press(page, node, input, dispatch, human).await?;
        input.click(dispatch, x, y, 1, human).await?;
        // A cell that takes no focus would leave the text to another field.
        let until = Instant::now() + FOCUS_WAIT;
        while node
            .call(CELL_FOCUSED, vec![json!(true)])
            .await
            .map_err(replaced)?
            != true
        {
            if Instant::now() >= until {
                return Err(Error::input_state(
                    "The grid cell did not take the focus when it was clicked, so nothing was typed",
                ));
            }
            pause().await;
        }
    }
    super::typed_focus::type_text(page, input, dispatch, text, mode).await
}

#[expect(clippy::too_many_lines, reason = "one match over every action kind")]
pub(super) async fn perform(
    page: &Page,
    action: &Action,
    node: Option<&Node>,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<Verification> {
    let required = || node.ok_or_else(|| Error::cdp_msg("Action target missing"));
    let property = |field, expected| Verification::Properties { field, expected };
    // A navigation with headers holds the same per-target lock through its
    // temporary headers guard, so it must not take it twice.
    let with_headers = matches!(action, Action::Navigate { headers, .. } if !headers.is_empty());
    let _navigation_guard = if action.is_navigation() && !with_headers {
        Some(page.session().navigation_guard().await?)
    } else {
        None
    };
    match action {
        Action::Drag { dx, dy, .. } => {
            if !dx.is_finite() || !dy.is_finite() {
                return Err(Error::invalid_argument("drag offset must be finite"));
            }
            let node = required()?;
            let start = aim_press(page, node, input, dispatch, false).await?;
            let moves = || async {
                match node.call(&ARM_MOVES, vec![]).await {
                    Ok(moves) if moves == "html" => HeldMoves::HtmlDrag {
                        hanging: hanging_on_way(page, start, (*dx, *dy)).await,
                    },
                    Ok(moves) if moves == true => HeldMoves::Named,
                    _ => HeldMoves::Unnamed,
                }
            };
            let drawn = || async {
                let drawn = try_join(
                    super::locator::call_in_top_world(page.session(), DRAWN, &[]),
                    node.call(DRAWN, vec![]),
                );
                drawn.await.is_ok()
            };
            let html = input
                .drag(dispatch, start, (*dx, *dy), moves, drawn)
                .await?;
            if html {
                match node.call(DROP_EFFECT, vec![]).await {
                    Ok(Value::String(effect)) => {
                        input.html_drag_ended();
                        if effect == "none" {
                            dispatch.note_blocker(Some("the page did not accept the drop".into()));
                        }
                    }
                    _ => input.cleanup().await?,
                }
            }
            Ok(Verification::Explicit)
        }
        Action::Click {
            pace,
            count: clicks,
            ..
        } => {
            let human = *pace == Some(Pace::Human);
            let node = required()?;
            if human && *clicks != ClickCount::Double {
                return Box::pin(human_click(page, node, input, dispatch)).await;
            }
            let (x, y) = aim_press(page, node, input, dispatch, human).await?;
            input.click(dispatch, x, y, 1, human).await?;
            if *clicks == ClickCount::Double {
                input.click(dispatch, x, y, 2, human).await?;
            }
            Ok(Verification::Explicit)
        }
        Action::Fill {
            value, input_mode, ..
        } => fill(page, required()?, input, dispatch, value, *input_mode).await,
        Action::Type {
            target: Some(_),
            text,
            input_mode,
        } => {
            let node = required()?;
            let mode = mode(*input_mode);
            let prepared = node.prepared.as_ref();
            if prepared.is_some_and(|props| is_cell(action, props)) {
                type_into_cell(page, node, input, dispatch, text, mode).await?;
                return Ok(Verification::Explicit);
            }
            let human = mode == crate::InputMode::Human;
            focus_to_append(page, node, input, dispatch, human).await?;
            let (here, rest) = match mode {
                // Inserted at once, a tab presses no key.
                crate::InputMode::Bulk => (&**text, ""),
                _ => super::typed_focus::split_at_tab(text),
            };
            let boxes = Boxes::new(page, node, here);
            type_into(&boxes, input, dispatch, here, mode, Tab::Key).await?;
            super::typed_focus::type_on(page, input, dispatch, rest, mode).await?;
            Ok(Verification::Explicit)
        }
        Action::Type {
            target: None,
            text,
            input_mode,
        } => {
            super::typed_focus::type_text(page, input, dispatch, text, mode(*input_mode)).await?;
            Ok(Verification::Explicit)
        }
        Action::Select { values, by, .. } => {
            let node = required()?;
            match select_values(page, node, input, dispatch, values, *by).await {
                Err(error)
                    if error.code() == ErrorCode::TargetUnavailable
                        && !dispatch.prepared()
                        && dispatch.state() == DispatchState::NotSent =>
                {
                    missing_option(node, dispatch, values, *by, error).await
                }
                result => result,
            }
        }
        Action::Upload { files, .. } => upload(required()?, dispatch, files).await,
        Action::PressKey { key } => {
            input.key(dispatch, key).await?;
            Ok(Verification::Explicit)
        }
        Action::Submit { .. } => submit(page, required()?, input, dispatch).await,
        Action::Focus { .. } => {
            if take_focus(required()?, dispatch, false, false).await? == false {
                return Err(Error::coded(
                    ErrorCode::UnsupportedInput,
                    "the target cannot take focus; focus a form control, link or element with a tabindex",
                ));
            }
            Ok(property(Evidence::Focused, json!(true)))
        }
        Action::Hover { pace, .. } => {
            let human = *pace == Some(Pace::Human);
            let node = required()?;
            let (x, y) = if human {
                // The path stops one point short: the hover itself is the
                // last move, so the pointer never "moves" without moving.
                follow(page, node, input, dispatch, false)
                    .await?
                    .ok_or_else(moved)?
            } else {
                let local = frame_point(node, false).await?;
                shown_point(page, node, local, false, dispatch).await?
            };
            input.hover(dispatch, x, y).await?;
            // The page around a cross-site iframe that has just loaded may get
            // the move (see `reach`). A failed look is the verification's.
            let until = Instant::now() + REACH_WAIT;
            while node.out_of_process(page)
                && matches!(node.pointer_arrived().await, Ok(false))
                && Instant::now() < until
            {
                pause().await;
                input.hover(dispatch, x, y).await?;
            }
            // Many a list draws the row under the pointer anew.
            let now = node.properties().await.unwrap_or_default();
            if now["connected"] == false {
                return Ok(Verification::StartOver(Error::coded(
                    ErrorCode::TargetStale,
                    "the page replaced the target as the pointer came to it",
                )));
            }
            if now["hovered"] == true {
                return Ok(Verification::Seen(Evidence::Hovered));
            }
            Ok(property(Evidence::Hovered, json!(true)))
        }
        Action::ScrollIntoView { .. } => {
            if mutation(required()?, dispatch, SCROLL_AND_LOOK, vec![], false).await? == true {
                return Ok(Verification::Seen(Evidence::InViewport));
            }
            Ok(property(Evidence::InViewport, json!(true)))
        }
        Action::Navigate {
            url,
            referrer,
            headers,
        } => {
            let mut params = json!({"url":url});
            if let Some(referrer) = referrer {
                params["referrer"] = json!(referrer);
            }
            if headers.is_empty() {
                return navigate(page, dispatch, params).await;
            }
            let guard = page.session().temporary_headers().await?;
            let result = async {
                dispatch.prepare().await?;
                page.session().enable_headers().await?;
                dispatch
                    .send(
                        page.session(),
                        "Network.setExtraHTTPHeaders",
                        json!({"headers":headers}),
                        true,
                    )
                    .await?;
                navigate(page, dispatch, params).await
            }
            .await;
            let cleanup = guard.finish().await;
            match (result, cleanup) {
                (Ok(result), Ok(())) => Ok(result),
                (Err(error), _) | (_, Err(error)) => Err(error),
            }
        }
        Action::History { delta: 0 } => {
            dispatch
                .send(page.session(), "Page.reload", json!({}), false)
                .await?;
            Ok(Verification::Navigation {
                loader: None,
                step: None,
            })
        }
        Action::History { delta } => navigate_history(page, dispatch, *delta).await,
    }
}

/// Whether no state of the page lets the element take the focus, as a form or
/// a `<div>`, rather than, say, an inert field. A custom element may still learn to.
const NEVER_FOCUSED: &str = "function(){return this.tabIndex<0&&!this.hasAttribute('tabindex')&&!this.isContentEditable&&!this.localName.includes('-')&&!this.shadowRoot}";

/// Focus the node and press Enter.
async fn submit(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<Verification> {
    take_focus(node, dispatch, false, true).await?;
    let properties = node.properties().await?;
    let usable = properties["connected"] == true && properties["disabled"] != true;
    if !usable || !kept_focus(page, node, properties["focused"].clone()).await? {
        if usable && node.call(NEVER_FOCUSED, vec![]).await? == true {
            return Err(Error::coded(
                ErrorCode::UnsupportedInput,
                "submit focuses its target and presses Enter, and the target cannot take focus; \
                 submit a field of the form, or click its button",
            ));
        }
        return Err(actionability_changed("submit target did not retain focus"));
    }
    input.key(dispatch, "Enter").await?;
    Ok(Verification::Explicit)
}

/// Select the options `entries` name, matched as `by` says, and verify the
/// control's selected values.
async fn select_values(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    entries: &[String],
    by: OptionMatch,
) -> Result<Verification> {
    let values = match by {
        OptionMatch::Value => entries.to_vec(),
        OptionMatch::Label | OptionMatch::ValueOrLabel => {
            let found = node
                .call(
                    SELECT_LOOKUP,
                    vec![json!(entries), json!(by == OptionMatch::ValueOrLabel)],
                )
                .await?;
            let found: Vec<Option<(usize, String)>> = serde_json::from_value(found)?;
            let mut values = Vec::with_capacity(entries.len());
            for (entry, found) in entries.iter().zip(found) {
                match found {
                    Some((1, value)) => values.push(value),
                    found => {
                        let matched = found.map_or(0, |(matched, _)| matched);
                        return Err(no_option(node, entry, by, matched).await);
                    }
                }
            }
            values
        }
    };
    // Read together. What they are read for comes after the first is checked.
    let way = async {
        match values.as_slice() {
            // macOS has a native menu for a popup, which dispatched keys never reach.
            [value] if !cfg!(target_os = "macos") => Way::find(node, value).await,
            _ => Ok(None),
        }
    };
    let (held, props, way) = Box::pin(futures_util::future::join3(
        node.call(SELECT_HELD, vec![json!(values)]),
        node.properties(),
        way,
    ))
    .await;
    let held: Option<Vec<String>> = serde_json::from_value(held?)?;
    let Some(mut existing) = held else {
        if let [value] = values.as_slice() {
            return Err(no_option(node, value, by, 0).await);
        }
        return Err(options_unavailable());
    };
    dispatch.note_blocker(None);
    let expected = normalized_values(&values);
    let props = props?;
    existing.sort();
    // Asked for by its value, any option that has it will do.
    let satisfied =
        by == OptionMatch::Value && Node::property(&props, "selected") == json!(expected);
    if existing == expected || satisfied {
        return Ok(Verification::Noop);
    }
    let picked = match (values.as_slice(), way?) {
        ([value], Some(way)) => {
            let choice = (value.as_str(), way, &props);
            Box::pin(pick_from_popup(page, node, input, dispatch, choice)).await?
        }
        _ => Picked::NotTried,
    };
    let expected = json!(expected);
    let untouched = match picked {
        // Never assigned as well: the page would act on it twice.
        Picked::Taken(choice) => return Ok(taken(dispatch, &choice, expected, existing)),
        Picked::Gone => return Ok(Verification::StartOver(drop_down_replaced())),
        Picked::NotTried => true,
        Picked::Missed => false,
    };
    let assigned = mutation(node, dispatch, SELECT_VALUES, vec![json!(values)], false).await?;
    if assigned.is_null() {
        // The page may have taken a choice made by keys as it did so.
        return if untouched {
            Ok(Verification::StartOver(drop_down_replaced()))
        } else {
            Err(drop_down_replaced())
        };
    }
    if assigned == false {
        return Err(options_unavailable());
    }
    let choice = serde_json::from_value(assigned)?;
    Ok(taken(dispatch, &choice, expected, existing))
}

/// How long a drop-down that does not hold the choice, at its first option or
/// drawn anew, gets to show it after all.
const SHOWN_LATE: Duration = Duration::from_secs(1);

/// What is left to verify once the page has handled the choice of `expected`,
/// where the drop-down held `before`.
fn taken(
    dispatch: &Dispatch,
    choice: &Choice,
    expected: Value,
    before: Vec<String>,
) -> Verification {
    let deadline = Instant::from_std(dispatch.deadline());
    let left = deadline.saturating_duration_since(Instant::now());
    let until = Instant::now() + SHOWN_LATE.min(left / 2);
    if choice.is(&expected) {
        return Verification::Chosen {
            expected,
            before,
            until,
        };
    }
    // For the message, should the wait for `expected` run out.
    dispatch.note_blocker(Some(
        "the page got the choice once and set the drop-down back".to_owned(),
    ));
    Verification::SetBack {
        expected,
        back: choice.back(&before),
        until,
    }
}

/// The [`Choice`] of the drop-down that the page drew in place of the target,
/// if there is one with the options `wanted`.
pub(super) async fn redrawn_choice(
    page: &Page,
    action: &Action,
    wanted: &Value,
) -> Result<Option<Choice>> {
    let Some(target) = action.target().filter(|target| !is_pinned(target)) else {
        return Ok(None);
    };
    let Some(node) = resolve(page, target, None).await? else {
        return Ok(None);
    };
    if node
        .call(SELECT_HELD, vec![wanted.clone()])
        .await?
        .is_null()
    {
        return Ok(None);
    }
    choice_now(&node).await.map(Some)
}

fn drop_down_replaced() -> Error {
    Error::coded(
        ErrorCode::TargetStale,
        "the page replaced the drop-down during input",
    )
}

fn options_unavailable() -> Error {
    Error::coded(
        ErrorCode::TargetUnavailable,
        "requested select options are unavailable",
    )
}

/// Whether the options that `error` says are missing may still load, as states
/// do once a country is chosen. If not, `error` is the answer.
async fn missing_option(
    node: &Node,
    dispatch: &Dispatch,
    entries: &[String],
    by: OptionMatch,
    error: Error,
) -> Result<Verification> {
    let args = vec![
        json!(entries),
        json!(by != OptionMatch::Label),
        json!(by != OptionMatch::Value),
    ];
    match node.call(OPTIONS_LOADED, args).await? {
        Value::Bool(loaded) => {
            // Some lists load once they get the focus. One that has it notices
            // nothing.
            if loaded {
                dispatch.announce(true).await?;
                node.call(TAKE_FOCUS, vec![json!(false)]).await?;
            }
            Ok(Verification::NoOption { error, loaded })
        }
        _ => Err(error),
    }
}

/// Why `entry` picked no single option: the element is not a select, the
/// label is ambiguous, or no enabled option has it (the labels are listed).
async fn no_option(node: &Node, entry: &str, by: OptionMatch, matched: usize) -> Error {
    let labels = match node.call(SELECT_LABELS, vec![]).await {
        Ok(labels) => labels,
        Err(error) => return error,
    };
    let Some(labels) = labels.as_array() else {
        return Error::coded(
            ErrorCode::UnsupportedInput,
            "select needs a <select> element; click custom drop-downs open and click the option",
        );
    };
    if matched > 1 {
        return Error::coded(
            ErrorCode::TargetUnavailable,
            format!("{matched} enabled options have the label {entry:?}; select by value"),
        );
    }
    let labels: Vec<&str> = labels.iter().filter_map(Value::as_str).collect();
    Error::coded(
        ErrorCode::TargetUnavailable,
        format!(
            "no enabled option has the {} {entry:?}; options: {}",
            match by {
                OptionMatch::Value => "value",
                OptionMatch::Label => "label",
                OptionMatch::ValueOrLabel => "label or value",
            },
            labels.join(", ")
        ),
    )
}

/// Scroll the target to where a click reaches it. False if something else
/// covers it there, or it does not come to rest.
async fn uncover(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
) -> Result<bool> {
    scroll_to(page, node, false, input, dispatch).await?;
    for _ in 0..SETTLE_CHECKS {
        if node.call(STABLE_BOX, vec![]).await? == true {
            return Ok(node.properties().await?["receives"] == true);
        }
        pause().await;
    }
    Ok(false)
}

/// How long after the press at most the page is kept from keys and choices that
/// go astray as a popup closes. A cancelled action does not end it.
const POPUP_WATCHED: Duration = Duration::from_secs(10);

/// How far [`pick_from_popup`] got.
enum Picked {
    /// The page got the choice, and left the control like this.
    Taken(Choice),
    /// No key was sent. The popup did not open, or cannot be driven.
    NotTried,
    /// No key was sent, and the page replaced the drop-down as it was pressed.
    Gone,
    /// Keys were sent, but chose another option or none.
    Missed,
}

/// Pick `value` in a drop-down as a person does: click it open, arrow to the
/// option (or, far down, type to it: see [`Route`]) and press Enter, so the
/// page gets one trusted `input` and `change`. A script assignment fires
/// untrusted ones (`isTrusted` false), which no person's choice produces.
/// Does nothing where the popup cannot be driven: in a hidden tab, which gets
/// no input, or under another element, such as a styled stand-in, which would
/// get the click. Then, and if the popup did not open or reach the option, or
/// Enter committed another option, the caller assigns it. So it does where
/// there is no `way`: lists and multiple selects (no popup), a select with no
/// enabled current option, and an option that is not rendered.
async fn pick_from_popup(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    (value, way, props): (&str, Way, &Value),
) -> Result<Picked> {
    let covered = props["receives"] != true;
    if covered && !uncover(page, node, input, dispatch).await? {
        return Ok(Picked::NotTried);
    }
    let steps = way.steps;
    // `props` came with the way, so they still tell where the drop-down is,
    // unless a trip to the page has gone by since.
    let current = !covered && way.route.is_none();
    let route = Route::new(node, value, way).await;
    let local = if current {
        point_in(props, true)?
    } else {
        frame_point(node, true).await?
    };
    let (x, y) = shown_point(page, node, local, true, dispatch).await?;
    input.move_to(dispatch, x, y).await?;
    let document = page.document();
    input.click(dispatch, x, y, 1, false).await?;
    // The press may take the focus from a field whose change submits the form.
    let pressed_here = page.document() == document && !node.in_child_frame(page);
    // Asked now, so that it listens by the time of the Enter: a page may leave
    // for the choice before the next question. `is_open` answers after it listens.
    let watch = vec![json!(value), json!(POPUP_WATCHED.as_millis())];
    let mut noted = std::pin::pin!(node.call(NEXT_CHOICE, watch));
    let refused = noted.as_mut().now_or_never();
    match is_open(node).await {
        Ok(true) => {}
        Ok(false) if node.call(CONNECTED, vec![]).await? == false => return Ok(Picked::Gone),
        Ok(false) => return Ok(Picked::NotTried),
        Err(error) if pressed_here && document_gone(&error) => return Ok(Picked::Gone),
        Err(error) => return Err(error),
    }
    let keys = async {
        let there = if let Some(route) = route {
            route.follow(input, dispatch).await?
        } else {
            input.popup_keys(dispatch, None, "", steps).await?;
            true
        };
        if there {
            input.popup_enter(dispatch).await?;
        }
        Ok(())
    };
    if let Err(error) = keys.await {
        // The next keys are the caller's own.
        let _ = node.call(CHOICE, vec![]).await;
        return Err(error);
    }
    // Asked without an Enter too: a popup that the page closes picks the option
    // it is on.
    let choice = match node.call(CHOICE, vec![]).await {
        Err(error) if refused.is_none() => match noted.await {
            Ok(choice) if !choice.is_null() => choice,
            _ => return Err(error),
        },
        choice => choice?,
    };
    let choice: Choice = serde_json::from_value(choice)?;
    Ok(if choice.picked || choice.selected == [value] {
        Picked::Taken(choice)
    } else {
        Picked::Missed
    })
}

/// The value format a native `<input type>` accepts, for the error a fill
/// in another format raises.
fn native_format(kind: &str) -> &'static str {
    match kind {
        "date" => " (type=date takes YYYY-MM-DD)",
        "time" => " (type=time takes HH:MM or HH:MM:SS)",
        "datetime-local" => " (type=datetime-local takes YYYY-MM-DDTHH:MM)",
        "month" => " (type=month takes YYYY-MM)",
        "week" => " (type=week takes YYYY-Www)",
        "color" => " (type=color takes #rrggbb)",
        "range" => " (type=range takes a number within its min, max and step)",
        _ => "",
    }
}

/// Whether the control with these properties holds what a fill is to leave.
async fn holds(node: &Node, props: &Value, expected: &Value) -> Result<bool> {
    if props["editor"] == true {
        // Lines "a" and "b" have the `textContent` "ab", but are not "ab".
        return node.editor_shows(props, expected).await;
    }
    Ok(props["value"] == *expected)
}

async fn fill(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    value: &str,
    input_mode: Option<crate::InputMode>,
) -> Result<Verification> {
    let mut props = match &node.prepared {
        Some(props) => props.clone(),
        None => node.properties().await?,
    };
    let (mode, typing) = fill_modes(node, dispatch, &props, value, input_mode);
    let mut step = Value::Null;
    let expected = if props["fillMode"] == "native" {
        let mut normalized = node.normalized(value).await?;
        if normalized.is_object() {
            step = normalized;
            normalized = step["value"].take();
        }
        if normalized.is_null() {
            let kind = props["type"].as_str().unwrap_or_default();
            return Err(Error::coded(
                ErrorCode::InvalidInputValue,
                format!(
                    "value cannot be represented by this native input{}",
                    native_format(kind)
                ),
            ));
        }
        normalized
    } else {
        // Text controls store line breaks as "\n"; typing "\r\n" would insert two.
        json!(crate::util::line_feeds(value))
    };
    if holds(node, &props, &expected).await? {
        // The page may have changed it since.
        props = node.properties().await?;
        if holds(node, &props, &expected).await? {
            // The next key is meant for this field all the same.
            if props["fillMode"] == "native" {
                take_focus(node, dispatch, false, true).await?;
            } else {
                focus_to_append(page, node, input, dispatch, false).await?;
            }
            return Ok(Verification::Noop);
        }
    }
    let boxes = Boxes::new(page, node, value);
    if props["fillMode"] == "native" {
        if !step_to(page, node, input, dispatch, &step).await? {
            mutation(node, dispatch, SET_VALUE, vec![expected.clone()], false).await?;
        }
    } else {
        if may_be_full_box(&props, value) {
            code_boxes::empty(page, node, input, dispatch, value).await?;
        }
        if mode == crate::InputMode::Human {
            if let Err(error) = click_to_focus(page, node, input, dispatch, false).await {
                return untyped(node, dispatch, error).await;
            }
            let empty = props["value"].as_str().is_some_and(str::is_empty);
            if !empty {
                input.select_all(dispatch).await?;
            }
        } else if take_focus_watching(node, dispatch).await? {
            // The page may draw the form anew for the field that lost the focus.
            // Until something is typed, the fill can start over; after that it
            // cannot, as the page may have acted on the text.
            tokio::time::sleep(crate::page::REDRAWS_SOON).await;
        }
        let mut cleared = false;
        if value.is_empty() && props["input"] == true {
            cleared = match clear(page, node, input, dispatch, &props["value"]).await {
                Err(error) => return untyped(node, dispatch, error).await,
                cleared => cleared?,
            };
        }
        let lines = match input_mode {
            _ if props["editor"] != true => false,
            None => value.contains(['\n', '\r', '\t']),
            // Typed code would be indented twice; a person pastes it.
            Some(crate::InputMode::Human) => {
                value.contains(['\n', '\r']) && node.call(INDENTS, vec![]).await? == true
            }
            Some(_) => false,
        };
        if lines {
            fill_lines(page, node, input, dispatch, value).await?;
        } else if !cleared {
            let typed = type_into(&boxes, input, dispatch, value, typing, Tab::Text).await;
            match typed {
                Err(error) if boxes.untouched() => return untyped(node, dispatch, error).await,
                typed => typed?,
            }
        }
    }
    if value.is_empty() && props["editor"] == true {
        clear_editor(page, node, input, dispatch, mode).await?;
    }
    if boxes.followed() {
        return Ok(Verification::Boxes {
            expected: value.to_owned(),
        });
    }
    Ok(refilled(&props, expected, mode))
}

/// Whether the field may be one of a row of boxes for `value` of which some
/// hold a character; only then is it worth asking the page.
fn may_be_full_box(props: &Value, value: &str) -> bool {
    const LONGEST_CODE: usize = 16;
    let narrow = props["rect"][2].as_f64().is_some_and(|width| width <= 80.0);
    let held = props["value"].as_str().map_or(0, str::len);
    props["input"] == true
        && (held == 1 || (held == 0 && narrow))
        && (2..=LONGEST_CODE).contains(&value.chars().count())
}

/// What it means that a fill failed with `error` before it typed a character.
/// The press may have taken the focus from a field for whose change the page
/// draws the whole form anew.
async fn untyped(node: &Node, dispatch: &Dispatch, error: Error) -> Result<Verification> {
    // Without input so far, the action starts over by itself.
    if error.code() == ErrorCode::ActionabilityChanged
        && dispatch.state() != DispatchState::NotSent
        && matches!(node.call(CONNECTED, vec![]).await, Ok(Value::Bool(false)))
    {
        return Ok(Verification::StartOver(error));
    }
    Err(error)
}

/// What a fill of the field with these properties from before leaves to verify.
fn refilled(before: &Value, expected: Value, mode: crate::InputMode) -> Verification {
    if let (Some("text"), Some(old), Some(new)) = (
        before["fillMode"].as_str(),
        before["value"].as_str(),
        expected.as_str(),
    ) {
        // At a person's pace a key selects the old text, well after the focus.
        let quick = mode != crate::InputMode::Human && before["editor"] != true;
        if quick && !old.is_empty() && !new.is_empty() {
            return Verification::Refilled {
                behind: format!("{old}{new}"),
                expected: new.to_owned(),
                mode,
            };
        }
    }
    Verification::Properties {
        field: Evidence::Value,
        expected,
    }
}

/// Replace all that a field holds by typing `text`, as [`fill`] does.
pub(super) async fn retype(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
    mode: crate::InputMode,
) -> Result<()> {
    take_focus(node, dispatch, true, true).await?;
    let boxes = Boxes::new(page, node, text);
    type_into(&boxes, input, dispatch, text, mode, Tab::Text).await
}

/// Set a slider to the value `step` is near and press the key from there; see
/// `normalize_fill.js`. False, with no key pressed, if there is no such step or
/// the slider does not take the focus or that value.
async fn step_to(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    step: &Value,
) -> Result<bool> {
    let Some(key) = step["key"].as_str() else {
        return Ok(false);
    };
    let focused = take_focus(node, dispatch, false, true).await?;
    if !kept_focus(page, node, focused).await? {
        return Ok(false);
    }
    mutation(node, dispatch, SET_VALUE, vec![step["near"].clone()], false).await?;
    let near = node.properties().await?;
    if near["value"] != step["near"] || !kept_focus(page, node, near["focused"].clone()).await? {
        return Ok(false);
    }
    input.key(dispatch, key).await?;
    Ok(true)
}

/// Press Delete on the selected content of an `<input>`, as a person does:
/// an input mask handles the key, and takes text inserted over the selection,
/// even none, as typing. False if the page kept the value `before`.
async fn clear(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    before: &Value,
) -> Result<bool> {
    require_focused_editable(page, node).await?;
    input.key(dispatch, "Delete").await?;
    let value = node.call("function(){return this.value}", vec![]).await;
    Ok(value.map_err(|error| document_replaced(error, "during input"))? != *before)
}

/// Whether Enter in this editor indents the next line, as in `CodeMirror`.
const INDENTS: &str = "function(){return this.classList.contains('cm-content')}";

/// Whether this editor takes line breaks inserted with the text better than an
/// Enter per line. Trix misplaces what comes within a frame of its Enter; at a
/// person's pace nothing does.
const TAKES_LINES: &str =
    "function(){return this.classList.contains('cm-content')||this.localName==='trix-editor'}";

/// Fills an editor whose old content is selected with text of several lines
/// at machine speed. A key per character takes seconds for 200 lines.
async fn fill_lines(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    text: &str,
) -> Result<()> {
    // Code brings its own indentation. CodeMirror takes text as it is, but
    // drops line breaks at its start, where Enter has nothing to indent.
    if node.call(TAKES_LINES, vec![]).await? == true {
        let text = crate::util::line_feeds(text);
        let code = text.trim_start_matches('\n');
        for _ in code.len()..text.len() {
            require_focused_editable(page, node).await?;
            input.key(dispatch, "Enter").await?;
        }
        if !code.is_empty() {
            let bulk = crate::InputMode::Bulk;
            let boxes = Boxes::new(page, node, code);
            type_into(&boxes, input, dispatch, code, bulk, Tab::Text).await?;
        }
        return Ok(());
    }
    input
        .lines(dispatch, text, || require_focused_editable(page, node))
        .await
}

/// How often the content of an editor is deleted before it counts as one that
/// refuses to be empty.
const CLEARS: u8 = 5;

/// Presses Delete in an editor that kept its text: some, Slate among them,
/// ignore the empty insertion that replaces a selection elsewhere. The editor
/// may learn of a selection late, so everything is selected before each press.
async fn clear_editor(
    page: &Page,
    node: &Node,
    input: &mut ActionInput,
    dispatch: &Dispatch,
    mode: crate::InputMode,
) -> Result<()> {
    let empty = json!("");
    for _ in 0..CLEARS {
        let props = node.properties().await?;
        if props["editor"] != true || node.editor_shows(&props, &empty).await? {
            return Ok(());
        }
        if mode == crate::InputMode::Human {
            input.select_all(dispatch).await?;
        } else {
            take_focus(node, dispatch, true, true).await?;
        }
        pause().await;
        require_focused_editable(page, node).await?;
        input.key(dispatch, "Delete").await?;
        pause().await;
    }
    Ok(())
}

async fn upload(node: &Node, dispatch: &Dispatch, files: &[String]) -> Result<Verification> {
    let paths = files.to_vec();
    // Ahead of the look at the input, which the page may replace meanwhile.
    let inspected = tokio::task::spawn_blocking(move || inspect_upload_files(paths))
        .await
        .map_err(|error| {
            Error::transport_io(
                "Upload inspection task failed",
                std::io::Error::other(error),
            )
        })?;
    let mut valid = node.call(ARM_UPLOAD, vec![json!(files.len())]).await?;
    if valid.is_null() {
        // A page that keeps drawing it anew is always ahead of a distant eoka.
        if !dispatch.missed_again() || !takes_files_itself(node).await {
            return Err(actionability_changed("the page replaced the file input"));
        }
        let args = vec![json!(files.len()), json!(true)];
        valid = node.call(ARM_UPLOAD, args).await?;
    }
    if valid != true {
        return Err(Error::coded(
            ErrorCode::UnsupportedInput,
            "target does not accept these files",
        ));
    }
    let (files, expected) = inspected?;
    let sent = dispatch.send(
        &node.session,
        "DOM.setFileInputFiles",
        json!({"objectId":node.object,"files":files}),
        false,
    );
    // Pages empty or replace their input as soon as they have its files, so
    // what it holds now proves less than what it held as they arrived. A page
    // may even leave its document at once, so that is asked ahead of the
    // command: the answer goes out before the page's own handlers run.
    let (arrived, left) = futures_util::future::try_join(
        async { Ok(node.call(ARRIVING_FILES, vec![]).await) },
        async {
            sent.await?;
            Ok::<_, Error>(node.call(RECEIVED_FILES, vec![]).await)
        },
    )
    .await?;
    let mut received = match arrived {
        Ok(files) if !files.is_null() => files,
        _ => left.map_err(|error| document_replaced(error, "after dispatch"))?,
    };
    if let Some(files) = received.get_mut("replaced").map(Value::take) {
        if !takes_files_itself(node).await {
            return Ok(Verification::FilesLost);
        }
        received = files;
    }
    if received == expected {
        return Ok(Verification::Seen(Evidence::Files));
    }
    Ok(Verification::Properties {
        field: Evidence::Files,
        expected,
    })
}

/// Whether the page listens to the file input itself, and so hears of files even
/// if it has put another input in its place. Most frameworks listen to what is
/// around it and do not.
async fn takes_files_itself(node: &Node) -> bool {
    let listeners = async {
        // Seen from eoka's own world, it has none of the page's listeners.
        let id = super::locator::describe(&node.session, &node.object).await?;
        let group = "eoka-upload";
        let page_side = json!({ "backendNodeId": id, "objectGroup": group });
        let resolved: Value = node.session.send("DOM.resolveNode", &page_side).await?;
        let target = json!({ "objectId": resolved["object"]["objectId"] });
        let session = &node.session;
        let found: Value = session
            .send("DOMDebugger.getEventListeners", &target)
            .await?;
        let group = json!({ "objectGroup": group });
        let _: Value = session.send("Runtime.releaseObjectGroup", &group).await?;
        Ok::<_, Error>(found)
    };
    listeners.await.is_ok_and(|found| {
        found["listeners"].as_array().is_some_and(|all| {
            all.iter()
                .any(|one| one["type"] == "change" || one["type"] == "input")
        })
    })
}

/// Makes upload paths absolute (regular UTF-8 files only) and returns them with
/// the `{name, size}` list the input's `files` must report afterwards. A link
/// keeps its own name, as in a file picker: what it leads to may have another.
fn inspect_upload_files(paths: Vec<String>) -> Result<(Vec<String>, Value)> {
    let mut paths_out = Vec::new();
    let mut evidence = Vec::new();
    let not_utf8 = || Error::invalid_argument("upload path is not UTF-8");
    for path in paths {
        let metadata = std::fs::metadata(&path)?;
        if !metadata.is_file() {
            return Err(Error::invalid_argument("upload requires regular files"));
        }
        let path = Path::new(&path);
        let mut absolute = std::fs::canonicalize(match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        })?;
        absolute.push(path.file_name().ok_or_else(not_utf8)?);
        let path = absolute
            .into_os_string()
            .into_string()
            .map_err(|_| not_utf8())?;
        // A component of a UTF-8 path is UTF-8 too.
        let name = Path::new(&path)
            .file_name()
            .ok_or_else(not_utf8)?
            .to_string_lossy();
        evidence.push(json!({"name":name,"size":metadata.len()}));
        paths_out.push(path);
    }
    Ok((paths_out, json!(evidence)))
}

/// Between retries of a check that has no event to wait for.
pub(super) const PAUSE: Duration = Duration::from_millis(25);

/// How often a missing target's document is checked again while it loads.
const LOADING_RECHECK: Duration = Duration::from_millis(500);

/// How long an action looks for a control or usual text element before it takes
/// another element that holds the text.
const UNUSUAL_SETTLES: Duration = Duration::from_millis(500);

/// The error for a target that has matched nothing for `grace`, naming the
/// locator and elements that resemble it; `None` while the document is still
/// loading, when the target may yet appear.
async fn give_up(page: &Page, target: &LocatorSpec, grace: Duration) -> Result<Option<Error>> {
    let miss = match super::locator::miss(page, target).await {
        Ok(miss) => miss,
        // The document changed under the check: keep waiting in the new one.
        Err(error) if document_gone(&error) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if !miss.loaded {
        return Ok(None);
    }
    Ok(Some(Error::coded(
        ErrorCode::TargetUnavailable,
        missing_message(target, grace, &miss),
    )))
}

/// "`target` matched nothing after 5s; similar: …".
fn missing_message(target: &LocatorSpec, grace: Duration, miss: &Miss) -> String {
    let waited = grace.as_millis();
    let waited = if waited % 1000 == 0 {
        format!("{}s", waited / 1000)
    } else {
        format!("{waited}ms")
    };
    let mut message = format!("{target} matched nothing after {waited}");
    if let LocatorQuery::Text { text, .. } = &target.query {
        if text.starts_with(['#', '.', '[']) {
            message.push_str("; for a CSS selector write css:");
            message.push_str(text);
        }
    }
    if miss.choice {
        message.push_str("; it is a choice of a drop-down: select it there");
    }
    if !miss.similar.is_empty() {
        message.push_str("; similar: ");
        message.push_str(&miss.similar.join(", "));
    }
    message
}

pub(super) async fn pause() {
    tokio::time::sleep(PAUSE).await;
}

async fn pause_for(dispatch: &Dispatch, context: &'static str) {
    dispatch.note(context);
    pause().await;
}

/// A target whose document went away under the action (its own input
/// navigated the page, say) is stale: report that, not Chrome's lost-context
/// error.
pub(super) fn document_replaced(error: Error, when: &str) -> Error {
    if document_gone(&error) {
        Error::coded(
            ErrorCode::TargetStale,
            format!("the target's document was replaced {when}"),
        )
    } else {
        error
    }
}

/// Stops the tab's loading when dropped while armed. Until `Page.navigate`
/// answers, Chrome holds the page's renderer-side commands, so a navigation
/// abandoned by its deadline or caller is stopped rather than left holding
/// the tab until its server answers. One waiting on a `beforeunload` dialog
/// is left for the dialog's answer to decide.
struct StopUnfinished(Option<crate::cdp::Session>);

impl Drop for StopUnfinished {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            if session
                .transport()
                .dialog(session.session_id().as_str())
                .is_some()
            {
                return;
            }
            // Straight to the transport: commands of the session wait until a
            // navigation's own headers are cleared, and Chrome clears them
            // only once this navigation has stopped.
            crate::util::spawn_started(async move {
                let stopped = session
                    .transport()
                    .send_to_session_str::<_, Value>(
                        session.session_id().as_str(),
                        "Page.stopLoading",
                        &json!({}),
                    )
                    .await;
                if let Err(error) = stopped {
                    tracing::debug!("stopping an abandoned navigation failed: {error}");
                }
            });
        }
    }
}

async fn navigate(page: &Page, dispatch: &Dispatch, params: Value) -> Result<Verification> {
    dispatch.note("navigation");
    crate::page::memory::make_room(page.session());
    let mut unfinished = StopUnfinished(Some(page.session().clone()));
    let result = dispatch
        .send(page.session(), "Page.navigate", params, false)
        .await;
    unfinished.0 = None;
    let result = result?;
    let is_download = result["isDownload"] == true;
    if let NavigationStart::NoCommit { download } =
        classify_navigation(is_download, result["errorText"].as_str())?
    {
        return Ok(Verification::NavigationAborted { download });
    }
    Ok(Verification::Navigation {
        loader: result["loaderId"].as_str().map(str::to_owned),
        step: None,
    })
}

async fn navigate_history(page: &Page, dispatch: &Dispatch, offset: i32) -> Result<Verification> {
    let history = history(page).await?;
    let (entries, index) = entry_ids(&history)?;
    let entry = isize::try_from(offset)
        .ok()
        .and_then(|offset| entries.get(index.checked_add_signed(offset)?));
    // Nothing to navigate to: fail before dispatch rather than claim success.
    let (Some(&from), Some(&to)) = (entries.get(index), entry) else {
        return Err(Error::coded(
            ErrorCode::HistoryUnavailable,
            format!("no history entry at offset {offset}"),
        ));
    };
    dispatch
        .send(
            page.session(),
            "Page.navigateToHistoryEntry",
            json!({"entryId":to}),
            false,
        )
        .await?;
    Ok(Verification::Navigation {
        loader: None,
        step: Some(HistoryStep { from, to }),
    })
}

/// The tab's history. Chrome refuses to tell for the moment in which a new
/// document replaces the page's.
async fn history(page: &Page) -> Result<Value> {
    loop {
        let history = page
            .session()
            .send("Page.getNavigationHistory", &json!({}))
            .await;
        match history {
            Err(error) if between_documents(&error) => pause().await,
            history => return history,
        }
    }
}

/// The ids of the tab's history entries, and the index of the one that the tab
/// shows or is on its way to.
fn entry_ids(history: &Value) -> Result<(Vec<i64>, usize)> {
    let entries = history["entries"].as_array().into_iter().flatten();
    let index = history["currentIndex"].as_u64().map(usize::try_from);
    let Some(Ok(index)) = index else {
        return Err(Error::cdp_msg("Invalid history index"));
    };
    Ok((
        entries.filter_map(|entry| entry["id"].as_i64()).collect(),
        index,
    ))
}

/// A step through the tab's history, by entry ids.
#[derive(Clone, Copy)]
pub(super) struct HistoryStep {
    from: i64,
    to: i64,
}

impl HistoryStep {
    /// Whether the tab is at the entry it goes to, or has been: see [`Self::done_in`].
    pub(super) async fn is_done(self, page: &Page) -> Result<bool> {
        let (entries, index) = entry_ids(&history(page).await?)?;
        Ok(self.done_in(&entries, index))
    }

    /// What loads at the entry, such as an iframe that redirects, may have added
    /// others behind it by now. One that the page added before it went is behind
    /// the entry it left.
    fn done_in(self, entries: &[i64], index: usize) -> bool {
        entries
            .iter()
            .take(index + 1)
            .rev()
            .take_while(|&&id| id != self.from)
            .any(|&id| id == self.to)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        inspect_upload_files, missing_message, normalized_values, retryable_preparation, Miss,
    };
    use crate::{Action, Error, ErrorCode, LocatorQuery, LocatorSpec};
    use serde_json::json;

    #[test]
    fn missing_message_names_the_locator_and_similar_ones() {
        let spec: LocatorSpec = "placeholder:Search".parse().unwrap();
        let miss = |similar: &[&str], choice| Miss {
            loaded: true,
            similar: similar.iter().map(ToString::to_string).collect(),
            choice,
        };
        assert_eq!(
            missing_message(
                &spec,
                std::time::Duration::from_secs(5),
                &miss(&["placeholder:Search products"], false)
            ),
            "placeholder:Search matched nothing after 5s; similar: placeholder:Search products"
        );
        let spec = LocatorSpec::text("#go");
        assert_eq!(
            missing_message(
                &spec,
                std::time::Duration::from_millis(1500),
                &miss(&[], false)
            ),
            "text:#go matched nothing after 1500ms; for a CSS selector write css:#go"
        );
        assert_eq!(
            missing_message(
                &LocatorSpec::text("Rome"),
                std::time::Duration::from_secs(5),
                &miss(&[], true)
            ),
            "text:Rome matched nothing after 5s; it is a choice of a drop-down: select it there"
        );
    }

    #[test]
    fn normalized_values_sort_and_drop_duplicates() {
        let values = ["b", "a", "b", "", "a"].map(String::from);
        assert_eq!(normalized_values(&values), ["", "a", "b"]);
        assert!(normalized_values(&[]).is_empty());
    }

    fn focus(query: LocatorQuery) -> Action {
        Action::Focus {
            target: LocatorSpec::new(query),
        }
    }

    #[test]
    fn only_unpinned_targets_retry_lost_context_or_changed_actionability() {
        let css = focus(LocatorQuery::Css {
            selector: "a".into(),
        });
        let changed = || Error::coded(ErrorCode::ActionabilityChanged, "x");
        let lost = |method| Error::cdp(method, -32000, "Execution context was destroyed.");
        let gone = Error::cdp(
            "DOM.resolveNode",
            -32000,
            "Could not find node with given id",
        );
        assert!(retryable_preparation(&css, &changed()));
        assert!(retryable_preparation(&css, &lost("Runtime.evaluate")));
        assert!(retryable_preparation(&css, &lost("Runtime.callFunctionOn")));
        assert!(retryable_preparation(&css, &gone));
        // Another method, another code, or an unclassified message.
        assert!(!retryable_preparation(&css, &lost("DOM.getBoxModel")));
        assert!(!retryable_preparation(
            &css,
            &Error::cdp(
                "Runtime.evaluate",
                -32001,
                "Execution context was destroyed."
            )
        ));
        assert!(!retryable_preparation(
            &css,
            &Error::cdp(
                "Runtime.evaluate",
                -32000,
                "Object reference chain is too long"
            )
        ));
        assert!(!retryable_preparation(&css, &Error::timeout("x")));
        // An action error, which carries a receipt, is never retried.
        let receipt = {
            let mut receipt = crate::ActionReceipt::new(crate::ActionKind::Focus, "t");
            receipt.dispatch = crate::DispatchState::NotSent;
            receipt
        };
        assert!(!retryable_preparation(
            &css,
            &Error::action(ErrorCode::ActionabilityChanged, receipt, changed())
        ));
        // Pinned targets are never retargeted, and targetless actions have
        // nothing to prepare.
        for pinned in [
            LocatorQuery::Node { id: 1.into() },
            LocatorQuery::BackendNode { id: 1.into() },
        ] {
            assert!(!retryable_preparation(&focus(pinned), &changed()));
        }
        assert!(!retryable_preparation(&Action::reload(), &changed()));
    }

    #[test]
    fn upload_inspection_canonicalizes_regular_files_only() {
        let directory =
            std::env::temp_dir().join(format!("eoka-upload-{:016x}", fastrand::u64(..)));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("a.txt");
        std::fs::write(&path, b"abc").unwrap();
        let canonical = std::fs::canonicalize(&path).unwrap();

        let (paths, evidence) = inspect_upload_files(vec![path.to_str().unwrap().into()]).unwrap();
        assert_eq!(paths, [canonical.to_str().unwrap()]);
        assert_eq!(evidence, json!([{"name": "a.txt", "size": 3}]));

        #[cfg(unix)]
        {
            let link = directory.join("photo.png");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let (paths, evidence) =
                inspect_upload_files(vec![link.to_str().unwrap().into()]).unwrap();
            assert_eq!(
                paths,
                [canonical.with_file_name("photo.png").to_str().unwrap()]
            );
            assert_eq!(evidence, json!([{"name": "photo.png", "size": 3}]));
        }

        let error = inspect_upload_files(vec![directory.to_str().unwrap().into()]).unwrap_err();
        assert!(error.to_string().contains("upload requires regular files"));
        assert!(
            inspect_upload_files(vec![directory.join("missing").to_str().unwrap().into()]).is_err()
        );

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[tokio::test]
    async fn history_waits_out_the_moment_between_two_documents() {
        use crate::cdp::{test_peer, Connection};
        use std::{sync::Arc, time::Duration};
        let (transport, mut peer) = test_peer::connect(None, Duration::from_secs(5), true).await;
        let connection = Connection::new(transport);
        let attach = connection.attach_to_target("tab");
        let answer = async {
            let command = test_peer::next_command(&mut peer).await;
            let reply = json!({"id": command["id"], "result": {"sessionId": "tab-session"}});
            test_peer::send_json(&mut peer, reply).await;
        };
        let (session, ()) = tokio::join!(attach, answer);
        let page = crate::Page::new(session.unwrap(), Arc::default());
        let answers = async {
            let refused = json!({"code": -32000, "message": "Not attached to an active page"});
            let command = test_peer::next_command(&mut peer).await;
            let reply = json!({"id": command["id"], "error": refused});
            test_peer::send_json(&mut peer, reply).await;
            let command = test_peer::next_command(&mut peer).await;
            assert_eq!(command["method"], "Page.getNavigationHistory");
            let history = json!({"currentIndex": 1, "entries": [{"id": 4}, {"id": 7}]});
            let reply = json!({"id": command["id"], "result": history});
            test_peer::send_json(&mut peer, reply).await;
        };
        let step = super::HistoryStep { from: 4, to: 7 };
        let (done, ()) = tokio::join!(step.is_done(&page), answers);
        assert!(done.unwrap());
    }

    #[test]
    fn a_history_step_is_done_once_the_tab_was_at_its_entry() {
        let back = super::HistoryStep { from: 5, to: 4 };
        assert!(back.done_in(&[3, 4, 5], 1));
        // An iframe there went on, which dropped the entry left.
        assert!(back.done_in(&[3, 4, 6], 2));
        assert!(back.done_in(&[3, 4, 6, 7], 3));
        // The page has not gone yet, and may have added an entry of its own.
        assert!(!back.done_in(&[3, 4, 5], 2));
        assert!(!back.done_in(&[3, 4, 5, 6], 3));
        let forward = super::HistoryStep { from: 4, to: 5 };
        assert!(forward.done_in(&[4, 5], 1));
        assert!(forward.done_in(&[4, 5, 6], 2));
        assert!(!forward.done_in(&[4, 5], 0));
        assert!(!forward.done_in(&[4, 6], 1));
    }
}
