//! What an action did: [`ActionReceipt`] and the enums it is made of.

use std::fmt;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::TargetId;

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

/// Generates a `snake_case` enum with `as_str` and `Display`, whose serde
/// form is the same string.
macro_rules! kinds {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$meta])*
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$doc])* #[serde(rename = $text)] $variant,)+
        }

        impl $name {
            /// The stable `snake_case` form, as serialized.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

kinds! {
    /// The kind of an [`crate::Action`], without its values; see
    /// [`crate::Action::kind`].
    ActionKind {
        /// A single click.
        Click => "click",
        /// A double click.
        DoubleClick => "double_click",
        /// Pointer hover.
        Hover => "hover",
        /// Replace a control's value.
        Fill => "fill",
        /// Type into a target, or into the focused element without one.
        /// Receipts of eoka 0.26 and earlier said `insert_text` for the latter.
        #[serde(alias = "insert_text")]
        Type => "type",
        /// Select options by value or label. Receipts of eoka 0.26 and
        /// earlier said `select_option` or `select_text`.
        #[serde(alias = "select_option", alias = "select_text")]
        Select => "select",
        /// Set a file input's files.
        Upload => "upload",
        /// Press a key or chord.
        PressKey => "press_key",
        /// Submit a form.
        Submit => "submit",
        /// Focus an element.
        Focus => "focus",
        /// Scroll an element into view.
        ScrollIntoView => "scroll_into_view",
        /// Drag from one point to another.
        Drag => "drag",
        /// Navigate to a URL.
        Navigate => "navigate",
        /// Reload the page.
        Reload => "reload",
        /// Move through history by an offset.
        History => "history",
        /// Go back one history entry.
        Back => "back",
        /// Go forward one history entry.
        Forward => "forward",
    }
}

kinds! {
    /// What proved an action complete: the intrinsic result eoka checked, or
    /// the kind of the expectation that held. Never carries page values.
    Evidence {
        /// The new document reached readiness after a navigation, or a
        /// `document_ready` expectation held.
        DocumentReady => "document_ready",
        /// A download began.
        DownloadStarted => "download_started",
        /// The control already held the requested result; nothing was sent.
        AlreadySatisfied => "already_satisfied",
        /// Every condition of an `all` expectation held.
        All => "all",
        /// An `enabled` expectation held.
        Enabled => "enabled",
        /// The target read back as focused, or a `focused` expectation held.
        Focused => "focused",
        /// The pointer read back as over the target.
        Hovered => "hovered",
        /// The target read back as inside the viewport (the wire keeps the
        /// page property's name).
        InViewport => "inViewport",
        /// A `url` expectation held.
        Url => "url",
        /// A `visible` expectation held.
        Visible => "visible",
        /// A `hidden` expectation held.
        Hidden => "hidden",
        /// A `text` expectation held.
        Text => "text",
        /// The control's value read back as requested, or a `value`
        /// expectation held.
        Value => "value",
        /// A `checked` expectation held.
        Checked => "checked",
        /// The requested options read back as selected, or a `selected`
        /// expectation held.
        Selected => "selected",
        /// The file input read back the requested files.
        Files => "files",
        /// A `network_idle` expectation held.
        NetworkIdle => "network_idle",
    }
}

kinds! {
    /// What a click without an expectation visibly did in a short window
    /// after dispatch. A hint for exploration, never proof of completion.
    ClickEffect {
        /// Nothing observable.
        None => "none",
        /// The DOM changed.
        DomChange => "dom_change",
        /// A control's value changed.
        ValueChange => "value_change",
        /// A same-document navigation (history API or fragment).
        SameDocumentNavigation => "same_document_navigation",
        /// A navigation started or committed.
        Navigation => "navigation",
        /// A form was submitted.
        FormSubmit => "form_submit",
        /// A download began.
        Download => "download",
        /// A new tab opened.
        NewTab => "new_tab",
    }
}

/// Evidence about an action, deliberately excluding input values and page
/// text. Times serialize as Unix milliseconds (`started_at_ms`,
/// `finished_at_ms`) and the duration as `elapsed_ms`.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActionReceipt {
    /// Page that satisfied the completion expectation, if known.
    #[serde(default)]
    pub destination_target_id: Option<TargetId>,
    /// When the action was admitted.
    #[serde(rename = "started_at_ms", with = "unix_ms")]
    #[cfg_attr(feature = "schema", schemars(with = "u64"))]
    pub started_at: SystemTime,
    /// When this receipt was produced.
    #[serde(rename = "finished_at_ms", with = "unix_ms")]
    #[cfg_attr(feature = "schema", schemars(with = "u64"))]
    pub finished_at: SystemTime,
    /// Native GUID observed for a download expectation.
    pub download_guid: Option<crate::DownloadId>,
    /// Action kind, without submitted values.
    pub action: ActionKind,
    /// Chrome target identifier.
    pub target_id: TargetId,
    /// Conservative classification of the result.
    pub outcome: ActionOutcome,
    /// Evidence about primary command dispatch.
    pub dispatch: DispatchState,
    /// Whether focus, scrolling, or other preparatory input may have run.
    pub preparation_may_have_executed: bool,
    /// What proved completion; `Some` exactly when `outcome` is
    /// `VerifiedComplete`.
    pub verification: Option<Evidence>,
    /// Elapsed wall-clock time.
    #[serde(rename = "elapsed_ms", with = "millis")]
    #[cfg_attr(feature = "schema", schemars(with = "u64"))]
    pub elapsed: Duration,
    /// Whether the intrinsic result required no mutation.
    pub already_satisfied: bool,
    /// Whether input release is continuing after return.
    pub cleanup_pending: bool,
    /// What a click without an expectation visibly did; absent otherwise.
    #[serde(default)]
    pub effect: Option<ClickEffect>,
    /// The kind of JavaScript dialog the action opened, if any: still open
    /// unless [`ActionCall::dialog`](crate::ActionCall::dialog) answered it
    /// (read it with [`Page::dialog`](crate::Page::dialog)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<crate::DialogKind>,
}

/// # Examples
///
/// ```no_run
/// use eoka::{ActionOutcome, DispatchState, Expectation};
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// let receipt = page.locator("#buy").click().expect(Expectation::visible("#thanks")).await?;
/// assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
/// println!("took {:?}", receipt.elapsed);
///
/// // A failed action still carries what happened.
/// if let Err(error) = page.locator("#buy").click().expect(Expectation::visible("#thanks")).await {
///     if let Some(receipt) = error.receipt() {
///         let maybe_sent = receipt.dispatch != DispatchState::NotSent;
///         println!("{}: input may have landed: {maybe_sent}", error.code());
///     }
/// }
/// # Ok(()) }
/// ```
impl ActionReceipt {
    /// A receipt for `action` on the page `target_id` that has not dispatched
    /// anything yet; the runner fills in the rest.
    pub(crate) fn new(action: ActionKind, target_id: impl Into<TargetId>) -> Self {
        Self {
            destination_target_id: None,
            started_at: SystemTime::UNIX_EPOCH,
            finished_at: SystemTime::UNIX_EPOCH,
            download_guid: None,
            action,
            target_id: target_id.into(),
            outcome: ActionOutcome::NotDispatched,
            dispatch: DispatchState::NotSent,
            preparation_may_have_executed: false,
            verification: None,
            elapsed: Duration::ZERO,
            already_satisfied: false,
            cleanup_pending: false,
            effect: None,
            dialog: None,
        }
    }
}

/// A [`Duration`] as whole milliseconds.
mod millis {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(value: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(u64::try_from(value.as_millis()).unwrap_or(u64::MAX))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        u64::deserialize(d).map(Duration::from_millis)
    }
}

/// A [`SystemTime`] as Unix milliseconds; times before the epoch are 0.
mod unix_ms {
    use std::time::{Duration, SystemTime};

    use serde::{Deserialize, Deserializer, Serializer};

    #[cfg_attr(
        windows,
        expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "serde's serialize_with passes a reference; SystemTime is 8 bytes only on Windows"
        )
    )]
    pub(super) fn serialize<S: Serializer>(value: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        let since = value
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        super::millis::serialize(&since, s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        let ms = u64::deserialize(d)?;
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_millis(ms))
            .ok_or_else(|| serde::de::Error::custom("timestamp out of range"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire form keeps the `_ms` fields and plain strings it had when
    /// these were `u64`s and `String`s.
    #[test]
    fn receipt_wire_shape_is_unchanged() {
        let mut receipt = ActionReceipt::new(ActionKind::DoubleClick, "t");
        receipt.started_at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_700);
        receipt.finished_at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_950);
        receipt.elapsed = Duration::from_millis(250);
        receipt.outcome = ActionOutcome::VerifiedComplete;
        receipt.verification = Some(Evidence::DocumentReady);
        receipt.effect = Some(ClickEffect::SameDocumentNavigation);
        let json = serde_json::to_value(&receipt).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "destination_target_id": null,
                "started_at_ms": 1_700,
                "finished_at_ms": 1_950,
                "download_guid": null,
                "action": "double_click",
                "target_id": "t",
                "outcome": "verified_complete",
                "dispatch": "not_sent",
                "preparation_may_have_executed": false,
                "verification": "document_ready",
                "elapsed_ms": 250,
                "already_satisfied": false,
                "cleanup_pending": false,
                "effect": "same_document_navigation",
            })
        );
        let back: ActionReceipt = serde_json::from_value(json).unwrap();
        assert_eq!(back.started_at, receipt.started_at);
        assert_eq!(back.elapsed, receipt.elapsed);
        assert_eq!(back.action, ActionKind::DoubleClick);
        assert_eq!(back.effect, Some(ClickEffect::SameDocumentNavigation));
    }

    #[test]
    fn kinds_display_as_their_wire_form() {
        for kind in [ActionKind::ScrollIntoView, ActionKind::Type] {
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(kind.to_string())
            );
        }
        assert_eq!(Evidence::AlreadySatisfied.as_str(), "already_satisfied");
        assert_eq!(ClickEffect::NewTab.to_string(), "new_tab");
    }

    #[test]
    fn kinds_of_older_receipts_still_deserialize() {
        for (old, kind) in [
            ("insert_text", ActionKind::Type),
            ("select_option", ActionKind::Select),
            ("select_text", ActionKind::Select),
        ] {
            assert_eq!(
                serde_json::from_value::<ActionKind>(serde_json::json!(old)).unwrap(),
                kind
            );
        }
    }
}
