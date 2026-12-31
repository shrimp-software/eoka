use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, SystemTime},
};

use futures_util::future::Either;
use serde_json::Value;
use tokio::sync::{broadcast, OwnedMutexGuard};
use tokio::time::Instant;

use super::{
    code_boxes,
    destination::DestinationWatch,
    dispatch::Dispatch,
    effects::{self, Effect},
    locator::{is_pinned, resolve_settled, Look, Node, Pick, Unread},
    perform::{self, Back, Verification},
    reformat::{emptied, reformatted},
    url_match::url_matches,
    *,
};
use crate::{
    cdp::transport::CdpEvent,
    error::classify::{document_gone, is_navigation_race, target_left},
    page::ActionInput,
    util::{is_unseen, LockExt},
    Error, ErrorCode, LocatorSpec, Page, Result,
};

/// How long a filled value must stay unchanged and wrong before fill reports
/// [`ErrorCode::ValueMismatch`].
const VALUE_SETTLE: Duration = Duration::from_millis(750);

/// How long the filled value in the page's own format must stay unchanged. The
/// exact value is not waited for at all.
const FORMAT_SETTLE: Duration = Duration::from_millis(100);

/// Sets a timer to learn its number, and leaves out the ones eoka set. A
/// frame with the focus may have taken the input, so its host counts none.
const TIMERS_SET: &str = "() => { const id = setTimeout(() => {}); clearTimeout(id); globalThis.__eoka_timers = (globalThis.__eoka_timers || 0) + 1; return /^I?FRAME$/.test(document.activeElement?.tagName) ? null : id - globalThis.__eoka_timers; }";

/// How long a page whose response broke off may still turn into a finished
/// one, because a script on it navigates or writes the document anew.
const CUT_OFF_GRACE: Duration = Duration::from_millis(500);

/// How often back and forward look whether the tab is at their history entry,
/// which may be one that an iframe made.
const ENTRY_CHECK: Duration = Duration::from_millis(150);

/// The phase of a `select` that waits for its option to load.
const OPTION_MISSING: &str = "preparation: option not in the drop-down";

struct Cleanup {
    gate: Option<OwnedMutexGuard<()>>,
    input: Option<ActionInput>,
    state: Arc<ActionState>,
    dispatch: Arc<Dispatch>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let Some(mut input) = self.input.take() else {
            return;
        };
        if self.dispatch.state() == DispatchState::NotSent {
            input.discard_unsent_reservations();
        }
        if !input.has_held_input() {
            return;
        }
        let gate = self.gate.take();
        let state = self.state.clone();
        state.cleanup_failed.store(true, Ordering::Release);
        crate::util::spawn_detached(async move {
            // Behind an open dialog the release would wait unanswered; it
            // is bounded from when the page can take it.
            let session = input.session().clone();
            session
                .transport()
                .dialog_gone(session.session_id().as_str())
                .await;
            let succeeded = matches!(
                tokio::time::timeout(Duration::from_secs(5), input.cleanup()).await,
                Ok(Ok(()))
            );
            if !succeeded {
                input.note_leftover();
            }
            state.cleanup_failed.store(!succeeded, Ordering::Release);
            drop(input);
            drop(gate);
        });
    }
}

impl Cleanup {
    fn input(&mut self) -> Result<&mut ActionInput> {
        self.input
            .as_mut()
            .ok_or_else(|| Error::cdp_msg("Action input missing"))
    }

    /// `action` went through: the page may draw its form anew for it.
    fn note_acted(&mut self, action: &Action) -> Result<()> {
        if matches!(
            action,
            Action::Click { .. }
                | Action::Select { .. }
                | Action::PressKey { .. }
                | Action::Upload { .. }
        ) {
            self.input()?.note_acted();
        }
        Ok(())
    }
}

impl Page {
    /// Run any [`Action`] (built from data, such as an agent's JSON) through
    /// the same [`ActionCall`](crate::ActionCall) builder every action method
    /// returns: `.expect(..)`, `.strict()`, `.human()`, `.timeout(..)` and
    /// `.options(..)` apply as they do to `locator.click()`.
    ///
    /// ```no_run
    /// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
    /// use eoka::{Action, Expectation};
    ///
    /// page.act(Action::click("#save"))
    ///     .expect(Expectation::text("#status", "Saved"))
    ///     .strict()
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Cancellation
    ///
    /// Dropping the future ends the action as described for
    /// [`ActionCall`](crate::ActionCall#cancellation): unsent input is
    /// discarded, sent input is not recalled, and held input is released in
    /// the background (bounded, holding the page's action gate) before the
    /// next action on the page runs.
    pub fn act(&self, action: Action) -> crate::ActionCall {
        crate::ActionCall::new(self, action)
    }

    pub(crate) async fn run_action(
        &self,
        mut action: Action,
        options: ActionOptions,
        exploratory: bool,
        document: Option<u64>,
    ) -> Result<ActionReceipt> {
        action.default_pace(self.config.stealth().is_some());
        let started = Instant::now();
        let dispatch = Arc::new(Dispatch::new(
            options.observer.clone(),
            (started + Duration::from_millis(options.timeout_ms)).into_std(),
        ));
        let target = action.target().map(describe_target);
        let mut receipt = ActionReceipt::new(action.kind(), self.target_id());
        receipt.started_at = SystemTime::now();
        let mut cleanup = Cleanup {
            gate: None,
            input: None,
            state: self.session().action_state(),
            dispatch: dispatch.clone(),
        };
        let seen = Seen::default();
        let execution = async {
            let mut destination_watch = self
                .admit(&action, &options, exploratory, &mut cleanup)
                .await?;
            dispatch.note("preparation");
            cleanup.input = Some(ActionInput::acquire(self.session()).await?);
            let download_frames = if matches!(options.expect, Some(Expectation::DownloadStarted)) {
                self.download_frames().await?
            } else {
                Vec::new()
            };
            let main_frame = self.main_frame_before(&action, &dispatch).await?;
            let mut events = self.session().transport().events();
            // A plain click reports what it visibly did; see `effects`.
            let probe =
                exploratory && options.expect.is_none() && matches!(action, Action::Click { .. });
            let performed = self.prepare_and_perform(
                &action,
                (options.target == TargetWait::Wait)
                    .then(|| Duration::from_millis(options.missing_target_ms)),
                probe,
                &dispatch,
                document,
                &mut cleanup,
            );
            let (node, verification) = Box::pin(performed).await?;

            receipt.already_satisfied = matches!(verification, Verification::Noop);
            dispatch.note("verification");
            let intrinsic = self
                .verify_intrinsic(
                    &action,
                    node.as_ref(),
                    verification,
                    options.expect.as_ref(),
                    &mut events,
                    &main_frame,
                )
                .await;
            (receipt.verification, receipt.effect) = match intrinsic {
                Err(error) => self.left_by_input(error, &action, &options).await?,
                Ok(seen) => seen,
            };
            if let Some(Expectation::DownloadStarted) = &options.expect {
                receipt.download_guid = await_download(&mut events, download_frames).await?;
                receipt.verification = Some(Evidence::DownloadStarted);
            } else if let Some(expect) = &options.expect {
                let target = self
                    .await_expectation(expect, destination_watch.as_mut(), &seen)
                    .await?;
                receipt.destination_target_id = Some(target.into());
                receipt.verification = Some(expect.evidence());
            }
            cleanup.input()?.cleanup().await?;
            cleanup.input.take();
            receipt.outcome = if receipt.verification.is_some() {
                ActionOutcome::VerifiedComplete
            } else {
                ActionOutcome::OutcomeUnknown
            };
            if let (true, None, Some(node)) = (probe, &receipt.verification, &node) {
                let deadline = started + Duration::from_millis(options.timeout_ms);
                let effect = self
                    .observe_effect(node, &mut events, &main_frame.id, deadline)
                    .await;
                receipt.effect = Some(effect.public());
            }
            Ok(())
        };
        let result = tokio::time::timeout(
            Duration::from_millis(options.timeout_ms.min(MAX_ACTION_TIMEOUT_MS)),
            self.watch_dialogs(execution, &dispatch),
        )
        .await
        .unwrap_or_else(|_| Ok(Err(self.timed_out(&dispatch, &seen, target.as_deref()))));
        let result = result.unwrap_or_else(|dialog| {
            left_open(&mut receipt, &action, &options, &dispatch, &dialog)
        });
        let held = cleanup
            .input
            .as_ref()
            .is_some_and(ActionInput::has_held_input);
        settle(receipt, started, &dispatch, held, result)
    }

    /// Runs `execution` until it ends or a JavaScript dialog opens on this
    /// page. A dialog that opens once the action has started sending input is
    /// this action's: `execution` is dropped and the dialog returned as `Err`.
    /// One that opens before (one already open when the action starts
    /// included) is not: it is left open and the action fails at once.
    async fn watch_dialogs(
        &self,
        execution: impl std::future::Future<Output = Result<()>>,
        dispatch: &Dispatch,
    ) -> std::result::Result<Result<()>, crate::JavaScriptDialog> {
        let transport = self.session().transport();
        let session = self.session().session_id().as_str();
        let execution = std::pin::pin!(execution);
        let opened = std::pin::pin!(transport.dialog_opened(session));
        match futures_util::future::select(execution, opened).await {
            Either::Left((result, _)) => Ok(result),
            Either::Right((dialog, _)) => {
                if dispatch.prepared() || dispatch.state() != DispatchState::NotSent {
                    Err(dialog)
                } else {
                    Ok(Err(dialog.blocks(false)))
                }
            }
        }
    }

    /// Checks the request, waits for this page's action gate, refuses an
    /// expectation that already holds, and starts watching for a new tab when
    /// the destination may be one.
    async fn admit(
        &self,
        action: &Action,
        options: &ActionOptions,
        exploratory: bool,
        cleanup: &mut Cleanup,
    ) -> Result<Option<DestinationWatch>> {
        validate_timeout_ms(options.timeout_ms, "action")?;
        action.validate()?;
        if action.requires_expectation() && options.expect.is_none() && !exploratory {
            return Err(Error::coded(
                ErrorCode::ExpectationRequired,
                "action requires an expected result",
            ));
        }
        cleanup.gate = Some(cleanup.state.admit(self).await?);
        let Some(expect) = &options.expect else {
            return Ok(None);
        };
        validate_expectation(expect, 0)?;
        // The expectation is checked only once a new document has loaded
        // when the action replaces the document, and a pending navigation
        // holds the page's commands: neither checks the old document.
        let replacing =
            action.replaces_document() || (action.is_navigation() && self.navigation_pending());
        if options.destination != Destination::NewTab
            && !replacing
            && self.check_before_dispatch(expect).await?
        {
            return Err(Error::coded(
                ErrorCode::ExpectationAlreadySatisfied,
                "choose a condition that proves a new result",
            ));
        }
        let idle = expect.needs_idle();
        if idle && options.destination == Destination::NewTab {
            return Err(Error::coded(
                ErrorCode::InvalidExpectation,
                "network_idle cannot be observed in a new tab, whose first requests went unseen",
            ));
        }
        if idle
            || options.destination == Destination::Current
            || matches!(expect, Expectation::DownloadStarted)
        {
            return Ok(None);
        }
        Ok(Some(
            DestinationWatch::begin(self, options.destination).await?,
        ))
    }

    /// How many timers the top document's own scripts ever set, or `None`
    /// when unknown or when the focus is in a frame. Chrome numbers a
    /// document's timers in one sequence across all worlds.
    async fn timers_set(&self) -> Option<i64> {
        super::call_in_top_world(self.session(), TIMERS_SET, &[])
            .await
            .ok()?
            .as_i64()
    }

    /// [`Self::timers_set`], if a load is stuck that a wait after the action
    /// about to start may ignore. Costs nothing otherwise.
    async fn timers_before_action(&self) -> Option<i64> {
        if self.session().action_started().await {
            self.timers_set().await
        } else {
            None
        }
    }

    /// Lets the next network-idle wait ignore a load that was stuck before
    /// `action`, unless the action went to a frame, whose timers
    /// [`Self::timers_set`] does not count.
    async fn note_action(&self, action: &Action, node: Option<&Node>, timers: Option<i64>) {
        let in_top_document = match node.map(|node| node.frame_id.as_deref()) {
            Some(frame) => frame.is_none_or(|frame| frame == self.target_id().as_str()),
            None => matches!(action, Action::PressKey { .. }),
        };
        if let (Some(timers), true) = (timers, in_top_document) {
            self.session().action_sent(timers).await;
        }
    }

    /// The main frame, once input without a target need not wait for the
    /// page's scripts. Asked together, so that it costs no round trip more.
    async fn main_frame_before(&self, action: &Action, dispatch: &Dispatch) -> Result<MainFrame> {
        let ran = perform::scripts_ran(self, action, dispatch);
        futures_util::future::join(self.main_frame(action), ran)
            .await
            .0
    }

    /// The page's frames, for [`await_download`].
    async fn download_frames(&self) -> Result<Vec<String>> {
        // Before the caller listens to events: Chrome first announces the
        // tabs that are open already as if they were new.
        self.session().transport().ensure_target_discovery().await?;
        let frames = self.past_navigation(|| self.frames()).await?;
        Ok(frames
            .into_iter()
            .map(|f| f.info.id.into_string())
            .collect())
    }

    /// The page's main frame. A crashed renderer cannot answer, but navigation
    /// loads a new one; a page target's main frame id is its target id.
    async fn main_frame(&self, action: &Action) -> Result<MainFrame> {
        // Chrome answers nothing renderer-side while a navigation is pending,
        // and a new navigation replaces it. The loader matters to a
        // navigation only, and finding a target asks the page soon enough.
        if action.target().is_some() || (action.is_navigation() && self.navigation_pending()) {
            return Ok(MainFrame {
                id: self.target_id().as_str().to_owned(),
                loader: None,
            });
        }
        match self
            .past_navigation(|| self.session().get_frame_tree())
            .await
        {
            Ok(tree) => Ok(MainFrame {
                id: tree.frame.id,
                loader: tree.frame.loader_id,
            }),
            Err(error) if error.code() == ErrorCode::TargetCrashed && action.is_navigation() => {
                Ok(MainFrame {
                    id: self.target_id().as_str().to_owned(),
                    loader: None,
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Whether the page has asked to navigate and Chrome has not started yet.
    pub(super) fn is_leaving(&self) -> bool {
        let session = self.session();
        session
            .transport()
            .is_leaving(session.session_id().as_str(), self.target_id().as_str())
    }

    /// Whether a navigation of the main frame has started and has neither
    /// committed nor stopped.
    fn navigation_pending(&self) -> bool {
        self.pending_url().is_some()
    }

    /// Where that navigation goes.
    fn pending_url(&self) -> Option<String> {
        self.session().transport().pending_navigation(
            self.session().session_id().as_str(),
            Some(self.target_id().as_str()),
        )
    }

    /// What a deadline message adds about that navigation, which keeps the page
    /// from answering.
    fn still_navigating(&self) -> String {
        self.pending_url().map_or_else(String::new, |url| {
            format!("; the page's navigation to {url} still waits for the server")
        })
    }

    /// What it means that the target's document went away under an action that
    /// has sent input. A cross-site iframe that the page replaced takes its
    /// session with it, which reads like a closed tab unless the page is there.
    async fn target_replaced(&self, error: Error, when: &str) -> Error {
        let session_gone = error.code() == ErrorCode::TargetClosed;
        // Chrome's browser process answers this, whatever the page does.
        if session_gone
            && self
                .session()
                .send::<_, Value>("Page.getNavigationHistory", &serde_json::json!({}))
                .await
                .is_ok()
        {
            return Error::coded(
                ErrorCode::TargetStale,
                format!("the target's frame was replaced {when}"),
            );
        }
        perform::document_replaced(error, when)
    }

    /// What a failed look at the action's own result means. Input that made the
    /// page leave, as in a code box that submits its form, left no result to read:
    /// an expectation then decides alone, and without one the target is stale. The
    /// same goes for a click on a target that the page replaced meanwhile.
    async fn left_by_input(
        &self,
        error: Error,
        action: &Action,
        options: &ActionOptions,
    ) -> Result<(Option<Evidence>, Option<ClickEffect>)> {
        if action.target().is_none() {
            return Err(error);
        }
        let click_lost =
            matches!(action, Action::Click { .. }) && error.code() == ErrorCode::TargetStale;
        if options.expect.is_some() && (click_lost || target_left(&error)) {
            return Ok((None, None));
        }
        Err(self.target_replaced(error, "after dispatch").await)
    }

    /// The timeout error for an action that ran out of time.
    fn timed_out(&self, dispatch: &Dispatch, seen: &Seen, target: Option<&str>) -> Error {
        Error::timeout(deadline_message(dispatch, seen, target) + &self.still_navigating())
    }

    /// Whether a look at the page that began in `document` got no answer only
    /// because Chrome held it for a navigation that waits for its server. The
    /// navigation may have committed since.
    pub(super) fn held_by_navigation(&self, error: &Error, document: u64) -> bool {
        error.code() == ErrorCode::Unresponsive
            && (self.navigation_pending() || self.document() != document)
    }

    /// Repeats `look`, which only reads, while a navigation keeps Chrome from
    /// answering it. The caller's deadline bounds it.
    async fn past_navigation<T, F>(&self, look: impl Fn() -> F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        loop {
            let document = self.document();
            match look().await {
                Err(error) if self.held_by_navigation(&error, document) => {
                    tracing::debug!("a navigation held the page's answer: {error}");
                    perform::pause().await;
                }
                result => return result,
            }
        }
    }

    /// Prepares the target and performs the action. `wait_for_target` is how
    /// long a target that matches nothing is waited for (`None`: not at all).
    /// While nothing has been sent and it is set, a preparation that raced a document
    /// change or lost actionability starts over.
    async fn prepare_and_perform(
        &self,
        action: &Action,
        wait_for_target: Option<Duration>,
        probe: bool,
        dispatch: &Dispatch,
        document: Option<u64>,
        cleanup: &mut Cleanup,
    ) -> Result<(Option<Node>, Verification)> {
        let timers = self.timers_before_action().await;
        // When to give up on an option the drop-down lacks; see `overdue`.
        let mut no_option = None;
        let mut started_over = false;
        loop {
            let started_in = self.document();
            let attempt = async {
                let mut turn = None;
                let mut node = perform::prepare(
                    self,
                    action,
                    cleanup.input()?,
                    dispatch,
                    wait_for_target,
                    document,
                    &mut turn,
                )
                .await?;
                if let Some(node) = node.as_mut() {
                    // Hover verifies by it; a press into a cross-site frame
                    // waits on it (see `perform::reach`).
                    if matches!(action, Action::Hover { .. })
                        || (node.out_of_process(self)
                            && matches!(
                                action,
                                Action::Click { .. }
                                    | Action::Drag { .. }
                                    | Action::Fill { .. }
                                    | Action::Type { .. }
                            ))
                    {
                        node.arm_hover().await?;
                    }
                }
                if probe {
                    if let Some(node) = node.as_mut() {
                        if let Err(error) = node.arm_effects().await {
                            tracing::debug!(%error, "click effect probe not armed");
                        }
                    }
                }
                let verification =
                    perform::perform(self, action, node.as_ref(), cleanup.input()?, dispatch)
                        .await?;
                drop(turn);

                Ok((node, verification))
            }
            .await;
            match attempt {
                Ok((_, Verification::NoOption { error, loaded })) => {
                    let Some(grace) = wait_for_target else {
                        return Err(error);
                    };
                    if perform::overdue(&mut no_option, self, grace) && loaded {
                        return Err(error);
                    }
                    dispatch.note(OPTION_MISSING);
                    dispatch.note_blocker(Some(error.message().to_owned()));
                    dispatch.note_missing_option(error.message().to_owned());
                    perform::pause().await;
                }
                Ok((_, Verification::StartOver(error))) => {
                    // Once, so that a page which does this at every press is
                    // not pressed until the deadline.
                    if started_over
                        || wait_for_target.is_none()
                        || action.target().is_none_or(is_pinned)
                    {
                        return Err(error);
                    }
                    started_over = true;
                    perform::pause().await;
                }
                Ok((node, verification)) => {
                    self.note_action(action, node.as_ref(), timers).await;
                    cleanup.note_acted(action)?;
                    let verification = self
                        .check_refill(node.as_ref(), verification, cleanup.input()?, dispatch)
                        .await?;
                    return Ok((node, verification));
                }
                Err(error)
                    if dispatch.state() == DispatchState::NotSent
                        && ((wait_for_target.is_some()
                            && perform::retryable_preparation(action, &error))
                            || self.held_by_navigation(&error, started_in)) =>
                {
                    perform::pause().await;
                }
                // Input already went out (a human click moving to the field,
                // say) and its document went away: the target is stale, not
                // a Chrome failure.
                Err(error)
                    if action.target().is_some() && dispatch.state() != DispatchState::NotSent =>
                {
                    return Err(self.target_replaced(error, "during input").await);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Waits for the action's intrinsic result and returns the receipt's
    /// evidence for it, if any, and `ValueChange` for a filled value that the
    /// page reformatted. With a `DownloadStarted` expectation a navigation is not
    /// awaited: the download is the evidence.
    async fn verify_intrinsic(
        &self,
        action: &Action,
        node: Option<&Node>,
        verification: Verification,
        expect: Option<&Expectation>,
        events: &mut Events,
        main_frame: &MainFrame,
    ) -> Result<(Option<Evidence>, Option<ClickEffect>)> {
        let mut effect = None;
        let evidence = match verification {
            Verification::Properties { field, expected } => {
                let node = node.ok_or_else(|| Error::cdp_msg("Action target missing"))?;
                let verified = self
                    .past_navigation(|| {
                        verify_properties(self, action, node, field.as_str(), &expected)
                    })
                    .await?;
                if verified {
                    effect = Some(ClickEffect::ValueChange);
                }
                Some(field)
            }
            Verification::Boxes { expected } => {
                let node = node.ok_or_else(|| Error::cdp_msg("Action target missing"))?;
                let verified = self
                    .past_navigation(|| verify_boxes(action, node, &expected))
                    .await?;
                if verified {
                    effect = Some(ClickEffect::ValueChange);
                }
                Some(Evidence::Value)
            }
            Verification::Navigation { .. } | Verification::NavigationAborted { .. }
                if matches!(expect, Some(Expectation::DownloadStarted)) =>
            {
                None
            }
            Verification::NavigationAborted { download } => {
                return Err(Error::coded(
                    ErrorCode::NavigationAborted,
                    if download {
                        "the navigation became a download; expect DownloadStarted to wait for it"
                    } else {
                        "Chrome aborted the navigation before it committed"
                    },
                ));
            }
            Verification::Navigation { loader, step } => {
                self.await_navigation(
                    events,
                    loader.as_deref(),
                    step,
                    main_frame.loader.as_deref(),
                    &main_frame.id,
                )
                .await?;
                Some(Evidence::DocumentReady)
            }
            Verification::Noop => Some(Evidence::AlreadySatisfied),
            Verification::Seen(evidence) => Some(evidence),
            Verification::Refilled { .. } => {
                return Err(Error::cdp_msg("Filled field was not looked at"));
            }
            verification @ (Verification::Chosen { .. } | Verification::SetBack { .. }) => {
                let node = node.ok_or_else(|| Error::cdp_msg("Action target missing"))?;
                self.verify_choice(action, node, verification, expect.is_some())
                    .await?
            }
            Verification::Explicit => None,
            Verification::ClickLost => {
                return Err(Error::coded(ErrorCode::TargetStale, perform::CLICK_LOST));
            }
            // The page may listen to that input itself.
            Verification::FilesLost if expect.is_some() => None,
            Verification::FilesLost => {
                return Err(Error::coded(
                    ErrorCode::TargetStale,
                    "the page replaced the file input as it got the files, so it may not have \
                     noticed them: look at what it shows before you upload them again",
                ));
            }
            Verification::NoOption { error, .. } | Verification::StartOver(error) => {
                return Err(error)
            }
        };
        Ok((evidence, effect))
    }

    /// The first look at a field whose text a fill replaced, for a page (Ext JS)
    /// that moves the caret behind the old text some milliseconds after the
    /// focus: 1 filled with 5 gives 15. If the field holds exactly both texts,
    /// they are typed over, once, now that the caret has come to rest. A field
    /// that is right needs no other look. Returns what is left to verify.
    async fn check_refill(
        &self,
        node: Option<&Node>,
        verification: Verification,
        input: &mut ActionInput,
        dispatch: &Dispatch,
    ) -> Result<Verification> {
        let Verification::Refilled {
            expected,
            behind,
            mode,
        } = verification
        else {
            return Ok(verification);
        };
        let node = node.ok_or_else(|| Error::cdp_msg("Action target missing"))?;
        let left = Verification::Properties {
            field: Evidence::Value,
            expected: Value::String(expected.clone()),
        };
        dispatch.note("verification");
        // A look that fails does so again in `verify_intrinsic`, where it is explained.
        let look = self.past_navigation(|| node.properties()).await;
        let held = look.unwrap_or_default();
        if held["connected"] != true {
            return Ok(left);
        }
        if held["value"] == expected.as_str() {
            return Ok(Verification::Seen(Evidence::Value));
        }
        if held["value"] == behind.as_str() {
            dispatch.note("input dispatch");
            let typed = perform::retype(self, node, input, dispatch, &expected, mode);
            if let Err(error) = Box::pin(typed).await {
                return Err(self.target_replaced(error, "during input").await);
            }
        }
        Ok(left)
    }

    /// What there is to see of a choice that the page got: evidence, or none, as
    /// for a click. With `expects`, an expectation decides.
    async fn verify_choice(
        &self,
        action: &Action,
        node: &Node,
        verification: Verification,
        expects: bool,
    ) -> Result<Option<Evidence>> {
        match verification {
            _ if expects => Ok(None),
            Verification::Chosen {
                expected,
                before,
                until,
            } => {
                self.verify_chosen(action, node, &expected, &before, until)
                    .await
            }
            Verification::SetBack {
                expected,
                back,
                until,
            } => {
                self.verify_set_back(action, node, &expected, back, until)
                    .await
            }
            _ => Ok(None),
        }
    }

    /// Looks once more at a drop-down that held `expected` after the page had
    /// handled the choice, for a page that takes it back a moment later; see
    /// [`Self::verify_set_back`]. A page that submits the form for the choice has
    /// taken it: then that first reading stands.
    async fn verify_chosen(
        &self,
        action: &Action,
        node: &Node,
        expected: &Value,
        before: &[String],
        until: Instant,
    ) -> Result<Option<Evidence>> {
        let chosen = Ok(Some(Evidence::Selected));
        if self.is_leaving() || self.navigation_pending() {
            return chosen;
        }
        let document = self.document();
        let gone = |error: &Error| target_left(error) || self.held_by_navigation(error, document);
        let properties = match node.properties().await {
            Err(error) if gone(&error) => return chosen,
            properties => properties?,
        };
        if properties["connected"] != true {
            return Ok(self.verify_redrawn(action, expected, document, until).await);
        }
        let held = Node::property(&properties, Evidence::Selected.as_str());
        if held == perform::option_values(expected) {
            return chosen;
        }
        let choice = match perform::choice_now(node).await {
            Err(error) if gone(&error) => return chosen,
            choice => choice?,
        };
        self.verify_set_back(action, node, expected, choice.back(before), until)
            .await
    }

    /// What it means that the page drew the drop-down anew for the choice of
    /// `expected`, which the old one held. That proves the choice, unless the new
    /// one holds something else, still at `until`: the page may have turned the
    /// choice down, or draw a menu that holds none. Then there is no evidence.
    async fn verify_redrawn(
        &self,
        action: &Action,
        expected: &Value,
        document: u64,
        until: Instant,
    ) -> Option<Evidence> {
        loop {
            let redrawn = perform::redrawn_choice(self, action, expected).await;
            // No such list any more, or another page: nothing speaks against it.
            let Ok(Some(choice)) = redrawn else {
                return Some(Evidence::Selected);
            };
            if choice.is(expected) || self.document() != document || self.navigation_pending() {
                return Some(Evidence::Selected);
            }
            if choice.back(&[]) == Back::Prompt || Instant::now() >= until {
                return None;
            }
            perform::pause().await;
        }
    }

    /// What it means that the page got the choice of `expected` and set the
    /// drop-down back. Input never says that it was refused, so the choice is not
    /// made again. A drop-down that holds no choice now, as an "Actions..." menu
    /// does after each, has no more to show: no evidence. One that is back at its
    /// first option may be such a menu, or show the choice by `until`. An option
    /// that is a choice of its own looks like a refusal: only `expected` will do.
    async fn verify_set_back(
        &self,
        action: &Action,
        node: &Node,
        expected: &Value,
        back: Back,
        until: Instant,
    ) -> Result<Option<Evidence>> {
        let selected = Evidence::Selected.as_str();
        let values = perform::option_values(expected);
        let shown =
            self.past_navigation(|| verify_properties(self, action, node, selected, &values));
        match back {
            Back::Prompt => return Ok(None),
            Back::Start => match tokio::time::timeout_at(until, shown).await {
                Err(_) => return Ok(None),
                // The page has left, or drew the menu anew.
                Ok(Err(error)) if target_left(&error) || error.code() == ErrorCode::TargetStale => {
                    return Ok(None)
                }
                Ok(shown) => shown?,
            },
            Back::Other => shown.await?,
        };
        Ok(Some(Evidence::Selected))
    }

    /// Watches a plain click's page for up to [`effects::WINDOW`], and never
    /// past half the time left before `deadline`: returns the strongest
    /// effect seen, ending early on a strong one, [`effects::SETTLE`] after
    /// one that settles, or once the page is [`effects::done`].
    async fn observe_effect(
        &self,
        node: &Node,
        events: &mut Events,
        main_frame: &str,
        deadline: Instant,
    ) -> Effect {
        let start = Instant::now();
        let window = effects::WINDOW.min(deadline.saturating_duration_since(start) / 2);
        let session = self.session().session_id().as_str().to_owned();
        let mut best = Effect::None;
        let mut first_seen = None;
        let mut probe_alive = true;
        loop {
            let mut reading = Value::Null;
            if probe_alive {
                // A renderer busy with a navigation can leave the read unanswered.
                let left = window.saturating_sub(start.elapsed());
                match tokio::time::timeout(left, node.read_effects()).await {
                    Ok(Ok(Some(answer))) => {
                        best = best.max(effects::from_probe(&answer));
                        reading = answer;
                    }
                    // A navigation destroys the probe's context; its events say so.
                    Ok(Ok(None) | Err(_)) | Err(_) => probe_alive = false,
                }
            }
            // After the read, so that a page counts as done only with every
            // event it caused before its answer.
            loop {
                match events.try_recv() {
                    Ok(message) => {
                        best = best.then(effects::from_event(&message, &session, main_frame));
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => reading = Value::Null,
                    Err(_) => break,
                }
            }
            let done = effects::done(best, &reading) && self.asked_nothing(node).await;
            let now = Instant::now();
            if done || best.strong() || now.duration_since(start) >= window {
                return best;
            }
            if best.settles()
                && now.duration_since(*first_seen.get_or_insert(now)) >= effects::SETTLE
            {
                return best;
            }
            tokio::time::sleep(effects::POLL).await;
        }
    }

    /// Whether the page has sent nothing since the click's probe was armed.
    /// False when that is unknown, as for a node in a frame.
    async fn asked_nothing(&self, node: &Node) -> bool {
        let in_frame = node
            .frame_id
            .as_deref()
            .is_some_and(|frame| frame != self.target_id().as_str());
        match node.effects_armed() {
            Some(armed) if !in_frame => self.session().asked_nothing_since(armed).await,
            _ => false,
        }
    }

    /// Waits for the main frame to commit the navigation that `loader` (or,
    /// without one, the next commit) identifies, then for the new document
    /// to be ready. A document whose response broke off never is: that fails
    /// after [`CUT_OFF_GRACE`] and leaves the page as it is. The history
    /// step `step` may move an iframe only: then the page stays as it is.
    async fn await_navigation(
        &self,
        events: &mut Events,
        loader: Option<&str>,
        step: Option<perform::HistoryStep>,
        previous_loader: Option<&str>,
        main_frame: &str,
    ) -> Result<()> {
        let mut was_there = false;
        let mut check_at = Instant::now() + ENTRY_CHECK;
        loop {
            let event = match step {
                Some(step) => {
                    let Ok(event) = tokio::time::timeout_at(check_at, events.recv()).await else {
                        // Twice, since the commit's own event may be on its way.
                        check_at = Instant::now() + ENTRY_CHECK;
                        let there = !self.is_leaving()
                            && !self.navigation_pending()
                            && step.is_done(self).await?;
                        if there && was_there {
                            break;
                        }
                        was_there = there;
                        continue;
                    };
                    event
                }
                None => events.recv().await,
            };
            let event = match event {
                Ok(event) => event,
                // Busy pages can outrun the shared event buffer.
                // The commit may be among the dropped events, so
                // check the main frame's loader instead of failing.
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "navigation events lagged");
                    let current = self.session().get_frame_tree().await?.frame;
                    match committed_after_lag(loader, previous_loader, current.loader_id.as_deref())
                    {
                        Some(true) => break,
                        Some(false) => continue,
                        None => {
                            return Err(Error::transport(format!(
                                "Navigation events lagged by {skipped}; commit unknown"
                            )))
                        }
                    }
                }
                Err(error @ broadcast::error::RecvError::Closed) => {
                    return Err(Error::transport_io(
                        "Navigation event stream lost",
                        std::io::Error::other(error),
                    ));
                }
            };
            let CdpEvent {
                method,
                params,
                session_id,
            } = &*event;
            if session_id.as_ref() != Some(self.session().session_id()) {
                continue;
            }
            if (method == "Page.frameNavigated"
                && params["frame"]["parentId"].is_null()
                && loader.is_none_or(|id| params["frame"]["loaderId"] == id))
                || (method == "Page.navigatedWithinDocument"
                    && loader.is_none()
                    && params["frameId"] == main_frame)
            {
                if let Some(url) = params["frame"]["unreachableUrl"].as_str() {
                    return Err(Error::navigation(format!(
                        "{url} did not load, so the tab shows Chrome's error page"
                    )));
                }
                break;
            }
        }
        let mut cut_off_since = None;
        // A page that has asked for another by the time it is ready, as one
        // that only redirects, is not the one to stop at.
        while !self
            .settled(
                &Expectation::DocumentReady,
                &Seen::default(),
                Instant::now(),
            )
            .await?
            || self.is_leaving()
            || self.navigation_pending()
        {
            // Counted from an answer of the page, so that a busy one gets
            // the grace too.
            if let Some(error) = self.session().document_cut_off().await {
                let since = *cut_off_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= CUT_OFF_GRACE {
                    return Err(Error::navigation(format!(
                        "{error}: the response broke off, so the page is empty or incomplete"
                    )));
                }
            } else {
                cut_off_since = None;
            }
            pause_for_progress(events, self.session().session_id().as_str()).await;
        }
        Ok(())
    }

    /// Polls `expect` (through `watch` when the result may open a new tab) and
    /// returns the target that satisfied it.
    async fn await_expectation(
        &self,
        expect: &Expectation,
        mut watch: Option<&mut DestinationWatch>,
        seen: &Seen,
    ) -> Result<String> {
        let since = Instant::now();
        loop {
            let target = if let Some(watch) = watch.as_deref_mut() {
                watch.check(expect, seen, since).await?
            } else if self.settled(expect, seen, since).await? {
                Some(self.target_id().as_str().to_owned())
            } else {
                None
            };
            if let Some(target) = target {
                return Ok(target);
            }
            perform::pause().await;
        }
    }

    async fn document_ready(&self) -> Result<bool> {
        // In the isolated world: a page that wraps the `readyState`
        // getter would otherwise see eoka poll it after every action.
        let ready = crate::action::call_in_top_world(
            self.session(),
            "() => document.readyState === 'interactive' || document.readyState === 'complete'",
            &[],
        )
        .await?;
        // It never is once a script reopens the document and does not close it.
        Ok(ready == Value::Bool(true) || self.session().document_left_open().await)
    }

    /// Whether `conditions` hold in one document. Callers validate first, so
    /// there is at least one.
    async fn observe_all(&self, conditions: &[Expectation], since: Instant) -> Result<Observed> {
        let document = self.document();
        for condition in conditions {
            let observed = Box::pin(self.observe_expectation(condition, since)).await?;
            if !observed.holds {
                return Ok(observed);
            }
        }
        // Each may have held in another document: the old one was ready, and
        // the URL is the new one's.
        Ok(Observed::new(
            self.document() == document,
            "the page navigated during the check",
        ))
    }

    /// Checks an expectation and describes what the page showed, so a
    /// verification timeout can say what was there instead. A form value is
    /// described only by its length.
    /// A `network_idle` expectation counts quiet time from `since`.
    pub(super) async fn observe_expectation(
        &self,
        expect: &Expectation,
        since: Instant,
    ) -> Result<Observed> {
        let (target, field, expected, contains) = match expect {
            Expectation::DocumentReady => {
                let holds = self.document_ready().await?;
                return Ok(Observed::new(holds, "the document was still loading"));
            }
            Expectation::All { conditions } => return self.observe_all(conditions, since).await,
            Expectation::Enabled { target, enabled } => {
                (target, "disabled", Value::Bool(!enabled), false)
            }
            Expectation::DownloadStarted => {
                return Ok(Observed::new(false, "no download started"));
            }
            Expectation::NetworkIdle { idle_ms } => {
                let holds = self
                    .session()
                    .network_quiet(Duration::from_millis(*idle_ms), since)
                    .await?;
                return Ok(Observed::new(holds, "network requests were still active"));
            }
            Expectation::Focused { target } => (target, "focused", Value::Bool(true), false),
            Expectation::Url { value, matching } => {
                let url = self.url().await?;
                let holds = url_matches(&url, value, *matching);
                return Ok(Observed::new(holds, format!("the URL was {url}")));
            }
            Expectation::Visible { target } => (target, "visible", Value::Bool(true), false),
            Expectation::Hidden { target } => (target, "visible", Value::Bool(false), false),
            Expectation::Text {
                target,
                value,
                matching,
            } => (
                target,
                "text",
                Value::String(value.clone()),
                *matching == TextMatch::Contains,
            ),
            Expectation::Value { target, value } => {
                (target, "value", Value::String(value.clone()), false)
            }
            Expectation::Checked { target, checked } => {
                (target, "checked", Value::Bool(*checked), false)
            }
            Expectation::Selected { target, values } => (
                target,
                "selected",
                serde_json::json!(perform::normalized_values(values)),
                false,
            ),
        };
        let look = match (field, expected.as_str()) {
            ("text", Some(wanted)) => Look::text(wanted, !contains),
            _ => Look::state(),
        };
        let pick = Pick::whole(target);
        let unread = Unread::default();
        let node = resolve_settled(self, target, pick, &look, &unread, || {}).await?;
        let Some(mut node) = node else {
            let hidden = matches!(expect, Expectation::Hidden { .. });
            // It may still be shown in an iframe that hangs.
            let (holds, seen) = match unread.frame() {
                Some(frame) => (false, format!("{target} was not found, but {frame}")),
                None => (hidden, format!("{target} was not found")),
            };
            return Ok(Observed::new(holds, seen));
        };
        let properties = node.look().await?;
        if matches!(expect, Expectation::Enabled { .. }) && properties["visible"] != true {
            return Ok(Observed::new(false, format!("{target} was not visible")));
        }
        let actual = node.settled_property(self, &properties, field).await?;
        let holds = match (field, actual.as_str(), expected.as_str()) {
            // Rendered text: runs of whitespace (no-break spaces, line
            // breaks) compare as one space, as text locators match.
            ("text", Some(text), Some(wanted)) => {
                let (text, wanted) = (squash_whitespace(text), squash_whitespace(wanted));
                let shown = if contains {
                    text.contains(&wanted)
                } else {
                    text == wanted
                };
                shown || properties["spelled"] == true
            }
            (_, Some(text), Some(wanted)) if contains => text.contains(wanted),
            ("value", ..) if actual != expected => {
                node.editor_shows(&properties, &expected).await?
            }
            _ => !contains && actual == expected,
        };
        Ok(Observed::new(holds, describe(target, field, &actual)))
    }

    /// Checks an expectation before dispatch. A fresh document can replace
    /// its context while the check runs; nothing was sent yet, so the check
    /// runs again inside the action's deadline instead of failing.
    async fn check_before_dispatch(&self, expect: &Expectation) -> Result<bool> {
        loop {
            let look = || self.observe_expectation(expect, Instant::now());
            match self.past_navigation(look).await {
                Err(error) if changing_document(&error) => {
                    tracing::debug!(
                        "pre-dispatch expectation check raced a document change: {error}"
                    );
                    perform::pause().await;
                }
                result => return Ok(result?.holds),
            }
        }
    }

    /// Checks an expectation after dispatch, keeping what the check saw in
    /// `seen`. Input often starts a navigation, which destroys the context the
    /// check runs in; that means "not yet", not failure, because the next
    /// document may satisfy it.
    async fn settled(&self, expect: &Expectation, seen: &Seen, since: Instant) -> Result<bool> {
        match self
            .past_navigation(|| self.observe_expectation(expect, since))
            .await
            .map(|observed| {
                let holds = observed.holds;
                *seen.lock_unpoisoned() = observed.seen;
                holds
            }) {
            Err(error) if changing_document(&error) => {
                tracing::debug!("expectation check raced a document change: {error}");
                Ok(false)
            }
            result => result,
        }
    }

    /// Wait for observable page state without dispatching input; see
    /// [`Page::wait_until`].
    pub(crate) async fn wait_for_expectation(
        &self,
        expectation: &Expectation,
        timeout: Duration,
    ) -> Result<()> {
        let timeout_ms = super::types::duration_to_ms(timeout);
        validate_expectation(expectation, 0)?;
        validate_timeout_ms(timeout_ms, "observation")?;
        if matches!(expectation, Expectation::DownloadStarted) {
            return Err(Error::coded(
                ErrorCode::InvalidExpectation,
                "download_started cannot be observed without an action",
            ));
        }
        if let Expectation::NetworkIdle { idle_ms } = expectation {
            // Alone, it waits on the monitor's events instead of polling.
            return self
                .session()
                .wait_for_network_idle(
                    Duration::from_millis(*idle_ms),
                    Duration::from_millis(timeout_ms),
                    || self.timers_set(),
                )
                .await;
        }
        let since = Instant::now();
        let seen = Seen::default();
        crate::page::poll(
            Duration::from_millis(timeout_ms),
            "Page expectation was not satisfied".into(),
            || async {
                let observed = self
                    .past_navigation(|| self.observe_expectation(expectation, since))
                    .await?;
                let holds = observed.holds;
                *seen.lock_unpoisoned() = observed.seen;
                Ok(holds.then_some(()))
            },
        )
        .await
        .map_err(|error| {
            if error.code() != ErrorCode::Timeout {
                return error;
            }
            let mut message = error.message().to_owned();
            if let Some(seen) = seen.lock_unpoisoned().take() {
                message = format!("{message}; last seen: {seen}");
            }
            if let Some(dialog) = self.dialog() {
                message = format!("{message}; {}", dialog.blocks(false).message());
            }
            Error::timeout(message + &self.still_navigating())
        })
    }
}

type Events = broadcast::Receiver<Arc<CdpEvent>>;

/// Whether a check failed only because the page's document, or the process it
/// ran in, was replaced meanwhile. A tab that closed fails the next one too.
fn changing_document(error: &Error) -> bool {
    document_gone(error) || is_navigation_race(error)
}

/// How a deadline message names the target, with a hint when a text query
/// looks like a CSS selector.
fn describe_target(target: &LocatorSpec) -> String {
    match &target.query {
        LocatorQuery::Text { text, .. } if text.starts_with(['#', '.', '[']) => {
            format!("{target}; for a CSS selector write css:{text}")
        }
        _ => target.to_string(),
    }
}

/// The message for an action that ran out of time, naming the phase,
/// the target it was waiting for, or the last value verification saw.
fn deadline_message(dispatch: &Dispatch, seen: &Seen, target: Option<&str>) -> String {
    let context = dispatch.context();
    let seen = seen.lock_unpoisoned().take();
    let mut message = match (target, seen) {
        // The loop waits a frame between checks, so a deadline often lands
        // in that wait: what blocked the target is still the reason.
        (Some(target), _)
            if [
                "preparation: target covered",
                "preparation: target moving",
                "preparation: target outside the viewport",
                OPTION_MISSING,
            ]
            .contains(&context)
                || context.starts_with("preparation: waiting for an animation frame") =>
        {
            match dispatch.blocker() {
                Some(why) => {
                    format!("Action deadline exceeded during preparation: {why} ({target})")
                }
                None => format!("Action deadline exceeded during {context} ({target})"),
            }
        }
        (Some(target), _) if context.starts_with("preparation: target") => {
            format!("Action deadline exceeded during {context} ({target})")
        }
        (_, Some(seen)) if context == "verification" => {
            format!("Action deadline exceeded during {context}; last seen: {seen}")
        }
        // The deadline fell into another look at the options.
        _ => match dispatch.missing_option() {
            Some(why) => format!("Action deadline exceeded during {context}; last seen: {why}"),
            None => format!("Action deadline exceeded during {context}"),
        },
    };
    if context == "verification" {
        if let Some(why) = dispatch.blocker() {
            message = format!("{message}; {why}");
        }
    }
    message
}

/// The main frame before dispatch, which a navigation's commit replaces.
struct MainFrame {
    id: String,
    /// Its loader, when the renderer could report one.
    loader: Option<String>,
}

/// Waits until the target's `field` reads `expected`. A control that settles
/// on another value (input masks, maxlength, trimming) will never match;
/// report that once the value has been stable for a while instead of waiting
/// out the deadline. Returns whether it settled on the same value in the
/// page's own format, which only an `<input>` that holds no password may do.
async fn verify_properties(
    page: &Page,
    action: &Action,
    node: &Node,
    field: &str,
    expected: &Value,
) -> Result<bool> {
    let mut settled: Option<(Value, tokio::time::Instant)> = None;
    loop {
        let properties = node.properties().await?;
        if properties["connected"] != true {
            return Err(Error::coded(
                ErrorCode::TargetStale,
                "target detached after dispatch",
            ));
        }
        let actual = node.settled_property(page, &properties, field).await?;
        if actual == *expected {
            return Ok(false);
        }
        if field == "value" {
            if node.editor_agrees(&properties, expected).await? {
                return Ok(false);
            }
            match &settled {
                Some((value, since)) if *value == actual => {
                    if since.elapsed() >= FORMAT_SETTLE
                        && in_page_format(node, &properties, expected, &actual).await?
                    {
                        return Ok(true);
                    }
                    if since.elapsed() >= VALUE_SETTLE {
                        return Err(value_mismatch(action, expected, &actual));
                    }
                }
                _ => settled = Some((actual, Instant::now())),
            }
        }
        perform::pause().await;
    }
}

/// Whether a control shows the `expected` value in the page's own format.
async fn in_page_format(
    node: &Node,
    properties: &Value,
    expected: &Value,
    actual: &Value,
) -> Result<bool> {
    if properties["editor"] == true {
        return node
            .counts_as(expected)
            .await
            .map_err(|error| perform::document_replaced(error, "after dispatch"));
    }
    let formats = properties["input"] == true
        && properties["fillMode"] == "text"
        && properties["secret"] == false;
    let (true, Some(wanted), Some(shown)) = (formats, expected.as_str(), actual.as_str()) else {
        return Ok(false);
    };
    if wanted.is_empty() {
        return Ok(emptied(shown, properties["placeholder"].as_str()));
    }
    if reformatted(wanted, shown, properties["telephone"] == true) {
        return Ok(true);
    }
    let args = vec![expected.clone(), actual.clone()];
    let same = node.call(include_str!("same_text.js"), args).await;
    Ok(same.map_err(|error| perform::document_replaced(error, "after dispatch"))? == true)
}

/// Waits until the row of one-character boxes that starts with `node` holds
/// `expected`. Returns whether the page changed the case of its letters.
async fn verify_boxes(action: &Action, node: &Node, expected: &str) -> Result<bool> {
    let since = Instant::now();
    loop {
        let held = code_boxes::held(node, expected.chars().count()).await?;
        match held.as_str() {
            Some(held) if held.to_lowercase() == expected.to_lowercase() => {
                return Ok(held != expected);
            }
            _ if since.elapsed() >= VALUE_SETTLE => {
                return Err(value_mismatch(action, &expected.into(), &held));
            }
            _ => perform::pause().await,
        }
    }
}

/// Waits for a download to begin in one of `frames`, or in a frame or tab that
/// one of them made since, and returns its GUID.
/// `Browser.downloadWillBegin` stops once download events are turned off
/// (a stopped [`crate::DownloadWatch`] does that); Chrome always sends the
/// page's own `Page.downloadWillBegin`.
async fn await_download(
    events: &mut Events,
    mut frames: Vec<String>,
) -> Result<Option<crate::DownloadId>> {
    loop {
        let event = events.recv().await.map_err(|error| {
            Error::transport_io("Download event stream lost", std::io::Error::other(error))
        })?;
        let CdpEvent { method, params, .. } = &*event;
        let known = |id: &Value| id.as_str().is_some_and(|id| frames.iter().any(|f| f == id));
        let (maker, made) = match method.as_str() {
            "Page.frameAttached" => (&params["parentFrameId"], &params["frameId"]),
            "Target.targetCreated" => {
                let target = &params["targetInfo"];
                (&target["openerId"], &target["targetId"])
            }
            "Browser.downloadWillBegin" | "Page.downloadWillBegin" if known(&params["frameId"]) => {
                return Ok(params["guid"].as_str().map(crate::DownloadId::from));
            }
            _ => continue,
        };
        if known(maker) {
            frames.extend(made.as_str().map(str::to_owned));
        }
    }
}

/// Rejects a timeout outside 1ms..=24h; `what` names it in the message.
fn validate_timeout_ms(timeout_ms: u64, what: &str) -> Result<()> {
    if timeout_ms == 0 || timeout_ms > MAX_ACTION_TIMEOUT_MS {
        return Err(Error::coded(
            ErrorCode::InvalidTimeout,
            format!("{what} timeout must be between 1 and {MAX_ACTION_TIMEOUT_MS}ms"),
        ));
    }
    Ok(())
}

fn value_mismatch(action: &Action, expected: &Value, actual: &Value) -> Error {
    let chars = |v: &Value| v.as_str().map_or(0, |s| s.chars().count());
    Error::value_mismatch(
        action
            .target()
            .map(|t| format!("{:?}", t.query))
            .unwrap_or_default(),
        chars(expected),
        chars(actual),
    )
}

/// The result of an action whose input opened a dialog that was left open:
/// the page shows nothing more until it is answered, so only an action with
/// nothing to verify succeeds (`OutcomeUnknown`).
fn left_open(
    receipt: &mut ActionReceipt,
    action: &Action,
    options: &ActionOptions,
    dispatch: &Dispatch,
    dialog: &crate::JavaScriptDialog,
) -> Result<()> {
    receipt.dialog = Some(dialog.kind);
    if options.expect.is_none()
        && action.requires_expectation()
        && dispatch.state() != DispatchState::NotSent
    {
        receipt.outcome = ActionOutcome::OutcomeUnknown;
        Ok(())
    } else {
        Err(dialog.blocks(true))
    }
}

/// Stamps the receipt with timing and dispatch state, and on failure wraps
/// the cause in an action error carrying it. `held` is whether input is still
/// held down.
fn settle(
    mut receipt: ActionReceipt,
    started: tokio::time::Instant,
    dispatch: &Dispatch,
    held: bool,
    result: Result<()>,
) -> Result<ActionReceipt> {
    receipt.finished_at = SystemTime::now();
    receipt.elapsed = started.elapsed();
    receipt.dispatch = dispatch.state();
    receipt.preparation_may_have_executed = dispatch.prepared();
    let source = match result {
        Ok(()) => return Ok(receipt),
        Err(source) => source,
    };
    let sent = receipt.dispatch != DispatchState::NotSent;
    receipt.outcome = if sent {
        ActionOutcome::OutcomeUnknown
    } else {
        ActionOutcome::NotDispatched
    };
    receipt.cleanup_pending = sent && held;
    Err(Error::action(action_code(&source), receipt, source))
}

/// The stable code an action failure reports for its underlying cause.
fn action_code(source: &Error) -> ErrorCode {
    match source.code() {
        ErrorCode::ElementNotFound | ErrorCode::ElementNotVisible => ErrorCode::TargetUnavailable,
        ErrorCode::Timeout => ErrorCode::ActionTimeout,
        // Not action-specific: keep reporting them as a generic failure.
        ErrorCode::LaunchFailed
        | ErrorCode::DecodeFailed
        | ErrorCode::ChromeNotFound
        | ErrorCode::InvalidUrl
        | ErrorCode::ResultTooLarge
        | ErrorCode::CdpError
        | ErrorCode::JavaScript
        | ErrorCode::Transport
        | ErrorCode::Serialization
        | ErrorCode::Io
        | ErrorCode::Patching
        | ErrorCode::RetryExhausted => ErrorCode::ActionFailed,
        code => code,
    }
}

pub(crate) fn validate_expectation(expectation: &Expectation, depth: usize) -> Result<()> {
    if depth > 8 {
        return Err(Error::coded(
            ErrorCode::InvalidExpectation,
            "nesting exceeds 8",
        ));
    }
    match expectation {
        Expectation::All { conditions } => {
            if conditions.is_empty() || conditions.len() > 16 {
                return Err(Error::coded(
                    ErrorCode::InvalidExpectation,
                    "all requires 1 through 16 conditions",
                ));
            }
            for condition in conditions {
                validate_expectation(condition, depth + 1)?;
            }
        }
        Expectation::Url {
            value,
            matching: crate::action::TextMatch::Contains,
        }
        | Expectation::Text {
            value,
            matching: crate::action::TextMatch::Contains,
            ..
        } if value.trim().is_empty() => return Err(Error::coded(
            ErrorCode::InvalidExpectation,
            "a contains expectation needs non-blank text; blank text is contained in everything",
        )),
        Expectation::DownloadStarted if depth > 0 => {
            return Err(Error::coded(
                ErrorCode::InvalidExpectation,
                "download_started must be a standalone event expectation",
            ))
        }
        _ => {}
    }
    Ok(())
}

/// Decide from the main frame's loader whether a navigation committed after
/// its events were dropped. `None` means the commit cannot be determined.
fn committed_after_lag(
    expected: Option<&str>,
    previous: Option<&str>,
    current: Option<&str>,
) -> Option<bool> {
    match (expected, current) {
        // Page.navigate reported its loader; wait until it is current.
        (Some(expected), current) => Some(current == Some(expected)),
        // History and reload report no loader, but a new document replaces it.
        (None, Some(current)) if previous != Some(current) => Some(true),
        // A same-document entry keeps the loader: its commit is not visible.
        (None, _) => None,
    }
}

/// Wait until the page reports loading progress on this session (DOM
/// content, load or a lifecycle event) or the usual pause elapses, so a
/// readiness check runs right after the state it waits for.
async fn pause_for_progress(events: &mut Events, session: &str) {
    let progress = async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let CdpEvent {
                        method, session_id, ..
                    } = &*event;
                    if session_id.as_ref().map(crate::SessionId::as_str) == Some(session)
                        && matches!(
                            method.as_str(),
                            "Page.domContentEventFired"
                                | "Page.loadEventFired"
                                | "Page.lifecycleEvent"
                                | "Page.frameStoppedLoading"
                        )
                    {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return,
                // Nothing more will arrive; let the pause run out.
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    };
    let _ = tokio::time::timeout(perform::PAUSE, progress).await;
}

/// What the last expectation check saw, kept for a verification timeout.
pub(super) type Seen = std::sync::Mutex<Option<String>>;

/// An expectation check: whether it held and, when it did not, what the page
/// showed instead.
pub(super) struct Observed {
    pub(super) holds: bool,
    pub(super) seen: Option<String>,
}

impl Observed {
    fn new(holds: bool, seen: impl Into<String>) -> Self {
        Self {
            holds,
            seen: (!holds).then(|| seen.into()),
        }
    }
}

const SEEN_TEXT_CHARS: usize = 120;

fn describe(target: &LocatorSpec, field: &str, actual: &Value) -> String {
    match (field, actual) {
        ("value", Value::String(value)) => {
            format!("{target} held {} characters", value.chars().count())
        }
        ("text", Value::String(text)) => {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let shown: String = text.chars().take(SEEN_TEXT_CHARS).collect();
            let more = if shown.len() < text.len() { "…" } else { "" };
            format!("{target} text was {shown:?}{more}")
        }
        (field, actual) => format!("{target} {field} was {actual}"),
    }
}

/// `text` trimmed, with each run of whitespace as one space and without the
/// invisible characters text locators ignore ([`is_unseen`]). The page side reads text in NFC.
fn squash_whitespace(text: &str) -> String {
    text.split_whitespace()
        .map(|word| word.replace(is_unseen, ""))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_during_another_look_at_the_options_still_lists_them() {
        let dispatch = Dispatch::new(None, std::time::Instant::now());
        dispatch.note_missing_option("options: Red, Blue".to_owned());
        // The next look clears why the target was waited for.
        dispatch.note_blocker(None);
        dispatch.note("input dispatch");
        let error = deadline_message(&dispatch, &Seen::default(), Some("css:#s"));
        assert!(error.contains("options: Red, Blue"), "{error}");
    }

    #[test]
    fn text_compares_without_whitespace_runs_or_invisible_characters() {
        assert_eq!(
            squash_whitespace("  Check\u{200B}out\n\u{a0} now "),
            "Checkout now"
        );
        assert_eq!(squash_whitespace("Bestell\u{AD}ung\u{FEFF}"), "Bestellung");
        assert_eq!(squash_whitespace("a \u{2060} b"), "a b");
        assert_eq!(
            squash_whitespace("\u{200F}\u{2067}שלום\u{2069} 7"),
            "שלום 7"
        );
        // Joiners inside emoji sequences are text.
        assert_eq!(squash_whitespace("👨\u{200D}👩"), "👨\u{200D}👩");
    }

    #[test]
    fn a_verification_timeout_describes_what_the_page_showed() {
        let flash = LocatorSpec::css("#flash");
        assert_eq!(
            describe(
                &flash,
                "text",
                &Value::String("  Invalid\n credentials ".into())
            ),
            "css:#flash text was \"Invalid credentials\""
        );
        assert_eq!(
            describe(&flash, "value", &Value::String("hunter2".into())),
            "css:#flash held 7 characters"
        );
        assert_eq!(
            describe(&flash, "checked", &Value::Bool(false)),
            "css:#flash checked was false"
        );
        let long = describe(&flash, "text", &Value::String("é".repeat(200)));
        assert!(long.ends_with('…'), "{long}");
        assert!(Observed::new(true, "unused").seen.is_none());
    }

    #[test]
    fn action_codes_keep_their_pre_coded_mapping() {
        let cases = [
            (Error::timeout("x"), ErrorCode::ActionTimeout),
            (Error::input_state("x"), ErrorCode::InputState),
            (
                Error::coded(ErrorCode::NavigationFailed, "x"),
                ErrorCode::NavigationFailed,
            ),
            (Error::element_not_found("x"), ErrorCode::TargetUnavailable),
            (
                Error::element_not_visible("x"),
                ErrorCode::TargetUnavailable,
            ),
            (Error::value_mismatch("x", 1, 2), ErrorCode::ValueMismatch),
            (Error::launch("x"), ErrorCode::ActionFailed),
            (Error::decode("x"), ErrorCode::ActionFailed),
            (Error::invalid_url("x"), ErrorCode::ActionFailed),
            (Error::chrome_not_found(), ErrorCode::ActionFailed),
            (Error::too_large(1), ErrorCode::ActionFailed),
            (Error::cdp_msg("x"), ErrorCode::ActionFailed),
            (Error::cdp("M.x", -32000, "x"), ErrorCode::ActionFailed),
            (Error::transport("x"), ErrorCode::ActionFailed),
            (
                Error::from(std::io::Error::other("x")),
                ErrorCode::ActionFailed,
            ),
            (
                Error::from(serde_json::from_str::<u8>("x").unwrap_err()),
                ErrorCode::ActionFailed,
            ),
            (Error::patching("x", "y"), ErrorCode::ActionFailed),
            (
                Error::retry_exhausted(2, Error::timeout("x")),
                ErrorCode::ActionFailed,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(action_code(&error), expected, "{error}");
        }
    }

    #[test]
    fn lagged_navigation_commit_follows_the_main_frame_loader() {
        // Page.navigate: done only once its own loader is current.
        assert_eq!(
            committed_after_lag(Some("new"), Some("old"), Some("new")),
            Some(true)
        );
        assert_eq!(
            committed_after_lag(Some("new"), Some("old"), Some("old")),
            Some(false)
        );
        assert_eq!(
            committed_after_lag(Some("new"), Some("old"), None),
            Some(false)
        );
        // History/reload: a replaced document proves the commit.
        assert_eq!(
            committed_after_lag(None, Some("old"), Some("new")),
            Some(true)
        );
        // Same loader: same-document entry or not yet committed; unknown.
        assert_eq!(committed_after_lag(None, Some("old"), Some("old")), None);
        assert_eq!(committed_after_lag(None, Some("old"), None), None);
    }

    fn css(selector: &str) -> LocatorSpec {
        LocatorSpec::css(selector)
    }

    fn invalid(expectation: &Expectation) -> bool {
        validate_expectation(expectation, 0)
            .is_err_and(|error| error.code() == ErrorCode::InvalidExpectation)
    }

    #[test]
    fn expectations_nest_at_most_eight_deep() {
        let mut expectation = Expectation::DocumentReady;
        // Eight `All` levels put the innermost condition at depth 8.
        for _ in 0..8 {
            expectation = Expectation::All {
                conditions: vec![expectation],
            };
        }
        assert!(validate_expectation(&expectation, 0).is_ok());
        let deeper = Expectation::All {
            conditions: vec![expectation],
        };
        assert!(invalid(&deeper));
    }

    #[test]
    fn all_takes_one_through_sixteen_conditions() {
        let all = |n| Expectation::All {
            conditions: vec![Expectation::DocumentReady; n],
        };
        assert!(invalid(&all(0)));
        assert!(validate_expectation(&all(1), 0).is_ok());
        assert!(validate_expectation(&all(16), 0).is_ok());
        assert!(invalid(&all(17)));
        // A nested invalid `All` fails the whole expectation.
        assert!(invalid(&Expectation::All {
            conditions: vec![Expectation::DocumentReady, all(0)],
        }));
    }

    #[test]
    fn download_started_is_only_valid_on_its_own() {
        assert!(validate_expectation(&Expectation::DownloadStarted, 0).is_ok());
        assert!(invalid(&Expectation::All {
            conditions: vec![Expectation::DownloadStarted],
        }));
        assert!(invalid(&Expectation::All {
            conditions: vec![
                Expectation::Visible { target: css("a") },
                Expectation::DownloadStarted,
            ],
        }));
    }

    #[test]
    fn timeouts_must_be_one_millisecond_through_a_day() {
        for timeout in [0, MAX_ACTION_TIMEOUT_MS + 1, u64::MAX] {
            let error = validate_timeout_ms(timeout, "action").unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidTimeout);
            assert!(error.to_string().contains("action timeout"), "{error}");
        }
        for timeout in [1, 30_000, MAX_ACTION_TIMEOUT_MS] {
            assert!(validate_timeout_ms(timeout, "action").is_ok());
        }
    }

    #[test]
    fn value_mismatch_counts_characters_not_bytes() {
        let fill = Action::fill(css("#name"), "x");
        let error = value_mismatch(
            &fill,
            &serde_json::json!("h\u{e9}llo"),
            &serde_json::json!("\u{1f600}"),
        );
        assert_eq!(error.code(), ErrorCode::ValueMismatch);
        match error.detail() {
            crate::Detail::ValueMismatch {
                selector,
                expected_chars,
                actual_chars,
            } => {
                assert!(selector.contains("#name"), "{selector}");
                assert_eq!((*expected_chars, *actual_chars), (5, 1));
            }
            detail => panic!("unexpected detail {detail:?}"),
        }
        // A non-string counts as empty.
        let error = value_mismatch(&fill, &serde_json::json!("ab"), &serde_json::json!(null));
        assert!(matches!(
            error.detail(),
            crate::Detail::ValueMismatch {
                expected_chars: 2,
                actual_chars: 0,
                ..
            }
        ));
    }
}
