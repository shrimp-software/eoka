//! What a click without an expectation visibly did.
//!
//! A plain click (`ActionCall` without `.expect`) cannot prove that the
//! page reacted, but it can report what it saw in a short window after the
//! input: a navigation, a new tab, a download, a form submission, a value
//! change or a DOM change. The receipt keeps `OutcomeUnknown` and names the
//! effect in `ActionReceipt::effect`.

use std::time::Duration;

use serde_json::Value;

use super::ClickEffect;
use crate::cdp::transport::CdpEvent;

/// Records mutations and input events in a node's document; see the script.
pub(super) const ARM: &str = include_str!("effects.js");
/// Flushes pending mutation records and reads the probe's counts.
pub(super) const READ: &str = "function(){this.flush();return {pressed:this.pressed,before:this.before,after:this.after,input:this.input,submit:this.submit,quiet:this.quiet(),field:this.field()}}";

/// The longest a plain click waits for an effect.
pub(super) const WINDOW: Duration = Duration::from_millis(250);
/// After a weak effect, how long to keep looking for a stronger one.
pub(super) const SETTLE: Duration = Duration::from_millis(60);
/// How often the probe is read.
pub(super) const POLL: Duration = Duration::from_millis(10);

/// Effects in increasing order of strength; a stronger one wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Effect {
    None,
    DomChange,
    ValueChange,
    SameDocumentNavigation,
    /// Requested or scheduled but not committed: it may still be cancelled
    /// or turn into a download, so it does not end the window.
    NavigationStarted,
    FormSubmit,
    NewTab,
    Navigation,
    Download,
}

impl Effect {
    pub(super) fn public(self) -> ClickEffect {
        match self {
            Self::None => ClickEffect::None,
            Self::DomChange => ClickEffect::DomChange,
            Self::ValueChange => ClickEffect::ValueChange,
            Self::SameDocumentNavigation => ClickEffect::SameDocumentNavigation,
            Self::NavigationStarted | Self::Navigation => ClickEffect::Navigation,
            Self::FormSubmit => ClickEffect::FormSubmit,
            Self::Download => ClickEffect::Download,
            Self::NewTab => ClickEffect::NewTab,
        }
    }

    /// `self` followed by `next`: the stronger one, except that a started
    /// navigation that ends within the document (a fragment link) is a
    /// same-document navigation, not a pending load.
    pub(super) fn then(self, next: Self) -> Self {
        if self == Self::NavigationStarted && next == Self::SameDocumentNavigation {
            next
        } else {
            self.max(next)
        }
    }

    /// Strong effects end the window at once.
    pub(super) fn strong(self) -> bool {
        self >= Self::FormSubmit
    }

    /// Weak effects end the window [`SETTLE`] after they are first seen; a
    /// started navigation waits for its commit or download until the window ends.
    pub(super) fn settles(self) -> bool {
        self > Self::None && self < Self::NavigationStarted
    }
}

/// The effect a probe reading shows. DOM changes count only on a page that
/// was quiet before the input, so a busy page's own churn is not credited to
/// the click.
pub(super) fn from_probe(reading: &Value) -> Effect {
    let count = |key: &str| reading[key].as_u64().unwrap_or(0);
    if reading["pressed"] != true {
        Effect::None
    } else if count("submit") > 0 {
        Effect::FormSubmit
    } else if count("input") > 0 {
        Effect::ValueChange
    } else if count("after") > 0 && count("before") == 0 {
        Effect::DomChange
    } else {
        Effect::None
    }
}

/// Whether the page has nothing left to do that could still show an effect
/// stronger than `seen`: it has been idle since the input and has scheduled
/// nothing. A click that showed no effect counts only if it went into a text
/// field, where the focus is all it was for: elsewhere `none` tells the caller to
/// try another target, so it takes the whole [`WINDOW`]. Requests are not
/// among what a reading shows.
pub(super) fn done(seen: Effect, reading: &Value) -> bool {
    reading["quiet"] == true
        && (seen.settles() || (seen == Effect::None && reading["field"] == true))
}

/// The effect a CDP event shows for the page on `session` whose main frame
/// is `main_frame`.
pub(super) fn from_event(message: &CdpEvent, session: &str, main_frame: &str) -> Effect {
    let CdpEvent {
        method,
        params,
        session_id,
    } = message;
    if method == "Browser.downloadWillBegin"
        || (method == "Page.downloadWillBegin"
            && session_id.as_ref().map(crate::SessionId::as_str) == Some(session))
    {
        return if params["frameId"] == main_frame {
            Effect::Download
        } else {
            Effect::None
        };
    }
    if session_id.as_ref().map(crate::SessionId::as_str) != Some(session) {
        return Effect::None;
    }
    match method.as_str() {
        // pushState also starts loading, so frameStartedLoading proves nothing.
        "Page.frameRequestedNavigation" | "Page.frameScheduledNavigation"
            if params["frameId"] == main_frame =>
        {
            Effect::NavigationStarted
        }
        "Page.frameNavigated" if params["frame"]["parentId"].is_null() => Effect::Navigation,
        "Page.navigatedWithinDocument" if params["frameId"] == main_frame => {
            Effect::SameDocumentNavigation
        }
        "Page.windowOpen" => Effect::NewTab,
        _ => Effect::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(method: &str, params: Value, session: Option<&str>) -> CdpEvent {
        CdpEvent {
            method: method.into(),
            params,
            session_id: session.map(Into::into),
        }
    }

    #[test]
    fn probe_readings_credit_only_what_followed_the_press() {
        let reading = |pressed, before, after, input, submit| {
            from_probe(
                &json!({"pressed":pressed,"before":before,"after":after,"input":input,"submit":submit}),
            )
        };
        assert_eq!(reading(false, 0, 5, 1, 1), Effect::None);
        assert_eq!(reading(true, 0, 0, 0, 0), Effect::None);
        assert_eq!(reading(true, 0, 3, 0, 0), Effect::DomChange);
        assert_eq!(reading(true, 2, 3, 0, 0), Effect::None, "busy page");
        assert_eq!(reading(true, 2, 3, 1, 0), Effect::ValueChange);
        assert_eq!(reading(true, 0, 3, 1, 1), Effect::FormSubmit);
        assert_eq!(from_probe(&Value::Null), Effect::None);
    }

    #[test]
    fn a_quiet_page_ends_the_window_unless_the_click_seems_to_have_missed() {
        let reading = |quiet, field| json!({"quiet":quiet,"field":field});
        assert!(done(Effect::ValueChange, &reading(true, false)));
        assert!(!done(Effect::ValueChange, &reading(false, false)));
        assert!(done(Effect::None, &reading(true, true)));
        assert!(!done(Effect::None, &reading(false, true)));
        assert!(!done(Effect::None, &reading(true, false)));
        assert!(!done(Effect::NavigationStarted, &reading(true, true)));
        assert!(!done(Effect::None, &Value::Null));
    }

    #[test]
    fn events_map_to_effects_for_this_page_only() {
        let own = Some("s1");
        assert_eq!(
            from_event(
                &event(
                    "Page.frameRequestedNavigation",
                    json!({"frameId":"main"}),
                    own
                ),
                "s1",
                "main"
            ),
            Effect::NavigationStarted
        );
        assert_eq!(
            from_event(
                &event(
                    "Page.frameScheduledNavigation",
                    json!({"frameId":"main"}),
                    own
                ),
                "s1",
                "main"
            ),
            Effect::NavigationStarted
        );
        assert_eq!(
            from_event(
                &event("Page.frameStartedLoading", json!({"frameId":"main"}), own),
                "s1",
                "main"
            ),
            Effect::None,
            "pushState starts loading too"
        );
        assert_eq!(
            from_event(
                &event("Page.frameNavigated", json!({"frame":{"id":"main"}}), own),
                "s1",
                "main"
            ),
            Effect::Navigation
        );
        assert_eq!(
            from_event(
                &event(
                    "Page.frameNavigated",
                    json!({"frame":{"id":"c","parentId":"main"}}),
                    own
                ),
                "s1",
                "main"
            ),
            Effect::None
        );
        assert_eq!(
            from_event(
                &event(
                    "Page.navigatedWithinDocument",
                    json!({"frameId":"main"}),
                    own
                ),
                "s1",
                "main"
            ),
            Effect::SameDocumentNavigation
        );
        assert_eq!(
            from_event(&event("Page.windowOpen", json!({}), own), "s1", "main"),
            Effect::NewTab
        );
        assert_eq!(
            from_event(
                &event("Page.windowOpen", json!({}), Some("other")),
                "s1",
                "main"
            ),
            Effect::None
        );
        assert_eq!(
            from_event(
                &event("Browser.downloadWillBegin", json!({"frameId":"main"}), None),
                "s1",
                "main"
            ),
            Effect::Download
        );
    }

    #[test]
    fn stronger_effects_win_and_strong_ones_end_the_window() {
        assert!(!Effect::SameDocumentNavigation.strong() && !Effect::NavigationStarted.strong());
        assert_eq!(
            Effect::NavigationStarted.public(),
            Effect::Navigation.public()
        );
        assert!(Effect::Download > Effect::Navigation);
        // A fragment link requests a navigation that stays in the document.
        assert_eq!(
            Effect::NavigationStarted.then(Effect::SameDocumentNavigation),
            Effect::SameDocumentNavigation
        );
        assert_eq!(
            Effect::SameDocumentNavigation.then(Effect::NavigationStarted),
            Effect::NavigationStarted
        );
        assert_eq!(
            Effect::FormSubmit.then(Effect::SameDocumentNavigation),
            Effect::FormSubmit
        );
        assert!(Effect::DomChange.settles() && !Effect::NavigationStarted.settles());
        assert!(!Effect::None.settles());
        assert!(Effect::FormSubmit.strong() && Effect::Navigation.strong());
        assert_eq!(Effect::None.public(), ClickEffect::None);
    }
}
