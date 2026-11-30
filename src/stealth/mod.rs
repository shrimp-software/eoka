//! Stealth Layer
//!
//! All the anti-detection components:
//! - Binary patcher (Aho-Corasick based)
//! - JavaScript evasion scripts
//! - Human-like interaction simulation
//! - Fingerprint generation

pub mod evasions;
pub(crate) mod fingerprint;
pub(crate) mod human;
pub(crate) mod patcher;

pub use crate::browser::discovery::find_chrome;
pub use evasions::{build_evasion_script, build_evasion_script_for};
pub use fingerprint::{random_user_agent, Fingerprint, MediaDevicesSpec, Platform, SpeechVoice};
pub use human::{Human, HumanSpeed};
pub use patcher::ChromePatcher;
