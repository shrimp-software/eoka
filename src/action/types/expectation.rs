//! Completion conditions: [`Expectation`].

use serde::{Deserialize, Serialize};

use super::{Evidence, LocatorSpec, TextMatch};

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
        /// Accept a substring instead of an exact match.
        #[serde(rename = "contains", with = "super::text_match::contains_flag")]
        #[serde(default = "super::text_match::contains_flag::default")]
        #[cfg_attr(feature = "schema", schemars(with = "bool"))]
        matching: TextMatch,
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
        /// Accept a substring instead of an exact match.
        #[serde(rename = "contains", with = "super::text_match::contains_flag")]
        #[serde(default = "super::text_match::contains_flag::default")]
        #[cfg_attr(feature = "schema", schemars(with = "bool"))]
        matching: TextMatch,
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
    /// Wait for the loaded top document's fetch/XHR requests to finish and
    /// stay idle. `WebSockets`, workers and subframes are outside this scope.
    /// A tab attached without a navigation since fails with
    /// `precondition_failed` until it navigates or reloads.
    NetworkIdle {
        /// How long no request may be active, counted from when the wait
        /// starts or, after an action, from verification.
        idle_ms: u64,
    },
}

impl std::fmt::Debug for Expectation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Expectation")
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

/// # Examples
///
/// ```no_run
/// use eoka::Expectation;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// // One condition that must become true after the click.
/// page.locator("#save").click().expect(Expectation::text("#status", "Saved")).await?;
/// // Several at once, within the action's one deadline.
/// page.locator("text:Next").click()
///     .expect(Expectation::all([
///         Expectation::url_contains("/step-2"),
///         Expectation::visible("h1"),
///     ]))
///     .await?;
/// # Ok(()) }
/// ```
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
            Self::NetworkIdle { .. } => Evidence::NetworkIdle,
        }
    }

    /// Whether [`Self::NetworkIdle`] is part of it. Only a page whose requests
    /// were followed from the start can tell, so a new tab cannot.
    pub(crate) fn needs_idle(&self) -> bool {
        match self {
            Self::NetworkIdle { .. } => true,
            Self::All { conditions } => conditions.iter().any(Self::needs_idle),
            _ => false,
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

    /// The page URL is exactly `url`. One that starts with a single `/`
    /// (`/home?tab=1`) is compared with the page's path and query, on any
    /// host, and with its fragment only if `url` has one.
    pub fn url(url: impl Into<String>) -> Self {
        Self::Url {
            value: url.into(),
            matching: TextMatch::Exact,
        }
    }

    /// The page URL contains `part`.
    pub fn url_contains(part: impl Into<String>) -> Self {
        Self::Url {
            value: part.into(),
            matching: TextMatch::Contains,
        }
    }

    /// The text of `target` is exactly `text`. Both are trimmed and each run
    /// of whitespace (line breaks, no-break spaces) compares as one space.
    pub fn text(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Text {
            target: target.into(),
            value: text.into(),
            matching: TextMatch::Exact,
        }
    }

    /// The text of `target` contains `text`, whitespace compared as in
    /// [`Expectation::text`].
    pub fn text_contains(target: impl Into<LocatorSpec>, text: impl Into<String>) -> Self {
        Self::Text {
            target: target.into(),
            value: text.into(),
            matching: TextMatch::Contains,
        }
    }

    /// The form control `target` holds `value`, or the contenteditable editor
    /// `target` holds it with its line breaks.
    pub fn value(target: impl Into<LocatorSpec>, value: impl Into<String>) -> Self {
        Self::Value {
            target: target.into(),
            value: value.into(),
        }
    }

    /// The checkbox or radio `target`, or an element with `aria-checked`, is
    /// checked (`true`) or unchecked.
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

    /// The top document has loaded and no fetch/XHR request has been active
    /// for `idle` (rounded up to a whole millisecond).
    ///
    /// Awaited alone after an action, it ignores a load that was already stuck
    /// before the action when nothing else on the page is pending.
    pub fn network_idle(idle: std::time::Duration) -> Self {
        Self::NetworkIdle {
            idle_ms: super::duration_to_ms(idle),
        }
    }

    /// Every condition holds in the same observation pass.
    pub fn all(conditions: impl IntoIterator<Item = Expectation>) -> Self {
        Self::All {
            conditions: conditions.into_iter().collect(),
        }
    }
}
