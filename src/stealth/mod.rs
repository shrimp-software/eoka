//! Stealth layer: the human-input facade, identities, Chrome discovery and
//! the evasion script, for callers that drive Chrome partly by hand.
//!
//! Everything else here (the individual evasion scripts, the timing profile,
//! binary patching internals) is private. [`Fingerprint`] and [`HumanSpeed`]
//! are also exported at the crate root.

pub(crate) mod evasions;
pub(crate) mod fingerprint;
pub(crate) mod human;
#[cfg(feature = "patcher")]
pub(crate) mod patcher;

pub use crate::browser::discovery::find_chrome;
pub use evasions::{build_evasion_script, build_evasion_script_for};
pub use fingerprint::{random_user_agent, Fingerprint, MediaDevicesSpec, Platform, SpeechVoice};
pub use human::{Human, HumanSpeed};
#[cfg(feature = "patcher")]
pub use patcher::ChromePatcher;
