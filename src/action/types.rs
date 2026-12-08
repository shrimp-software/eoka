use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use crate::Result;

mod legacy;
mod receipt;
mod shorthand;

pub use receipt::{ActionKind, ActionOutcome, ActionReceipt, ClickEffect, DispatchState, Evidence};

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

/// ARIA roles a role locator can match: WAI-ARIA 1.2 and 1.3 concrete roles,
/// plus the DPUB (`doc-*`) and graphics (`graphics-*`) modules.
const ARIA_ROLES: &[&str] = &[
    "alert",
    "alertdialog",
    "application",
    "article",
    "banner",
    "blockquote",
    "button",
    "caption",
    "cell",
    "checkbox",
    "code",
    "columnheader",
    "combobox",
    "comment",
    "complementary",
    "contentinfo",
    "definition",
    "deletion",
    "dialog",
    "directory",
    "document",
    "emphasis",
    "feed",
    "figure",
    "form",
    "generic",
    "grid",
    "gridcell",
    "group",
    "heading",
    "image",
    "img",
    "insertion",
    "link",
    "list",
    "listbox",
    "listitem",
    "log",
    "main",
    "mark",
    "marquee",
    "math",
    "menu",
    "menubar",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "meter",
    "navigation",
    "none",
    "note",
    "option",
    "paragraph",
    "presentation",
    "progressbar",
    "radio",
    "radiogroup",
    "region",
    "row",
    "rowgroup",
    "rowheader",
    "scrollbar",
    "search",
    "searchbox",
    "sectionfooter",
    "sectionheader",
    "separator",
    "slider",
    "spinbutton",
    "status",
    "strong",
    "subscript",
    "suggestion",
    "superscript",
    "switch",
    "tab",
    "table",
    "tablist",
    "tabpanel",
    "term",
    "textbox",
    "time",
    "timer",
    "toolbar",
    "tooltip",
    "tree",
    "treegrid",
    "treeitem",
];

/// Refuse a role no element can have, so a typo (`buton`) fails at once
/// instead of matching nothing until the deadline.
pub(crate) fn validate_role(role: &str) -> Result<()> {
    let role = role.trim().to_ascii_lowercase();
    if ARIA_ROLES.contains(&role.as_str())
        || role
            .strip_prefix("doc-")
            .is_some_and(|rest| !rest.is_empty())
        || role
            .strip_prefix("graphics-")
            .is_some_and(|rest| !rest.is_empty())
    {
        return Ok(());
    }
    Err(crate::Error::invalid_argument(format!(
        "{role:?} is not an ARIA role (such as button, link, textbox, checkbox, heading)"
    )))
}

/// A serializable locator. Frame identifiers and backend nodes are pinned identities.
///
/// It deserializes from its object form or from the one-line form that
/// [`str::parse`] reads (`css:#id`, `text:Save`, `role:button:Save`,
/// `label:Email`, `placeholder:Search`, `id:login`), and always serializes
/// as the object. `Display` writes the one-line form.
///
/// # Examples
///
/// ```
/// use eoka::LocatorSpec;
///
/// let css: LocatorSpec = "#login button".into(); // valid CSS stays CSS
/// let role = LocatorSpec::role_named("button", "Sign in");
/// let label = LocatorSpec::label("Email");
/// let text = LocatorSpec::text("Forgot password?").nth(0);
/// # drop((css, role, label, text));
/// ```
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
    /// Create a strict CSS locator specification: `selector` is CSS and
    /// nothing else. To accept the one-line forms too, convert a string
    /// (`LocatorSpec::from("text:Log in")`) or parse one.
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

/// A selector string: a one-line locator such as `text:Log in`,
/// `role:button:Save` or `css:#save` when it has one of those prefixes,
/// otherwise CSS. So `page.locator("#save")` and
/// `page.locator("role:button:Save")` both work. `label` and `text` also name
/// elements (`<label>`, SVG `<text>`), so `label:hover` or `text::before`,
/// where the rest is a CSS pseudo-class or pseudo-element, keeps its CSS
/// meaning. The decision is made here, once; [`LocatorSpec::css`] never guesses.
impl From<&str> for LocatorSpec {
    fn from(selector: &str) -> Self {
        match shorthand::parse(selector) {
            Ok(spec) if !shorthand::reads_as_css(selector) => spec,
            _ => Self::css(selector),
        }
    }
}

/// The same rule as `From<&str>`.
impl From<String> for LocatorSpec {
    fn from(selector: String) -> Self {
        Self::from(selector.as_str())
    }
}

/// The same rule as `From<&str>`.
impl From<&String> for LocatorSpec {
    fn from(selector: &String) -> Self {
        Self::from(selector.as_str())
    }
}

impl From<&LocatorSpec> for LocatorSpec {
    fn from(spec: &LocatorSpec) -> Self {
        spec.clone()
    }
}

/// An observable completion condition. Values are not copied into receipts, and
/// `Debug` prints only the kind.
///
/// # Examples
///
/// ```no_run
/// use eoka::Expectation;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// // One condition that must become true after the click.
/// page.click("#save").expect(Expectation::text("#status", "Saved")).await?;
/// // Several at once, within the action's one deadline.
/// page.click("text:Next")
///     .expect(Expectation::all([
///         Expectation::url_contains("/step-2"),
///         Expectation::visible("h1"),
///     ]))
///     .await?;
/// # Ok(()) }
/// ```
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
        self.evidence().as_str()
    }

    /// The receipt evidence this expectation gives when it holds.
    pub(crate) fn evidence(&self) -> Evidence {
        match self {
            Self::DocumentReady => Evidence::DocumentReady,
            Self::All { .. } => Evidence::All,
            Self::Enabled { .. } => Evidence::Enabled,
            Self::DownloadStarted => Evidence::DownloadStarted,
            Self::Focused { .. } => Evidence::Focused,
            Self::Url { .. } => Evidence::Url,
            Self::Visible { .. } => Evidence::Visible,
            Self::Hidden { .. } => Evidence::Hidden,
            Self::Text { .. } => Evidence::Text,
            Self::Value { .. } => Evidence::Value,
            Self::Checked { .. } => Evidence::Checked,
            Self::Selected { .. } => Evidence::Selected,
        }
    }

    /// `target` is rendered.
    pub fn visible(target: impl Into<LocatorSpec>) -> Self {
        Self::Visible {
            target: target.into(),
        }
    }

    /// `target` is gone or no longer rendered.
    pub fn hidden(target: impl Into<LocatorSpec>) -> Self {
        Self::Hidden {
            target: target.into(),
        }
    }

    /// `target` holds focus.
    pub fn focused(target: impl Into<LocatorSpec>) -> Self {
        Self::Focused {
            target: target.into(),
        }
    }

    /// `target` is a visible, enabled control.
    pub fn enabled(target: impl Into<LocatorSpec>) -> Self {
        Self::Enabled {
            target: target.into(),
            enabled: true,
        }
    }

    /// `target` is a visible, disabled control.
    pub fn disabled(target: impl Into<LocatorSpec>) -> Self {
        Self::Enabled {
            target: target.into(),
            enabled: false,
        }
    }

    /// The page URL is exactly `url`.
    pub fn url(url: impl Into<String>) -> Self {
        Self::Url {
            value: url.into(),
            contains: false,
        }
    }

    /// The page URL contains `part`.
    pub fn url_contains(part: impl Into<String>) -> Self {
        Self::Url {
            value: part.into(),
            contains: true,
        }
    }

    /// The text of `target` is exactly `text` (trimmed).
    pub fn text(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Text {
            target: target.into(),
            value: text.into(),
            contains: false,
        }
    }

    /// The text of `target` contains `text`.
    pub fn text_contains(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Text {
            target: target.into(),
            value: text.into(),
            contains: true,
        }
    }

    /// The form control `target` holds `value`.
    pub fn value(target: impl Into<LocatorSpec>, value: impl Into<String>) -> Self {
        Self::Value {
            target: target.into(),
            value: value.into(),
        }
    }

    /// The checkbox or radio `target` is checked (`true`) or unchecked.
    pub fn checked(target: impl Into<LocatorSpec>, checked: bool) -> Self {
        Self::Checked {
            target: target.into(),
            checked,
        }
    }

    /// The select control `target` has exactly these option values selected.
    pub fn selected<V: Into<String>>(
        target: impl Into<LocatorSpec>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        Self::Selected {
            target: target.into(),
            values: values.into_iter().map(Into::into).collect(),
        }
    }

    /// Every condition holds in the same observation pass.
    pub fn all(conditions: impl IntoIterator<Item = Expectation>) -> Self {
        Self::All {
            conditions: conditions.into_iter().collect(),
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
///
/// It deserializes the kinds and fields of eoka 0.26 too (`back`, `forward`,
/// `reload`, `select_option`, `select_text`, `insert_text`,
/// `navigate_with_headers`, and `human`/`double` booleans), so saved scripts
/// keep working; it always serializes in this form.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
    /// Click an actionable target.
    Click {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        #[serde(default, skip_serializing_if = "is_default")]
        /// How the pointer travels to the target.
        pace: Pace,
        #[serde(default, skip_serializing_if = "is_default")]
        /// A single or a double click.
        count: ClickCount,
    },
    /// Move the pointer to a target and verify hover.
    Hover {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        #[serde(default, skip_serializing_if = "is_default")]
        /// How the pointer travels to the target.
        pace: Pace,
    },
    /// Replace a form value and verify it.
    Fill {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Value the control must hold afterwards.
        value: String,
        #[serde(default, skip_serializing_if = "is_default")]
        /// How the text is delivered.
        input_mode: InputMode,
    },
    /// Type text without clearing, and verify an explicit condition.
    Type {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// Control to focus first; absent types into the focused editable control.
        target: Option<LocatorSpec>,
        /// Text to type.
        text: String,
        #[serde(default, skip_serializing_if = "is_default")]
        /// How the text is delivered.
        input_mode: InputMode,
    },
    /// Select options and verify the control's selected values.
    Select {
        /// Select control resolved at execution time.
        target: LocatorSpec,
        /// Options to select, matched as `by` says; one each.
        values: Vec<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        /// What each entry of `values` matches.
        by: OptionMatch,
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
    /// Drag an actionable target by a viewport offset.
    Drag {
        /// Target at which to begin the drag.
        target: LocatorSpec,
        /// Horizontal offset in CSS pixels.
        dx: f64,
        /// Vertical offset in CSS pixels.
        dy: f64,
    },
    /// Navigate and verify a document commit.
    Navigate {
        /// Destination URL.
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// Navigation referrer.
        referrer: Option<String>,
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        /// Request headers for this navigation only, cleared afterwards
        /// even on cancellation; omitted from receipts.
        headers: HashMap<String, String>,
    },
    /// Move through session history and verify a document commit: -1 goes
    /// back, 1 forward, and 0 reloads.
    History {
        /// Signed history offset.
        delta: i32,
    },
}

/// How the pointer reaches a target.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Pace {
    /// Jump straight to the target and press at once.
    #[default]
    Native,
    /// Move along a curved path at a person's speed, aim inside the target
    /// and press with a person's timing ([`HumanSpeed::Normal`](crate::HumanSpeed)).
    Human,
}

/// How many times a click presses.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ClickCount {
    /// One click.
    #[default]
    Single,
    /// A native double click.
    Double,
}

/// What a [`Action::Select`] entry matches among a control's enabled options.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OptionMatch {
    /// The option's `value` attribute.
    #[default]
    Value,
    /// The option's exact visible label.
    Label,
    /// The value, or else the exact visible label.
    ValueOrLabel,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Serialize for Action {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        Action::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        legacy::upgrade(&mut value);
        Action::deserialize(value).map_err(serde::de::Error::custom)
    }
}

impl Action {
    /// Click `target` once.
    pub fn click(target: impl Into<LocatorSpec>) -> Self {
        Self::Click {
            target: target.into(),
            pace: Pace::Native,
            count: ClickCount::Single,
        }
    }

    /// Double-click `target`.
    pub fn double_click(target: impl Into<LocatorSpec>) -> Self {
        Self::Click {
            target: target.into(),
            pace: Pace::Native,
            count: ClickCount::Double,
        }
    }

    /// Move the pointer over `target`.
    pub fn hover(target: impl Into<LocatorSpec>) -> Self {
        Self::Hover {
            target: target.into(),
            pace: Pace::Native,
        }
    }

    /// Replace the value of `target` with `value`.
    pub fn fill(target: impl Into<LocatorSpec>, value: impl Into<String>) -> Self {
        Self::Fill {
            target: target.into(),
            value: value.into(),
            input_mode: InputMode::default(),
        }
    }

    /// Focus `target` and type `text` without clearing it.
    pub fn type_text(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Type {
            target: Some(target.into()),
            text: text.into(),
            input_mode: InputMode::default(),
        }
    }

    /// Type `text` into the focused editable control.
    pub fn insert_text(text: impl Into<String>) -> Self {
        Self::Type {
            target: None,
            text: text.into(),
            input_mode: InputMode::default(),
        }
    }

    /// Select the options of `target` whose values are `values`.
    pub fn select<V: Into<String>>(
        target: impl Into<LocatorSpec>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        Self::Select {
            target: target.into(),
            values: values.into_iter().map(Into::into).collect(),
            by: OptionMatch::Value,
        }
    }

    /// Press a key or combination, such as `Enter` or `Ctrl+A`.
    pub fn press_key(key: impl Into<String>) -> Self {
        Self::PressKey { key: key.into() }
    }

    /// Navigate to `url`.
    pub fn navigate(url: impl Into<String>) -> Self {
        Self::Navigate {
            url: url.into(),
            referrer: None,
            headers: HashMap::new(),
        }
    }

    /// Reload the current document.
    pub fn reload() -> Self {
        Self::History { delta: 0 }
    }

    /// Go back one history entry.
    pub fn back() -> Self {
        Self::History { delta: -1 }
    }

    /// Go forward one history entry.
    pub fn forward() -> Self {
        Self::History { delta: 1 }
    }

    /// The action's kind, without sensitive values. A history move of -1, 1
    /// or 0 is `Back`, `Forward` or `Reload`, as receipts have always said.
    pub fn kind(&self) -> ActionKind {
        match self {
            Self::Click {
                count: ClickCount::Double,
                ..
            } => ActionKind::DoubleClick,
            Self::Click { .. } => ActionKind::Click,
            Self::Hover { .. } => ActionKind::Hover,
            Self::Fill { .. } => ActionKind::Fill,
            Self::Type { .. } => ActionKind::Type,
            Self::Select { .. } => ActionKind::Select,
            Self::Upload { .. } => ActionKind::Upload,
            Self::PressKey { .. } => ActionKind::PressKey,
            Self::Submit { .. } => ActionKind::Submit,
            Self::Focus { .. } => ActionKind::Focus,
            Self::ScrollIntoView { .. } => ActionKind::ScrollIntoView,
            Self::Drag { .. } => ActionKind::Drag,
            Self::Navigate { .. } => ActionKind::Navigate,
            Self::History { delta: -1 } => ActionKind::Back,
            Self::History { delta: 1 } => ActionKind::Forward,
            Self::History { delta: 0 } => ActionKind::Reload,
            Self::History { .. } => ActionKind::History,
        }
    }

    /// Return the action target, if any.
    pub fn target(&self) -> Option<&LocatorSpec> {
        match self {
            Self::Click { target, .. }
            | Self::Hover { target, .. }
            | Self::Fill { target, .. }
            | Self::Select { target, .. }
            | Self::Upload { target, .. }
            | Self::Submit { target }
            | Self::Focus { target }
            | Self::ScrollIntoView { target }
            | Self::Drag { target, .. } => Some(target),
            Self::Type { target, .. } => target.as_ref(),
            Self::PressKey { .. } | Self::Navigate { .. } | Self::History { .. } => None,
        }
    }

    /// Whether this action navigates the page, which also recovers a crashed one.
    pub(crate) fn is_navigation(&self) -> bool {
        matches!(self, Self::Navigate { .. } | Self::History { .. })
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
        )
    }

    /// Refuse arguments that can never work before anything is sent: an
    /// unknown key name or a role no element can have.
    pub(crate) fn validate(&self) -> Result<()> {
        if let Self::PressKey { key } = self {
            crate::keyboard::validate_key_combo(key)?;
        }
        if let Some(LocatorSpec {
            query: LocatorQuery::Role { role, .. },
            ..
        }) = self.target()
        {
            validate_role(role)?;
        }
        Ok(())
    }

    /// Pace pointer and key input like a person: [`Pace::Human`] for clicks
    /// and hovers, [`InputMode::Human`] for fills and typing. Other actions
    /// have no human form and are refused.
    pub(crate) fn humanize(&mut self) -> Result<()> {
        match self {
            Self::Click { pace, .. } | Self::Hover { pace, .. } => *pace = Pace::Human,
            Self::Fill { input_mode, .. } | Self::Type { input_mode, .. } => {
                *input_mode = InputMode::Human;
            }
            other => {
                return Err(crate::Error::invalid_argument(format!(
                    "{} has no human input form",
                    other.kind()
                )))
            }
        }
        Ok(())
    }
}

/// Persist dispatch intent before allowing any potentially mutating command.
/// Implementations must return an error when intent cannot be made durable.
pub trait DispatchObserver: Send + Sync {
    /// Persist intent before a command can execute; preparation is tracked
    /// separately. Called before every primary command, and once per action
    /// before its first preparation command (a human move sends many).
    ///
    /// An error refuses the command: the action fails with a `transport`
    /// error whose source is this error, and nothing more is sent.
    fn before_dispatch(&self, preparation: bool) -> ObserverFuture<'_>;
}

/// What [`DispatchObserver::before_dispatch`] returns.
pub type ObserverFuture<'a> = Pin<
    Box<
        dyn Future<Output = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>>
            + Send
            + 'a,
    >,
>;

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
/// set it per call with [`ActionCall::expect`](crate::ActionCall::expect).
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

    /// Set the total deadline, including queueing and verification. It must
    /// be between 1ms and 24h; a sub-millisecond remainder rounds up to a
    /// whole millisecond.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_ms = duration_to_ms(timeout);
        self
    }

    /// Set how long a target that matches nothing is waited for (default
    /// 5s) before the action fails with `target_unavailable`. Raise it for
    /// elements that appear late; the action deadline still bounds it.
    #[must_use]
    pub fn with_missing_target(mut self, wait: Duration) -> Self {
        self.missing_target_ms = duration_to_ms(wait);
        self
    }

    /// Set where the expectation may be observed.
    #[must_use]
    pub fn with_destination(mut self, destination: Destination) -> Self {
        self.destination = destination;
        self
    }

    /// Fail at once, without sending input, when the target is missing or
    /// not actionable, instead of waiting for it (the default).
    #[must_use]
    pub fn fail_fast(mut self) -> Self {
        self.wait_for_target = false;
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

impl std::fmt::Debug for ActionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionOptions")
            .field("timeout_ms", &self.timeout_ms)
            .field("missing_target_ms", &self.missing_target_ms)
            .field("expect", &self.expect.as_ref().map(Expectation::kind))
            .finish_non_exhaustive()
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
        let raised = ActionOptions::default().with_missing_target(Duration::from_secs(20));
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
    fn every_action() -> Vec<(Action, &'static str, bool, bool, bool)> {
        let t = || LocatorSpec::css("a");
        let mut headers = HashMap::new();
        headers.insert("x-test".to_owned(), "1".to_owned());
        vec![
            (Action::click(t()), "click", true, true, false),
            (Action::double_click(t()), "double_click", true, true, false),
            (Action::hover(t()), "hover", true, false, false),
            (Action::fill(t(), "x"), "fill", true, false, false),
            (Action::type_text(t(), "x"), "type", true, true, false),
            (Action::insert_text("x"), "type", false, true, false),
            (Action::select(t(), ["v"]), "select", true, false, false),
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
            (Action::press_key("Enter"), "press_key", false, true, false),
            (Action::Submit { target: t() }, "submit", true, true, false),
            (Action::Focus { target: t() }, "focus", true, false, false),
            (
                Action::ScrollIntoView { target: t() },
                "scroll_into_view",
                true,
                false,
                false,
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
            (Action::navigate("u"), "navigate", false, false, true),
            (
                Action::Navigate {
                    url: "u".into(),
                    referrer: Some("r".into()),
                    headers,
                },
                "navigate",
                false,
                false,
                true,
            ),
            (Action::reload(), "reload", false, false, true),
            (Action::back(), "back", false, false, true),
            (Action::forward(), "forward", false, false, true),
            (Action::History { delta: -2 }, "history", false, false, true),
        ]
    }

    #[test]
    fn actions_round_trip_through_json() {
        for (action, kind, ..) in every_action() {
            let json = serde_json::to_value(&action).unwrap();
            let back: Action = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&back).unwrap(), json, "{kind}");
        }
    }

    #[test]
    fn defaults_are_left_out_of_serialized_actions() {
        assert_eq!(
            serde_json::to_value(Action::click("#a")).unwrap(),
            serde_json::json!({"kind":"click","target":{"query":{"kind":"css","selector":"#a"},"frame_id":null,"index":null}})
        );
        let mut human = Action::double_click("#a");
        human.humanize().unwrap();
        let json = serde_json::to_value(&human).unwrap();
        assert_eq!(json["pace"], "human");
        assert_eq!(json["count"], "double");
    }

    /// Scripts saved by eoka 0.26 and earlier still load, as today's actions.
    #[test]
    fn old_action_kinds_and_fields_still_deserialize() {
        let parse = |json: serde_json::Value| -> serde_json::Value {
            let action: Action = serde_json::from_value(json).unwrap();
            serde_json::to_value(action).unwrap()
        };
        let target = serde_json::json!("css:#a");
        for (old, delta) in [("back", -1), ("forward", 1), ("reload", 0)] {
            assert_eq!(
                parse(serde_json::json!({"kind": old})),
                serde_json::json!({"kind":"history","delta":delta})
            );
        }
        let option = parse(serde_json::json!({"kind":"select_option","target":target,"value":"v"}));
        assert_eq!(option["kind"], "select");
        assert_eq!(option["values"], serde_json::json!(["v"]));
        assert_eq!(option["by"], "value_or_label");
        let label = parse(serde_json::json!({"kind":"select_text","target":target,"text":"Two"}));
        assert_eq!(label["values"], serde_json::json!(["Two"]));
        assert_eq!(label["by"], "label");
        let insert = parse(serde_json::json!({"kind":"insert_text","text":"x"}));
        assert_eq!(insert, serde_json::json!({"kind":"type","text":"x"}));
        let headers = parse(
            serde_json::json!({"kind":"navigate_with_headers","url":"u","headers":{"a":"b"}}),
        );
        assert_eq!(
            headers,
            serde_json::json!({"kind":"navigate","url":"u","headers":{"a":"b"}})
        );
        let click =
            parse(serde_json::json!({"kind":"click","target":target,"human":true,"double":true}));
        assert_eq!(
            (&click["pace"], &click["count"]),
            (&serde_json::json!("human"), &serde_json::json!("double"))
        );
        let plain =
            parse(serde_json::json!({"kind":"click","target":target,"human":false,"double":false}));
        assert!(plain.get("pace").is_none() && plain.get("count").is_none());
        let hover = parse(serde_json::json!({"kind":"hover","target":target,"human":true}));
        assert_eq!(hover["pace"], "human");
    }

    #[test]
    fn only_pointer_and_text_actions_have_a_human_form() {
        for (mut action, kind, ..) in every_action() {
            let human = matches!(kind, "click" | "double_click" | "hover" | "fill" | "type");
            assert_eq!(action.humanize().is_ok(), human, "{kind}");
        }
        let mut fill = Action::fill("#a", "x");
        fill.humanize().unwrap();
        assert!(matches!(
            fill,
            Action::Fill {
                input_mode: InputMode::Human,
                ..
            }
        ));
    }

    #[test]
    fn expectation_constructors_take_selector_strings() {
        assert_eq!(
            Expectation::text_contains("#w", "Hi"),
            Expectation::Text {
                target: LocatorSpec::css("#w"),
                value: "Hi".into(),
                contains: true,
            }
        );
        assert_eq!(
            Expectation::visible(LocatorSpec::text("Saved")),
            Expectation::Visible {
                target: LocatorSpec::text("Saved")
            }
        );
        assert_eq!(
            Expectation::url_contains("/done"),
            Expectation::Url {
                value: "/done".into(),
                contains: true
            }
        );
        assert_eq!(Expectation::all([Expectation::DocumentReady]).kind(), "all");
    }

    #[test]
    fn action_kind_target_expectation_and_navigation() {
        for (action, kind, targeted, requires, navigates) in every_action() {
            assert_eq!(action.kind().as_str(), kind);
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
