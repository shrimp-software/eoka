//! [`TargetWait`]: what an action does while its target is missing or not
//! actionable.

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

super::text_match::bool_flag! {
    /// The `wait_for_target: bool` wire form (missing: [`TargetWait::Wait`]).
    wait_flag: TargetWait { true => Wait, false => FailFast, missing => Wait }
}
