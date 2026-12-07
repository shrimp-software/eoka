use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::Result;

mod shorthand;

/// A query evaluated afresh immediately before an action.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LocatorQuery {
    /// Resolve a pinned frontend node from an Element handle.
    Node {
        /// Chrome DOM node identifier for the original document.
        id: i32,
    },
    /// Match a CSS selector.
    Css {
        /// CSS selector evaluated when the action runs.
        selector: String,
    },
    /// Match element text.
    Text {
        /// Text to match or insert.
        text: String,
        #[serde(default)]
        /// Require an exact, trimmed text match.
        exact: bool,
    },
    /// Match an exact placeholder attribute.
    Placeholder {
        /// Text to match or insert.
        text: String,
    },
    /// Match an ARIA role, explicit or implicit (a `<button>` is a button),
    /// among elements exposed to assistive technology.
    Role {
        /// ARIA role to match, such as `button`, `link` or `textbox`.
        role: String,
        #[serde(default)]
        /// Accessible name to match, case-insensitively as a substring unless `exact`.
        name: Option<String>,
        #[serde(default)]
        /// Require the whole accessible name, with case.
        exact: bool,
    },
    /// Match a form control by its `<label>`, `aria-label` or `aria-labelledby` text.
    Label {
        /// Label text to match, case-insensitively as a substring unless `exact`.
        text: String,
        #[serde(default)]
        /// Require the whole label text, with case.
        exact: bool,
    },
    /// Resolve a pinned node without retargeting a replacement.
    BackendNode {
        /// Pinned Chrome backend node identifier.
        id: i64,
    },
}

/// A serializable locator. Frame identifiers and backend nodes are pinned identities.
///
/// It deserializes from its object form or from the one-line form that
/// [`str::parse`] reads (`css:#id`, `text:Save`, `role:button:Save`,
/// `label:Email`, `placeholder:Search`, `id:login`), and always serializes
/// as the object. `Display` writes the one-line form.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(try_from = "shorthand::LocatorInput")]
#[non_exhaustive]
pub struct LocatorSpec {
    /// Query used to resolve the target.
    pub query: LocatorQuery,
    #[serde(default)]
    /// Pinned frame identifier, or the main frame when absent.
    pub frame_id: Option<String>,
    #[serde(default)]
    /// Explicit zero-based match index; absence requires a unique match.
    pub index: Option<usize>,
}

impl LocatorSpec {
    /// Create a strict CSS locator specification.
    pub fn css(selector: impl Into<String>) -> Self {
        Self {
            query: LocatorQuery::Css {
                selector: selector.into(),
            },
            frame_id: None,
            index: None,
        }
    }

    /// Create a strict text locator specification.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            query: LocatorQuery::Text {
                text: text.into(),
                exact: false,
            },
            frame_id: None,
            index: None,
        }
    }

    /// Create a strict ARIA role locator specification, any accessible name.
    pub fn role(role: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Role {
            role: role.into(),
            name: None,
            exact: false,
        })
    }

    /// Create a strict ARIA role locator whose accessible name contains
    /// `name`, case-insensitively.
    pub fn role_named(role: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Role {
            role: role.into(),
            name: Some(name.into()),
            exact: false,
        })
    }

    /// Create a strict label locator specification (case-insensitive substring).
    pub fn label(text: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Label {
            text: text.into(),
            exact: false,
        })
    }

    /// Create a strict locator specification for `query` in the main frame.
    pub fn new(query: LocatorQuery) -> Self {
        Self {
            query,
            frame_id: None,
            index: None,
        }
    }

    /// Resolve in the frame `frame_id` instead of the main frame.
    #[must_use]
    pub fn in_frame(mut self, frame_id: impl Into<String>) -> Self {
        self.frame_id = Some(frame_id.into());
        self
    }

    /// Take the zero-based `index`th match instead of requiring a unique one.
    #[must_use]
    pub fn nth(mut self, index: usize) -> Self {
        self.index = Some(index);
        self
    }
}

/// An observable completion condition. Values are not copied into receipts, and
/// `Debug` prints only the kind.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Expectation {
    /// Wait for the document to be interactive or complete, without claiming application readiness.
    DocumentReady,
    /// Require every supplied condition in the same observation pass.
    All {
        /// Conditions that must all hold.
        conditions: Vec<Expectation>,
    },
    /// Wait for a visible control to become enabled or disabled.
    Enabled {
        /// Control to inspect.
        target: LocatorSpec,
        /// Required enabled state.
        enabled: bool,
    },
    /// Observe a new native download originating from this page.
    DownloadStarted,
    /// Wait for a target to hold focus.
    Focused {
        /// Target that must receive focus.
        target: LocatorSpec,
    },
    /// Wait for the page URL.
    Url {
        /// Expected or requested value.
        value: String,
        #[serde(default)]
        /// Accept a substring instead of an exact match.
        contains: bool,
    },
    /// Wait for a rendered target.
    Visible {
        /// Locator resolved at execution time.
        target: LocatorSpec,
    },
    /// Wait for a target to disappear or stop rendering.
    Hidden {
        /// Locator resolved at execution time.
        target: LocatorSpec,
    },
    /// Match element text.
    Text {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Expected or requested value.
        value: String,
        #[serde(default)]
        /// Accept a substring instead of an exact match.
        contains: bool,
    },
    /// Wait for a form value.
    Value {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Expected or requested value.
        value: String,
    },
    /// Wait for a checked state.
    Checked {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Expected checked state.
        checked: bool,
    },
    /// Wait for selected option values.
    Selected {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Requested option values.
        values: Vec<String>,
    },
}

impl std::fmt::Debug for Expectation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Expectation")
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Action")
            .field("kind", &self.kind())
            .field("target", &self.target())
            .finish_non_exhaustive()
    }
}

impl Expectation {
    /// Return the stable kind name without sensitive values.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::DocumentReady => "document_ready",
            Self::All { .. } => "all",
            Self::Enabled { .. } => "enabled",
            Self::DownloadStarted => "download_started",
            Self::Focused { .. } => "focused",
            Self::Url { .. } => "url",
            Self::Visible { .. } => "visible",
            Self::Hidden { .. } => "hidden",
            Self::Text { .. } => "text",
            Self::Value { .. } => "value",
            Self::Checked { .. } => "checked",
            Self::Selected { .. } => "selected",
        }
    }
}

/// Text event delivery, independent of pointer pacing.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InputMode {
    /// Deliver one native input event per Unicode scalar.
    #[default]
    Sequential,
    /// Insert the whole string in one native input event.
    Bulk,
    /// Type like a person: a `keydown`/`keyup` pair per character (US layout
    /// codes where one exists) at irregular intervals averaging about 240ms,
    /// so text past roughly 100 characters needs more than the 30s default
    /// `timeout_ms`.
    Human,
}

/// Which page may satisfy an action's completion expectation.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Destination {
    /// Only the originating page.
    Current,
    /// A new page with the originating page as its opener.
    NewTab,
    /// The originating page or one uniquely matching new child page.
    #[default]
    CurrentOrNew,
}

/// Native input or document action to perform once. `Debug` prints only the kind
/// and target, because values and headers can hold secrets.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
    /// Navigate by a relative history offset; zero reloads the current document.
    History {
        /// Signed history offset.
        delta: i32,
    },
    /// Select one option by value, falling back to an exact visible label.
    SelectOption {
        /// Select control resolved at execution time.
        target: LocatorSpec,
        /// Preferred value or exact option label.
        value: String,
    },
    /// Navigate with temporary headers, restoring empty headers even on cancellation.
    NavigateWithHeaders {
        /// Destination URL.
        url: String,
        /// Temporary request headers; omitted from receipts.
        headers: std::collections::HashMap<String, String>,
    },
    /// Drag an actionable target by a viewport offset.
    Drag {
        /// Target at which to begin the drag.
        target: LocatorSpec,
        /// Horizontal offset in CSS pixels.
        dx: f64,
        /// Vertical offset in CSS pixels.
        dy: f64,
    },
    /// Insert text into the currently focused control.
    InsertText {
        /// Text to insert.
        text: String,
    },
    /// Select an option by its exact visible label.
    SelectText {
        /// Select control to resolve.
        target: LocatorSpec,
        /// Visible label of the option.
        text: String,
    },
    /// Click an actionable target once.
    Click {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        #[serde(default)]
        /// Use paced native input.
        human: bool,
        #[serde(default)]
        /// Dispatch a native double click.
        double: bool,
    },
    /// Replace a form value and verify it.
    Fill {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Expected or requested value.
        value: String,
        #[serde(default)]
        /// Choose sequential or bulk native text delivery.
        input_mode: InputMode,
    },
    /// Insert text into a target and verify an explicit condition.
    Type {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Text to match or insert.
        text: String,
        #[serde(default)]
        /// Choose sequential or bulk native text delivery.
        input_mode: InputMode,
    },
    /// Select options and verify their values.
    Select {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Requested option values.
        values: Vec<String>,
    },
    /// Set file inputs and verify file names and sizes.
    Upload {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Local file paths to upload.
        files: Vec<String>,
    },
    /// Send a key combination and verify an explicit condition.
    PressKey {
        /// Key or modifier combination, such as Ctrl+Enter.
        key: String,
    },
    /// Focus a target and press Enter.
    Submit {
        /// Locator resolved at execution time.
        target: LocatorSpec,
    },
    /// Move the pointer to a target and verify hover.
    Hover {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        #[serde(default)]
        /// Use paced native input.
        human: bool,
    },
    /// Focus a target and verify focus.
    Focus {
        /// Locator resolved at execution time.
        target: LocatorSpec,
    },
    /// Scroll a target into the viewport.
    ScrollIntoView {
        /// Locator resolved at execution time.
        target: LocatorSpec,
    },
    /// Navigate and verify a document commit.
    Navigate {
        /// Destination URL.
        url: String,
        #[serde(default)]
        /// Optional navigation referrer.
        referrer: Option<String>,
    },
    /// Reload and verify a document commit.
    Reload,
    /// Navigate to the previous history entry.
    Back,
    /// Navigate to the next history entry.
    Forward,
}

impl Action {
    /// Return the stable kind name without sensitive values.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Drag { .. } => "drag",
            Self::InsertText { .. } => "insert_text",
            Self::SelectText { .. } => "select_text",
            Self::SelectOption { .. } => "select_option",
            Self::Click { double: true, .. } => "double_click",
            Self::Click { .. } => "click",
            Self::Fill { .. } => "fill",
            Self::Type { .. } => "type",
            Self::Select { .. } => "select",
            Self::Upload { .. } => "upload",
            Self::PressKey { .. } => "press_key",
            Self::Submit { .. } => "submit",
            Self::Hover { .. } => "hover",
            Self::Focus { .. } => "focus",
            Self::ScrollIntoView { .. } => "scroll_into_view",
            Self::Navigate { .. } | Self::NavigateWithHeaders { .. } => "navigate",
            Self::Reload => "reload",
            Self::History { .. } => "history",
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }

    /// Return the action target, if any.
    pub fn target(&self) -> Option<&LocatorSpec> {
        match self {
            Self::Drag { target, .. }
            | Self::SelectText { target, .. }
            | Self::SelectOption { target, .. }
            | Self::Click { target, .. }
            | Self::Fill { target, .. }
            | Self::Type { target, .. }
            | Self::Select { target, .. }
            | Self::Upload { target, .. }
            | Self::Submit { target }
            | Self::Hover { target, .. }
            | Self::Focus { target }
            | Self::ScrollIntoView { target } => Some(target),
            _ => None,
        }
    }

    /// Whether this action navigates the page, which also recovers a crashed one.
    pub(crate) fn is_navigation(&self) -> bool {
        matches!(
            self,
            Self::Navigate { .. }
                | Self::NavigateWithHeaders { .. }
                | Self::Reload
                | Self::Back
                | Self::Forward
                | Self::History { .. }
        )
    }

    /// Whether this action requires caller-supplied completion evidence.
    pub fn requires_expectation(&self) -> bool {
        matches!(
            self,
            Self::Click { .. }
                | Self::Type { .. }
                | Self::PressKey { .. }
                | Self::Submit { .. }
                | Self::Drag { .. }
                | Self::InsertText { .. }
        )
    }
}

/// Persist dispatch intent before allowing any potentially mutating command.
/// Implementations must return an error when intent cannot be made durable.
pub trait DispatchObserver: Send + Sync {
    /// Persist intent before a command can execute; preparation is tracked
    /// separately. Called before every primary command, and once per action
    /// before its first preparation command (a human move sends many).
    fn before_dispatch(
        &self,
        preparation: bool,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>;
}

/// One deadline includes queueing, preparation, dispatch and verification.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActionOptions {
    /// Scope of the completion expectation. Does not change the input target.
    #[serde(default)]
    pub destination: Destination,
    /// Wait for target actionability; false fails at once, without sending input, when the target is missing or not actionable.
    #[serde(default = "wait_for_target")]
    pub wait_for_target: bool,
    #[serde(default = "default_timeout")]
    // Plain text on one line: this doc is also the JSON schema description,
    // where a line break would show up as a literal newline.
    /// Total action deadline in milliseconds, including queueing, from 1 to 86400000 (24 hours).
    pub timeout_ms: u64,
    #[serde(
        default = "default_missing_target",
        skip_serializing_if = "is_default_missing_target"
    )]
    /// How long to wait, in milliseconds, for a target that matches nothing before failing with `target_unavailable`; the wait restarts on navigation and lasts while the document is still loading (default 5000). Present but hidden or disabled targets wait out `timeout_ms`.
    pub missing_target_ms: u64,
    #[serde(default)]
    /// Completion condition; required for actions without an intrinsic result.
    pub expect: Option<Expectation>,
    #[serde(skip)]
    /// Optional durable intent hook, invoked before mutation.
    pub observer: Option<Arc<dyn DispatchObserver>>,
}

/// Settings shared by every action started from one page handle.
///
/// Deliberately has no expectation: an expectation describes one operation, so
/// set it per call with [`ActionCall::expecting`](crate::ActionCall::expecting).
#[derive(Clone)]
pub struct ActionDefaults {
    /// Wait for target actionability; false fails at once when the target is
    /// missing or not actionable, without sending input.
    pub wait_for_target: bool,
    /// Total action deadline, including queueing (default 30s). It must be
    /// between 1ms and 24h; a sub-millisecond remainder rounds up to a whole
    /// millisecond.
    pub timeout: Duration,
    /// Optional durable intent hook, invoked before mutation.
    pub observer: Option<Arc<dyn DispatchObserver>>,
}

impl Default for ActionDefaults {
    fn default() -> Self {
        let ActionOptions {
            wait_for_target,
            timeout_ms,
            observer,
            ..
        } = ActionOptions::default();
        Self {
            wait_for_target,
            timeout: Duration::from_millis(timeout_ms),
            observer,
        }
    }
}

impl std::fmt::Debug for ActionDefaults {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionDefaults")
            .field("wait_for_target", &self.wait_for_target)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl ActionDefaults {
    pub(crate) fn options(&self) -> ActionOptions {
        ActionOptions {
            destination: Destination::default(),
            wait_for_target: self.wait_for_target,
            timeout_ms: duration_to_ms(self.timeout),
            missing_target_ms: default_missing_target(),
            expect: None,
            observer: self.observer.clone(),
        }
    }
}

fn wait_for_target() -> bool {
    true
}

/// Longest accepted action deadline: 24 hours, in the milliseconds of the
/// serialized [`ActionOptions::timeout_ms`]. `Duration` timeouts are checked
/// against it after rounding up to whole milliseconds.
pub const MAX_ACTION_TIMEOUT_MS: u64 = 86_400_000;

/// Whole milliseconds for an action deadline, rounding a sub-millisecond
/// remainder up so that only a zero duration becomes zero, and saturating so
/// that an oversized duration still fails the range check.
pub(crate) fn duration_to_ms(duration: Duration) -> u64 {
    let ms = duration.as_millis() + u128::from(duration.subsec_nanos() % 1_000_000 != 0);
    u64::try_from(ms).unwrap_or(u64::MAX)
}

fn default_timeout() -> u64 {
    30_000
}

fn default_missing_target() -> u64 {
    5_000
}

/// Left out of serialized options at its default, so options serialized
/// before the field existed (and the keys derived from them) stay the same.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_default_missing_target(value: &u64) -> bool {
    *value == default_missing_target()
}

impl Default for ActionOptions {
    fn default() -> Self {
        Self {
            destination: Destination::default(),
            wait_for_target: wait_for_target(),
            timeout_ms: default_timeout(),
            missing_target_ms: default_missing_target(),
            expect: None,
            observer: None,
        }
    }
}

impl ActionOptions {
    /// Create default options with an explicit completion condition.
    pub fn expecting(expect: Expectation) -> Self {
        Self {
            expect: Some(expect),
            ..Self::default()
        }
    }

    /// Set the total deadline in milliseconds (1 to 86400000).
    #[must_use]
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// Set how long a target that matches nothing is waited for, in
    /// milliseconds (default 5000), before the action fails with
    /// `target_unavailable`. Raise it for elements that appear late; the
    /// action deadline still bounds it.
    #[must_use]
    pub fn with_missing_target_ms(mut self, missing_target_ms: u64) -> Self {
        self.missing_target_ms = missing_target_ms;
        self
    }

    /// Set where the expectation may be observed.
    #[must_use]
    pub fn with_destination(mut self, destination: Destination) -> Self {
        self.destination = destination;
        self
    }

    /// Wait for target actionability (the default), or fail at once.
    #[must_use]
    pub fn with_wait_for_target(mut self, wait_for_target: bool) -> Self {
        self.wait_for_target = wait_for_target;
        self
    }

    /// Set the completion condition.
    #[must_use]
    pub fn with_expect(mut self, expect: Option<Expectation>) -> Self {
        self.expect = expect;
        self
    }

    /// Set the durable intent hook, invoked before mutation.
    #[must_use]
    pub fn with_observer(mut self, observer: Arc<dyn DispatchObserver>) -> Self {
        self.observer = Some(observer);
        self
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Whether completion is proven, uncertain, or undispatched.
#[non_exhaustive]
pub enum ActionOutcome {
    /// No primary command was sent; preparation may have occurred.
    NotDispatched,
    /// A primary command may have run without verified completion.
    OutcomeUnknown,
    /// The requested completion condition was observed.
    VerifiedComplete,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Transport evidence for the primary action commands.
#[non_exhaustive]
pub enum DispatchState {
    /// No primary command reached transport dispatch.
    NotSent,
    /// Dispatch began but at least one acknowledgment is missing.
    MayHaveBeenSent,
    /// Every sent primary command was acknowledged by Chrome.
    Acknowledged,
}

/// Evidence about an action, deliberately excluding input values and page text.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActionReceipt {
    /// Page that satisfied the completion expectation, if known.
    #[serde(default)]
    pub destination_target_id: Option<String>,
    /// Unix time at admission, in milliseconds.
    pub started_at_ms: u64,
    /// Unix time when this receipt was produced, in milliseconds.
    pub finished_at_ms: u64,
    /// Native GUID observed for a download expectation.
    pub download_guid: Option<String>,
    /// Action kind, without submitted values.
    pub action: String,
    /// Chrome target identifier.
    pub target_id: String,
    /// Conservative classification of the result.
    pub outcome: ActionOutcome,
    /// Evidence about primary command dispatch.
    pub dispatch: DispatchState,
    /// Whether focus, scrolling, or other preparatory input may have run.
    pub preparation_may_have_executed: bool,
    /// Kind of completion evidence observed, without sensitive values.
    pub verification: Option<String>,
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
    /// Whether the intrinsic result required no mutation.
    pub already_satisfied: bool,
    /// Whether input release is continuing after return.
    pub cleanup_pending: bool,
    /// What a click without an expectation visibly did in a short window
    /// after dispatch: `navigation`, `new_tab`, `download`, `form_submit`,
    /// `same_document_navigation`, `value_change`, `dom_change` or `none`.
    /// A hint for exploration, never proof of completion; absent otherwise.
    #[serde(default)]
    pub effect: Option<String>,
}

impl ActionReceipt {
    /// A receipt for `action` on the page `target_id` that has not dispatched
    /// anything yet; callers fill in the rest.
    pub fn new(action: impl Into<String>, target_id: impl Into<String>) -> Self {
        Self {
            destination_target_id: None,
            started_at_ms: 0,
            finished_at_ms: 0,
            download_guid: None,
            action: action.into(),
            target_id: target_id.into(),
            outcome: ActionOutcome::NotDispatched,
            dispatch: DispatchState::NotSent,
            preparation_may_have_executed: false,
            verification: None,
            elapsed_ms: 0,
            already_satisfied: false,
            cleanup_pending: false,
            effect: None,
        }
    }
}

impl std::fmt::Debug for ActionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionOptions")
            .field("timeout_ms", &self.timeout_ms)
            .field("missing_target_ms", &self.missing_target_ms)
            .field("expect", &self.expect.as_ref().map(Expectation::kind))
            .finish_non_exhaustive()
    }
}

/// Shorthand constructors for the page, element and locator wrappers.
impl Action {
    pub(crate) fn click(target: LocatorSpec, human: bool) -> Self {
        Self::Click {
            target,
            human,
            double: false,
        }
    }

    pub(crate) fn hover(target: LocatorSpec) -> Self {
        Self::Hover {
            target,
            human: false,
        }
    }

    pub(crate) fn type_text(target: LocatorSpec, text: &str) -> Self {
        Self::Type {
            target,
            text: text.into(),
            input_mode: InputMode::default(),
        }
    }

    pub(crate) fn fill(target: LocatorSpec, value: &str) -> Self {
        Self::Fill {
            target,
            value: value.into(),
            input_mode: InputMode::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_target_ms_is_serialized_only_when_changed() {
        let defaults = serde_json::to_value(ActionOptions::default()).unwrap();
        assert!(defaults.get("missing_target_ms").is_none());
        let options: ActionOptions = serde_json::from_value(defaults).unwrap();
        assert_eq!(options.missing_target_ms, 5_000);
        let raised = ActionOptions::default().with_missing_target_ms(20_000);
        assert_eq!(
            serde_json::to_value(raised).unwrap()["missing_target_ms"],
            20_000
        );
    }

    #[test]
    fn role_and_label_queries_default_to_any_name_and_substring_matching() {
        let role: LocatorQuery =
            serde_json::from_str(r#"{"kind":"role","role":"button"}"#).unwrap();
        assert_eq!(
            role,
            LocatorQuery::Role {
                role: "button".into(),
                name: None,
                exact: false
            }
        );
        let label: LocatorQuery =
            serde_json::from_str(r#"{"kind":"label","text":"Email"}"#).unwrap();
        assert_eq!(label, LocatorSpec::label("Email").query);
        assert_eq!(
            LocatorSpec::role_named("link", "Docs").query,
            LocatorQuery::Role {
                role: "link".into(),
                name: Some("Docs".into()),
                exact: false
            }
        );
        let spec = LocatorSpec::role("textbox");
        assert_eq!((spec.frame_id, spec.index), (None, None));
    }

    #[test]
    fn action_timeouts_round_sub_millisecond_up_and_saturate() {
        assert_eq!(duration_to_ms(Duration::ZERO), 0);
        assert_eq!(duration_to_ms(Duration::from_nanos(1)), 1);
        assert_eq!(duration_to_ms(Duration::from_millis(1)), 1);
        assert_eq!(duration_to_ms(Duration::from_micros(1_500)), 2);
        assert_eq!(duration_to_ms(Duration::from_secs(86_400)), 86_400_000);
        assert_eq!(
            duration_to_ms(Duration::from_secs(86_400) + Duration::from_nanos(1)),
            86_400_001
        );
        assert_eq!(duration_to_ms(Duration::MAX), u64::MAX);
        let defaults = ActionDefaults {
            timeout: Duration::from_nanos(1),
            ..ActionDefaults::default()
        };
        assert_eq!(defaults.options().timeout_ms, 1);
        assert_eq!(ActionDefaults::default().timeout, Duration::from_secs(30));
    }

    /// One action of every variant, with its expected kind, whether it has a
    /// target, requires an expectation and navigates.
    #[expect(clippy::too_many_lines, reason = "a table of every action")]
    fn every_action() -> Vec<(Action, &'static str, bool, bool, bool)> {
        let t = || LocatorSpec::css("a");
        vec![
            (Action::History { delta: -1 }, "history", false, false, true),
            (
                Action::SelectOption {
                    target: t(),
                    value: "v".into(),
                },
                "select_option",
                true,
                false,
                false,
            ),
            (
                Action::NavigateWithHeaders {
                    url: "u".into(),
                    headers: std::collections::HashMap::default(),
                },
                "navigate",
                false,
                false,
                true,
            ),
            (
                Action::Drag {
                    target: t(),
                    dx: 1.0,
                    dy: 1.0,
                },
                "drag",
                true,
                true,
                false,
            ),
            (
                Action::InsertText { text: "x".into() },
                "insert_text",
                false,
                true,
                false,
            ),
            (
                Action::SelectText {
                    target: t(),
                    text: "x".into(),
                },
                "select_text",
                true,
                false,
                false,
            ),
            (Action::click(t(), false), "click", true, true, false),
            (
                Action::Click {
                    target: t(),
                    human: true,
                    double: true,
                },
                "double_click",
                true,
                true,
                false,
            ),
            (Action::fill(t(), "x"), "fill", true, false, false),
            (Action::type_text(t(), "x"), "type", true, true, false),
            (
                Action::Select {
                    target: t(),
                    values: vec![],
                },
                "select",
                true,
                false,
                false,
            ),
            (
                Action::Upload {
                    target: t(),
                    files: vec![],
                },
                "upload",
                true,
                false,
                false,
            ),
            (
                Action::PressKey {
                    key: "Enter".into(),
                },
                "press_key",
                false,
                true,
                false,
            ),
            (Action::Submit { target: t() }, "submit", true, true, false),
            (Action::hover(t()), "hover", true, false, false),
            (Action::Focus { target: t() }, "focus", true, false, false),
            (
                Action::ScrollIntoView { target: t() },
                "scroll_into_view",
                true,
                false,
                false,
            ),
            (
                Action::Navigate {
                    url: "u".into(),
                    referrer: None,
                },
                "navigate",
                false,
                false,
                true,
            ),
            (Action::Reload, "reload", false, false, true),
            (Action::Back, "back", false, false, true),
            (Action::Forward, "forward", false, false, true),
        ]
    }

    #[test]
    fn action_kind_target_expectation_and_navigation() {
        for (action, kind, targeted, requires, navigates) in every_action() {
            assert_eq!(action.kind(), kind);
            assert_eq!(
                action.target(),
                targeted.then(|| LocatorSpec::css("a")).as_ref(),
                "{kind}"
            );
            assert_eq!(action.requires_expectation(), requires, "{kind}");
            assert_eq!(action.is_navigation(), navigates, "{kind}");
        }
    }

    #[test]
    fn default_options_wait_for_the_target_for_thirty_seconds() {
        let options = ActionOptions::default();
        assert!(options.wait_for_target);
        assert_eq!(options.timeout_ms, 30_000);
        assert_eq!(options.destination, Destination::CurrentOrNew);
        assert!(options.expect.is_none() && options.observer.is_none());
        // Deserialized defaults agree with `Default`.
        let parsed: ActionOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.wait_for_target, options.wait_for_target);
        assert_eq!(parsed.timeout_ms, options.timeout_ms);
    }
}
