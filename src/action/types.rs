//! The serializable action vocabulary, split by concern; every item is
//! re-exported here so the public paths stay `eoka::Action`, `eoka::LocatorSpec`, ...

mod action;
mod expectation;
mod legacy;
mod locator_spec;
mod options;
mod receipt;
mod shorthand;
mod target_wait;
#[cfg(test)]
mod tests;
mod text_match;

pub(crate) use action::validate_headers;
pub use action::{Action, ClickCount, OptionMatch, Pace};
pub use expectation::Expectation;
pub(crate) use locator_spec::{validate_query, ARIA_ROLES};
pub use locator_spec::{LocatorQuery, LocatorSpec};
pub(crate) use options::duration_to_ms;
pub use options::{
    ActionDefaults, ActionOptions, Destination, DispatchObserver, DispatchPhase, InputMode,
    ObserverFuture, MAX_ACTION_TIMEOUT_MS,
};
pub use receipt::{ActionKind, ActionOutcome, ActionReceipt, ClickEffect, DispatchState, Evidence};
pub use target_wait::TargetWait;
pub use text_match::TextMatch;
