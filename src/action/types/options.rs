//! Per-action settings: [`ActionOptions`], [`ActionDefaults`] and the dispatch hook.

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};

use super::{target_wait::wait_flag, Expectation, TargetWait};

/// Text event delivery, independent of pointer pacing.
///
/// A fill or typing that names no mode types like a person
/// ([`InputMode::Human`]) in [`Mode::Stealth`](crate::Mode::Stealth), the
/// default, and at machine speed ([`InputMode::Sequential`]) in
/// [`Mode::Plain`](crate::Mode::Plain). There, a fill of a textarea with over
/// 200 line breaks goes in at once ([`InputMode::Bulk`]), and a fill of an
/// editor with several lines inserts each line at once.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InputMode {
    /// Press a key per Unicode scalar at machine speed: `keydown`,
    /// `keypress` and `keyup` around each input event, as from a keyboard
    /// (US layout codes where one exists).
    Sequential,
    /// Insert the whole string in one native input event.
    Bulk,
    /// Type like a person: click the field to focus it (select its old text
    /// with the keyboard), then a `keydown`/`keyup` pair per character (US
    /// layout codes where one exists) at irregular intervals averaging about
    /// 240ms. Text too long for that pace before the deadline (past roughly
    /// 100 characters at the 30s default) types faster, down to machine
    /// speed.
    Human,
}

/// Which page may satisfy an action's completion expectation.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Destination {
    /// Only the originating page.
    Current,
    /// A new page with the originating page as its opener.
    NewTab,
    /// The originating page or one uniquely matching new child page.
    #[default]
    CurrentOrNew,
}

/// Which command [`DispatchObserver::before_dispatch`] is about to allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DispatchPhase {
    /// The action's first preparation command (scrolling, moving the pointer
    /// to the target); announced once per action.
    Preparation,
    /// A primary input command that can change the page (a press, a key,
    /// inserted text); announced before every one.
    Input,
}

/// Persist dispatch intent before allowing any potentially mutating command.
/// Implementations must return an error when intent cannot be made durable.
pub trait DispatchObserver: Send + Sync {
    /// Persist intent before a command can execute. Called with
    /// [`DispatchPhase::Input`] before every primary command, and with
    /// [`DispatchPhase::Preparation`] once per action before its first
    /// preparation command (a human move sends many).
    ///
    /// An error refuses the command: the action fails with a `transport`
    /// error whose source is this error, and nothing more is sent.
    fn before_dispatch(&self, phase: DispatchPhase) -> ObserverFuture<'_>;
}

/// What [`DispatchObserver::before_dispatch`] returns.
pub type ObserverFuture<'a> = Pin<
    Box<
        dyn Future<Output = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>>
            + Send
            + 'a,
    >,
>;

/// One deadline includes queueing, preparation, dispatch and verification.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActionOptions {
    /// Scope of the completion expectation. Does not change the input target.
    #[serde(default)]
    pub destination: Destination,
    /// Wait for target actionability; false fails at once, without sending input, when the target is missing or not actionable.
    #[serde(
        rename = "wait_for_target",
        with = "wait_flag",
        default = "wait_flag::default"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "bool"))]
    pub target: TargetWait,
    #[serde(default = "default_timeout")]
    // Plain text on one line: this doc is also the JSON schema description,
    // where a line break would show up as a literal newline.
    /// Total action deadline in milliseconds, including queueing, from 1 to 86400000 (24 hours).
    pub timeout_ms: u64,
    #[serde(
        default = "default_missing_target",
        skip_serializing_if = "is_default_missing_target"
    )]
    /// How long to wait, in milliseconds, for a target that matches nothing before failing with `target_unavailable`; the wait restarts on navigation and lasts while the document is still loading (default 5000). Present but hidden or disabled targets wait out `timeout_ms`.
    pub missing_target_ms: u64,
    #[serde(default)]
    /// Completion condition; required for actions without an intrinsic result.
    pub expect: Option<Expectation>,
    #[serde(skip)]
    /// Optional durable intent hook, invoked before mutation.
    pub observer: Option<Arc<dyn DispatchObserver>>,
}

/// Settings shared by every action started from one page handle.
///
/// Deliberately has no expectation: an expectation describes one operation, so
/// set it per call with [`ActionCall::expect`](crate::ActionCall::expect).
#[derive(Clone)]
#[non_exhaustive]
pub struct ActionDefaults {
    /// Whether to wait for a missing or unactionable target or fail at once,
    /// without sending input.
    pub target: TargetWait,
    /// Total action deadline, including queueing (default 30s). It must be
    /// between 1ms and 24h; a sub-millisecond remainder rounds up to a whole
    /// millisecond.
    pub timeout: Duration,
    /// Optional durable intent hook, invoked before mutation.
    pub observer: Option<Arc<dyn DispatchObserver>>,
}

impl Default for ActionDefaults {
    fn default() -> Self {
        let ActionOptions {
            target,
            timeout_ms,
            observer,
            ..
        } = ActionOptions::default();
        Self {
            target,
            timeout: Duration::from_millis(timeout_ms),
            observer,
        }
    }
}

impl std::fmt::Debug for ActionDefaults {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionDefaults")
            .field("target", &self.target)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl ActionDefaults {
    /// Defaults with this total action deadline (1ms..=24h).
    ///
    /// ```
    /// use std::time::Duration;
    /// let quick = eoka::ActionDefaults::default().with_timeout(Duration::from_secs(5));
    /// assert_eq!(quick.timeout, Duration::from_secs(5));
    /// ```
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Fail at once when the target is missing or not actionable, without
    /// sending input.
    #[must_use]
    pub fn fail_fast(mut self) -> Self {
        self.target = TargetWait::FailFast;
        self
    }

    /// Invoke `observer` before each action's first mutation.
    #[must_use]
    pub fn with_observer(mut self, observer: Arc<dyn DispatchObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    pub(crate) fn options(&self) -> ActionOptions {
        ActionOptions {
            destination: Destination::default(),
            target: self.target,
            timeout_ms: duration_to_ms(self.timeout),
            missing_target_ms: default_missing_target(),
            expect: None,
            observer: self.observer.clone(),
        }
    }
}

/// Longest accepted action deadline: 24 hours, in the milliseconds of the
/// serialized [`ActionOptions::timeout_ms`]. `Duration` timeouts are checked
/// against it after rounding up to whole milliseconds.
pub const MAX_ACTION_TIMEOUT_MS: u64 = 86_400_000;

/// Whole milliseconds for an action deadline, rounding a sub-millisecond
/// remainder up so that only a zero duration becomes zero, and saturating so
/// that an oversized duration still fails the range check.
pub(crate) fn duration_to_ms(duration: Duration) -> u64 {
    let ms = duration.as_millis() + u128::from(duration.subsec_nanos() % 1_000_000 != 0);
    u64::try_from(ms).unwrap_or(u64::MAX)
}

fn default_timeout() -> u64 {
    30_000
}

fn default_missing_target() -> u64 {
    5_000
}

/// Left out of serialized options at its default, so options serialized
/// before the field existed (and the keys derived from them) stay the same.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_default_missing_target(value: &u64) -> bool {
    *value == default_missing_target()
}

impl Default for ActionOptions {
    fn default() -> Self {
        Self {
            destination: Destination::default(),
            target: TargetWait::Wait,
            timeout_ms: default_timeout(),
            missing_target_ms: default_missing_target(),
            expect: None,
            observer: None,
        }
    }
}

impl ActionOptions {
    /// Create default options with an explicit completion condition.
    pub fn expecting(expect: Expectation) -> Self {
        Self {
            expect: Some(expect),
            ..Self::default()
        }
    }

    /// Set the total deadline, including queueing and verification. It must
    /// be between 1ms and 24h; a sub-millisecond remainder rounds up to a
    /// whole millisecond.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_ms = duration_to_ms(timeout);
        self
    }

    /// Set how long a target that matches nothing is waited for (default
    /// 5s) before the action fails with `target_unavailable`. `select` waits
    /// as long for an option its drop-down lacks. Raise it for
    /// elements that appear late; the action deadline still bounds it.
    #[must_use]
    pub fn with_missing_target(mut self, wait: Duration) -> Self {
        self.missing_target_ms = duration_to_ms(wait);
        self
    }

    /// Set where the expectation may be observed.
    #[must_use]
    pub fn with_destination(mut self, destination: Destination) -> Self {
        self.destination = destination;
        self
    }

    /// Fail at once, without sending input, when the target is missing or
    /// not actionable, instead of waiting for it (the default).
    #[must_use]
    pub fn fail_fast(mut self) -> Self {
        self.target = TargetWait::FailFast;
        self
    }

    /// Set the completion condition.
    #[must_use]
    pub fn with_expect(mut self, expect: Option<Expectation>) -> Self {
        self.expect = expect;
        self
    }

    /// Set the durable intent hook, invoked before mutation.
    #[must_use]
    pub fn with_observer(mut self, observer: Arc<dyn DispatchObserver>) -> Self {
        self.observer = Some(observer);
        self
    }
}

impl std::fmt::Debug for ActionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionOptions")
            .field("timeout_ms", &self.timeout_ms)
            .field("missing_target_ms", &self.missing_target_ms)
            .field("expect", &self.expect.as_ref().map(Expectation::kind))
            .finish_non_exhaustive()
    }
}
