//! The action vocabulary: [`Action`] and the enums its variants take.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::legacy;
use super::{validate_query, ActionKind, InputMode, LocatorSpec};
use crate::Result;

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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// How the pointer travels to the target; `None` takes the page's
        /// default (see [`Pace`]).
        pace: Option<Pace>,
        #[serde(default, skip_serializing_if = "is_default")]
        /// A single or a double click.
        count: ClickCount,
    },
    /// Move the pointer to a target and verify hover.
    Hover {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// How the pointer travels to the target; `None` takes the page's
        /// default (see [`Pace`]).
        pace: Option<Pace>,
    },
    /// Replace a form value and verify it.
    Fill {
        /// Locator resolved at execution time.
        target: LocatorSpec,
        /// Value the control must hold afterwards.
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// How the text is delivered; `None` takes the page's default (see
        /// [`InputMode`]).
        input_mode: Option<InputMode>,
    },
    /// Type text without clearing, and verify an explicit condition.
    Type {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// Control to focus first; absent types into the focused editable control.
        target: Option<LocatorSpec>,
        /// Text to type.
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// How the text is delivered; `None` takes the page's default (see
        /// [`InputMode`]).
        input_mode: Option<InputMode>,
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
///
/// A click or hover that names no pace moves like a person
/// ([`Pace::Human`]) in [`Mode::Stealth`](crate::Mode::Stealth), the
/// default, and jumps ([`Pace::Native`]) in [`Mode::Plain`](crate::Mode::Plain).
/// Name [`Pace::Native`] on the action to skip the human path (0.3s to
/// 1.5s) on a stealth page.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Pace {
    /// Jump straight to the target and press at once.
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
            pace: None,
            count: ClickCount::Single,
        }
    }

    /// Double-click `target`.
    pub fn double_click(target: impl Into<LocatorSpec>) -> Self {
        Self::Click {
            target: target.into(),
            pace: None,
            count: ClickCount::Double,
        }
    }

    /// Move the pointer over `target`.
    pub fn hover(target: impl Into<LocatorSpec>) -> Self {
        Self::Hover {
            target: target.into(),
            pace: None,
        }
    }

    /// Replace the value of `target` with `value`.
    pub fn fill(target: impl Into<LocatorSpec>, value: impl Into<String>) -> Self {
        Self::Fill {
            target: target.into(),
            value: value.into(),
            input_mode: None,
        }
    }

    /// Focus `target` and type `text` without clearing it.
    pub fn type_text(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Type {
            target: Some(target.into()),
            text: text.into(),
            input_mode: None,
        }
    }

    /// Type `text` into the focused editable control.
    pub fn insert_text(text: impl Into<String>) -> Self {
        Self::Type {
            target: None,
            text: text.into(),
            input_mode: None,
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

    /// Whether this action always replaces the document, so an expectation is
    /// checked only on the new one: a reload, or a `goto` without a fragment
    /// (a URL with one may only scroll the current document).
    pub(crate) fn replaces_document(&self) -> bool {
        match self {
            Self::Navigate { url, .. } => !url.contains('#'),
            Self::History { delta } => *delta == 0,
            _ => false,
        }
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
        if let Self::Navigate { url, headers, .. } = self {
            validate_navigation_url(url)?;
            validate_headers(headers)?;
        }
        if let Some(target) = self.target() {
            validate_query(&target.query)?;
        }
        Ok(())
    }

    /// Give input that names no pace the page's default: a person's on a
    /// stealth page ([`Pace::Human`], [`InputMode::Human`]), else machine
    /// speed ([`Pace::Native`], [`InputMode::Sequential`]). A machine-speed
    /// fill still names none, so that it may skip keys where that is safe.
    pub(crate) fn default_pace(&mut self, stealth: bool) {
        match self {
            Self::Click { pace, .. } | Self::Hover { pace, .. } => {
                pace.get_or_insert(if stealth { Pace::Human } else { Pace::Native });
            }
            Self::Fill { .. } if !stealth => {}
            Self::Fill { input_mode, .. } | Self::Type { input_mode, .. } => {
                input_mode.get_or_insert(if stealth {
                    InputMode::Human
                } else {
                    InputMode::Sequential
                });
            }
            _ => {}
        }
    }

    /// Pace pointer and key input like a person: [`Pace::Human`] for clicks
    /// and hovers, [`InputMode::Human`] for fills and typing. Other actions
    /// have no human form and are refused.
    pub(crate) fn humanize(&mut self) -> Result<()> {
        match self {
            Self::Click { pace, .. } | Self::Hover { pace, .. } => *pace = Some(Pace::Human),
            Self::Fill { input_mode, .. } | Self::Type { input_mode, .. } => {
                *input_mode = Some(InputMode::Human);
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

/// Chrome refuses a relative or schemeless URL (`/next`, `example.com/a`,
/// `127.0.0.1:8080/`) only after the action is under way; refuse it first.
/// `localhost:8080/` parses with the scheme `localhost`, which Chrome hands
/// to the OS as an external protocol and aborts.
fn validate_navigation_url(url: &str) -> Result<()> {
    let scheme = url.trim().split_once(':').map(|(scheme, _)| scheme);
    let valid = scheme.is_some_and(|scheme| {
        let mut chars = scheme.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'))
            && !scheme.eq_ignore_ascii_case("localhost")
    });
    if !valid {
        return Err(crate::Error::invalid_argument(format!(
            "goto needs an absolute URL with a scheme, such as https://example.com/next; {:?} has none",
            crate::util::without_query(url)
        )));
    }
    if scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("javascript")) {
        return Err(crate::Error::invalid_argument(
            "goto refuses javascript: URLs, which run script in the current page instead of navigating; use Page::eval",
        ));
    }
    if url.len() > MAX_URL_BYTES {
        return Err(crate::Error::invalid_argument(format!(
            "the URL is {} bytes; Chrome navigates to at most {MAX_URL_BYTES} (2 MiB)",
            url.len()
        )));
    }
    Ok(())
}

/// Chrome's `url::kMaxURLChars`: a longer URL aborts the navigation.
const MAX_URL_BYTES: usize = 2 * 1024 * 1024;

/// Refuse header names and values Chrome rejects (a name that is not an
/// HTTP token, a value with a line break or NUL) before anything is sent.
pub(crate) fn validate_headers(headers: &HashMap<String, String>) -> Result<()> {
    for (name, value) in headers {
        let token = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !token {
            return Err(crate::Error::invalid_argument(format!(
                "invalid header name {name:?}: use letters, digits and !#$%&'*+-.^_`|~ only"
            )));
        }
        if value.contains(['\r', '\n', '\0']) {
            return Err(crate::Error::invalid_argument(format!(
                "invalid value for header {name}: it contains a line break or NUL"
            )));
        }
    }
    Ok(())
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Action")
            .field("kind", &self.kind())
            .field("target", &self.target())
            .finish_non_exhaustive()
    }
}
