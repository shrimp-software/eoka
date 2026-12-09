//! The one action builder behind every action method.

use std::{collections::HashMap, future::Future, future::IntoFuture, pin::Pin, time::Duration};

use super::{Action, ActionOptions, ActionReceipt, Destination, Expectation};
use crate::{Error, Page, Result};

type ActionFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// One action, run when awaited: what every action method on [`Page`],
/// [`Locator`](crate::Locator) and [`Element`](crate::Element) returns.
///
/// ```no_run
/// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
/// use eoka::Expectation;
/// use std::time::Duration;
///
/// page.locator("#email").fill("user@example.com").await?;
/// page.locator("role:button:Log in")
///     .click()
///     .human()
///     .expect(Expectation::text_contains("#welcome", "Welcome back"))
///     .timeout(Duration::from_secs(10))
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// Without an expectation, a successful `.await` proves only that the input was
/// dispatched to an actionable target: the receipt's outcome is
/// [`OutcomeUnknown`](crate::ActionOutcome::OutcomeUnknown), unless the action
/// verifies its own result (fill, select, upload, focus, hover, scroll,
/// navigation). Use [`expect`](Self::expect) to prove the page reacted, or
/// [`strict`](Self::strict) to require that proof. Actions are never replayed
/// after dispatch. A click without an expectation names what it visibly did
/// in [`ActionReceipt::effect`], after watching the page for up to 250ms.
///
/// `press_key` has no target, so it succeeds even if nothing handles the key.
/// Typing without a target fails unless an editable element has focus. Input
/// that opens a JavaScript dialog ends the action when the dialog opens,
/// unless [`dialog`](Self::dialog) says how to answer it.
#[must_use = "actions do nothing until awaited"]
///
/// # Examples
///
/// ```no_run
/// use eoka::Expectation;
/// use std::time::Duration;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// // Dispatch only: the receipt says what was seen, not what was proven.
/// let receipt = page.locator("#menu").click().await?;
/// println!("{:?} {:?}", receipt.outcome, receipt.effect);
///
/// // Proven: Ok means the status text appeared within 5s.
/// page.locator("#submit").click()
///     .expect(Expectation::text("#status", "Done"))
///     .timeout(Duration::from_secs(5))
///     .await?;
/// # Ok(()) }
/// ```
///
/// # Cancellation
///
/// Dropping the future (a `tokio::select!` branch that lost, an outer
/// `tokio::time::timeout`, an aborted task) stops the action at its next
/// await point; nothing is retried and no receipt is produced:
///
/// - Before dispatch, nothing reached the page; input reservations are
///   released at once.
/// - A CDP command already written to the socket is not recalled: Chrome may
///   still apply that input. A [`DispatchObserver`](crate::DispatchObserver),
///   if set, was called before the input was sent, so a durable caller knows
///   the outcome is uncertain.
/// - Held input (a pressed mouse button or key, a drag in progress) is
///   released by a background task, bounded to 5s, that keeps the page's
///   action gate until it ends, so the next action on that page waits for the
///   release. If the release fails, later actions on the page fail with
///   `input_state` until [`Page::release_all_inputs`](crate::Page::release_all_inputs)
///   succeeds.
/// - Watchers (new-tab destination, click effects, event subscriptions) are
///   dropped with the future; no background task outlives it except that
///   bounded release.
///
/// Prefer [`timeout`](Self::timeout) over an outer timeout: it ends the action
/// the same way, but returns an error with a receipt that says whether input
/// was dispatched.
pub struct ActionCall {
    page: Page,
    action: Action,
    options: ActionOptions,
    /// For an element handle: the page document it was found in.
    document: Option<u64>,
    human: bool,
    strict: bool,
    /// An argument error raised when the call is awaited, before anything is sent.
    invalid: Option<Error>,
}

impl ActionCall {
    pub(crate) fn new(page: &Page, action: Action) -> Self {
        Self {
            page: page.clone(),
            action,
            options: page.action_options(),
            document: None,
            human: false,
            strict: false,
            invalid: None,
        }
    }

    /// A call that fails with `error` when awaited, before anything is sent.
    pub(crate) fn invalid(page: &Page, action: Action, error: Error) -> Self {
        let mut call = Self::new(page, action);
        call.invalid = Some(error);
        call
    }

    /// Edit the navigation this call performs; any other action is refused
    /// when awaited.
    fn navigation(
        mut self,
        edit: impl FnOnce(&mut Option<String>, &mut HashMap<String, String>),
    ) -> Self {
        match &mut self.action {
            Action::Navigate {
                referrer, headers, ..
            } => edit(referrer, headers),
            other => {
                let kind = other.kind();
                self.invalid.get_or_insert_with(|| {
                    Error::invalid_argument(format!("{kind} is not a navigation"))
                });
            }
        }
        self
    }

    /// Send `referrer` as the navigation's `Referer` ([`Page::goto`] only).
    pub fn referrer(self, referrer: impl Into<String>) -> Self {
        let referrer = referrer.into();
        self.navigation(|slot, _| *slot = Some(referrer))
    }

    /// Send these HTTP headers with this navigation only ([`Page::goto`]
    /// only). They are set before navigating and cleared to an empty map
    /// afterwards, including on error or cancellation; earlier headers are not
    /// restored. Navigation and header changes on one target are serialized.
    /// Cancelled cleanup continues in the background for up to five seconds;
    /// later commands wait for it and report any failure until
    /// [`Page::set_extra_headers`] with an empty map recovers the target.
    pub fn headers<K: Into<String>, V: Into<String>>(
        self,
        headers: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let added: Vec<(String, String)> = headers
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        self.navigation(|_, slot| slot.extend(added))
    }

    /// An element's action: refused once the page has left `document`.
    pub(crate) fn pinned(mut self, document: u64) -> Self {
        self.document = Some(document);
        self
    }

    /// Require this condition to become true after dispatch, for this call only.
    /// It must not already hold, so that it proves a new result.
    pub fn expect(mut self, expect: Expectation) -> Self {
        self.options.expect = Some(expect);
        self
    }

    /// Set the total deadline, including queueing and verification. It must be
    /// between 1ms and 24h; a sub-millisecond remainder rounds up to a whole
    /// millisecond, and zero is rejected with `invalid_timeout`.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.options.timeout_ms = super::types::duration_to_ms(timeout);
        self
    }

    /// Set where the expectation may be observed. Does not change the input target.
    pub fn destination(mut self, destination: Destination) -> Self {
        self.options.destination = destination;
        self
    }

    /// Move, click and type like a person: [`Pace::Human`](crate::Pace) for
    /// clicks and hovers, [`InputMode::Human`](crate::InputMode) for fills and
    /// typing (about 240ms a character, so raise the timeout for long text).
    /// Other actions fail with `invalid_argument` before dispatch.
    pub fn human(mut self) -> Self {
        self.human = true;
        self
    }

    /// Fail with `expectation_required` before dispatch when a click, typing,
    /// key press, submit or drag has no expectation, instead of returning an
    /// `OutcomeUnknown` receipt.
    pub fn strict(mut self) -> Self {
        self.strict = true;
        self
    }

    /// Answer each JavaScript dialog (alert, confirm, prompt, beforeunload)
    /// this action opens with `response`, and carry on verifying it. The
    /// receipt's [`dialog`](crate::ActionReceipt::dialog) names the last kind
    /// answered.
    ///
    /// Without it a dialog is left open and the action ends as soon as it
    /// opens: a click, typing, key press, submit or drag without an
    /// expectation returns `OutcomeUnknown` with
    /// [`ActionReceipt::dialog`](crate::ActionReceipt::dialog) set; any other
    /// action fails with [`ErrorCode::DialogOpen`](crate::ErrorCode::DialogOpen),
    /// since the page cannot show its result until the dialog is answered.
    /// Read it with [`Page::dialog`] and answer it with [`Page::handle_dialog`].
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// use eoka::{DialogResponse, Expectation};
    ///
    /// page.locator("#delete")
    ///     .click()
    ///     .dialog(DialogResponse::Accept) // the "Are you sure?" confirm()
    ///     .expect(Expectation::text("#status", "Deleted"))
    ///     .await?;
    /// # Ok(()) }
    /// ```
    pub fn dialog(mut self, response: crate::DialogResponse) -> Self {
        self.options.dialog = Some(response);
        self
    }

    /// Replace every option at once, including the expectation, the
    /// actionability wait and the durable dispatch observer.
    pub fn options(mut self, options: ActionOptions) -> Self {
        self.options = options;
        self
    }
}

impl IntoFuture for ActionCall {
    type Output = Result<ActionReceipt>;
    type IntoFuture = ActionFuture<ActionReceipt>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            if let Some(error) = self.invalid {
                return Err(error);
            }
            let mut action = self.action;
            if self.human {
                action.humanize()?;
            }
            self.page
                .run_action(action, self.options, !self.strict, self.document)
                .await
        })
    }
}
