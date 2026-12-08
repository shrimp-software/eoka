//! [`TargetWait`]: what an action does while its target is missing or not
//! actionable.

use serde::{Deserialize, Deserializer, Serializer};

/// What an action does while its target is missing or not actionable.
///
/// On the wire (JSON) options keep their `wait_for_target` flag, so
/// serialized options read the same as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum TargetWait {
    /// Wait for the target, within the action deadline (missing targets for
    /// [`ActionOptions::missing_target_ms`](crate::ActionOptions::missing_target_ms)).
    #[default]
    Wait,
    /// Fail at once, without sending input.
    FailFast,
}

/// The `wait_for_target: bool` wire form (missing: [`TargetWait::Wait`]).
pub(super) mod wait_flag {
    use super::{Deserialize, Deserializer, Serializer, TargetWait};

    pub(in crate::action::types) fn default() -> TargetWait {
        TargetWait::Wait
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's `with` passes the field by reference"
    )]
    pub(in crate::action::types) fn serialize<S: Serializer>(
        target: &TargetWait,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(*target == TargetWait::Wait)
    }

    pub(in crate::action::types) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<TargetWait, D::Error> {
        Ok(if bool::deserialize(deserializer)? {
            TargetWait::Wait
        } else {
            TargetWait::FailFast
        })
    }
}
