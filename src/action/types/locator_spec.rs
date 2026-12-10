//! Locator specifications: [`LocatorQuery`] and [`LocatorSpec`].

use serde::{Deserialize, Serialize};

use super::{shorthand, TextMatch};
use crate::{BackendNodeId, FrameId, Result};

/// A query evaluated afresh immediately before an action.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LocatorQuery {
    /// Resolve a pinned frontend node from an Element handle.
    Node {
        /// Chrome DOM node identifier for the original document.
        id: crate::NodeId,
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
        /// Require an exact, trimmed text match.
        #[serde(rename = "exact", with = "super::text_match::exact_flag")]
        #[serde(default = "super::text_match::exact_flag::default")]
        #[cfg_attr(feature = "schema", schemars(with = "bool"))]
        matching: TextMatch,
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
        /// Require the whole accessible name, with case.
        #[serde(rename = "exact", with = "super::text_match::exact_flag")]
        #[serde(default = "super::text_match::exact_flag::default")]
        #[cfg_attr(feature = "schema", schemars(with = "bool"))]
        matching: TextMatch,
    },
    /// Match a form control by its `<label>`, `aria-label` or `aria-labelledby` text.
    Label {
        /// Label text to match, case-insensitively as a substring unless `exact`.
        text: String,
        /// Require the whole label text, with case.
        #[serde(rename = "exact", with = "super::text_match::exact_flag")]
        #[serde(default = "super::text_match::exact_flag::default")]
        #[cfg_attr(feature = "schema", schemars(with = "bool"))]
        matching: TextMatch,
    },
    /// Resolve a pinned node without retargeting a replacement.
    BackendNode {
        /// Pinned Chrome backend node identifier.
        id: BackendNodeId,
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
fn validate_role(role: &str) -> Result<()> {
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

/// Refuse a query that can never mean what it says before anything is sent:
/// a role no element can have, or text, label or placeholder text that is
/// empty once whitespace is squashed (it would match every element).
pub(crate) fn validate_query(query: &LocatorQuery) -> Result<()> {
    let (kind, text) = match query {
        LocatorQuery::Role { role, .. } => return validate_role(role),
        LocatorQuery::Text { text, .. } => ("text", text),
        LocatorQuery::Label { text, .. } => ("label", text),
        LocatorQuery::Placeholder { text } => ("placeholder", text),
        LocatorQuery::Node { .. } | LocatorQuery::BackendNode { .. } | LocatorQuery::Css { .. } => {
            return Ok(())
        }
    };
    let blank = text
        .chars()
        .all(|c| c.is_whitespace() || matches!(c, '\u{AD}' | '\u{200B}' | '\u{2060}' | '\u{FEFF}'));
    if blank {
        return Err(crate::Error::invalid_argument(format!(
            "a {kind} locator needs non-blank text; it would match every element"
        )));
    }
    Ok(())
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
    pub frame_id: Option<FrameId>,
    #[serde(default)]
    /// Explicit zero-based match index; absence requires a unique match.
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Search only inside the one element this locator matches (its
    /// descendants, through shadow roots), in that element's frame.
    pub within: Option<Box<LocatorSpec>>,
}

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
            within: None,
        }
    }

    /// Create a strict text locator specification.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            query: LocatorQuery::Text {
                text: text.into(),
                matching: TextMatch::Contains,
            },
            frame_id: None,
            index: None,
            within: None,
        }
    }

    /// Create a strict ARIA role locator specification, any accessible name.
    pub fn role(role: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Role {
            role: role.into(),
            name: None,
            matching: TextMatch::Contains,
        })
    }

    /// Create a strict ARIA role locator whose accessible name contains
    /// `name`, case-insensitively.
    pub fn role_named(role: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Role {
            role: role.into(),
            name: Some(name.into()),
            matching: TextMatch::Contains,
        })
    }

    /// Create a strict label locator specification (case-insensitive substring).
    pub fn label(text: impl Into<String>) -> Self {
        Self::new(LocatorQuery::Label {
            text: text.into(),
            matching: TextMatch::Contains,
        })
    }

    /// Create a strict locator specification for `query` in the main frame.
    pub fn new(query: LocatorQuery) -> Self {
        Self {
            query,
            frame_id: None,
            index: None,
            within: None,
        }
    }

    /// Resolve in the frame `frame_id` instead of the main frame. A scoped
    /// locator searches its scope's frame, so this pins the outermost scope.
    #[must_use]
    pub fn in_frame(mut self, frame_id: impl Into<FrameId>) -> Self {
        match self.within.take() {
            Some(scope) => self.within = Some(Box::new(scope.in_frame(frame_id))),
            None => self.frame_id = Some(frame_id.into()),
        }
        self
    }

    /// Match only inside the one element `scope` matches: a row's link is
    /// `LocatorSpec::css("a").within(LocatorSpec::css(".row").nth(3))`.
    /// The scope is strict like any locator, so give it an index (or use
    /// [`Element::locator`](crate::Element::locator)) when it matches several.
    #[must_use]
    pub fn within(mut self, scope: impl Into<LocatorSpec>) -> Self {
        self.within = Some(Box::new(scope.into()));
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
