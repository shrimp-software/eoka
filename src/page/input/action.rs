use super::{
    char_key_events, held_key_from_combo, key_event, mouse_event, release_held, type_char,
    typed_key, HeldInputState, MouseButton, MouseEventType, Session, Sink, Unanswered,
};
use crate::action::{dispatch::Dispatch, key_guard::KeyGuard};
use crate::error::Result;
use crate::stealth::human::profile::{self, HumanSpeed};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::OwnedMutexGuard;

/// Pause between the pointer moves of a drag.
const DRAG_STEP_PAUSE: Duration = Duration::from_millis(8);

/// The profile engine human actions use.
const HUMAN_SPEED: HumanSpeed = HumanSpeed::Normal;

/// Time between two characters when typing on a clock. Chrome draws a
/// frame (17ms) before a page's timers run, and the page gets that turn
/// between characters. A round trip longer than this makes the clock worth it.
pub(crate) const KEY_CLOCK: Duration = Duration::from_millis(20);

/// Characters typed between two that a page took too long over for the clock
/// to be the right one.
const STEADY: usize = 16;

/// The slowest clock: a page that needs more is typed into without one.
const SLOWEST_KEY_CLOCK: Duration = Duration::from_millis(60);

/// Most commands without an answer while typing on a clock, three to a
/// character.
const MAX_UNANSWERED: usize = 48;

pub(crate) struct ActionInput {
    session: Session,
    state: OwnedMutexGuard<HeldInputState>,
    /// Checks keys in the page while typing on a clock.
    pub(crate) guard: Option<Arc<KeyGuard>>,
}

impl ActionInput {
    pub(crate) fn has_held_input(&self) -> bool {
        !self.state.keys.is_empty() || !self.state.mouse_buttons.is_empty()
    }

    /// Whether [`Self::cleanup`] has anything to do.
    pub(crate) fn needs_cleanup(&self) -> bool {
        self.has_held_input() || self.guard.is_some()
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    pub(crate) fn discard_unsent_reservations(&mut self) {
        self.state.keys.clear();
        self.state.mouse_buttons.clear();
    }

    pub(crate) async fn acquire(session: &Session) -> Result<Self> {
        let state = std::sync::Arc::clone(session.held_input())
            .lock_owned()
            .await;
        if !state.mouse_buttons.is_empty() || !state.keys.is_empty() {
            return Err(crate::Error::input_state(
                "Release held input before a high-level action",
            ));
        }
        Ok(Self {
            session: session.clone(),
            state,
            guard: None,
        })
    }

    async fn send_mouse(
        &self,
        dispatch: &Dispatch,
        event: crate::cdp::InputDispatchMouseEvent,
        preparation: bool,
    ) -> Result<()> {
        Sink::Tracked(dispatch)
            .send(
                &self.session,
                "Input.dispatchMouseEvent",
                event,
                preparation,
            )
            .await
    }

    async fn send_key(
        &self,
        dispatch: &Dispatch,
        event: crate::cdp::InputDispatchKeyEventFull,
    ) -> Result<()> {
        Sink::Tracked(dispatch)
            .send(&self.session, "Input.dispatchKeyEvent", event, false)
            .await
    }

    async fn pointer_to(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        preparation: bool,
    ) -> Result<()> {
        let buttons = self.state.mouse_button_mask();
        self.send_mouse(
            dispatch,
            mouse_event(MouseEventType::MouseMoved, x, y, None, None, buttons),
            preparation,
        )
        .await?;
        self.state.pointer = Some((x, y));
        Ok(())
    }

    /// Turn the mouse wheel at `(x, y)`; a preparation command.
    pub(crate) async fn wheel(
        &mut self,
        dispatch: &Dispatch,
        (x, y): (f64, f64),
        (delta_x, delta_y): (f64, f64),
    ) -> Result<()> {
        let buttons = self.state.mouse_button_mask();
        let mut event = mouse_event(MouseEventType::MouseWheel, x, y, None, None, buttons);
        event.delta_x = Some(delta_x);
        event.delta_y = Some(delta_y);
        self.send_mouse(dispatch, event, true).await?;
        self.state.pointer = Some((x, y));
        Ok(())
    }

    /// Where the pointer is, if anything has moved it.
    pub(crate) fn pointer(&self) -> Option<(f64, f64)> {
        self.state.pointer
    }

    /// Pixels one wheel notch scrolls for this target's identity.
    pub(crate) fn wheel_notch(&self) -> f64 {
        self.state.wheel_notch()
    }

    /// Move the pointer before input; a preparation command.
    pub(crate) async fn move_to(&mut self, dispatch: &Dispatch, x: f64, y: f64) -> Result<()> {
        self.pointer_to(dispatch, x, y, true).await
    }

    /// Move the pointer as the action itself (hover).
    pub(crate) async fn hover(&mut self, dispatch: &Dispatch, x: f64, y: f64) -> Result<()> {
        self.pointer_to(dispatch, x, y, false).await
    }

    /// Follow the human profile's path from the real pointer. An untouched
    /// page has no pointer, and then the path comes in from a random point
    /// in the viewport, as `Human::move_to` does.
    /// With `stop_short` the last point is left for the caller to send.
    pub(crate) async fn human_move(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        target: Option<(f64, f64)>,
        stop_short: bool,
    ) -> Result<()> {
        // A read, not input: sent directly, outside the action's dispatch record.
        let metrics = self
            .session
            .send::<_, serde_json::Value>("Page.getLayoutMetrics", &serde_json::json!({}))
            .await
            .ok();
        let viewport = profile::viewport_size(metrics.as_ref());
        let start = profile::approach_start(self.state.pointer, viewport);
        let mut path = HUMAN_SPEED.motion(start, (x, y), target, Some(viewport));
        if stop_short {
            // The caller's own move ends the path; no point before it may
            // land in its pixel, or that move would have zero movement.
            path.pop();
            while path
                .last()
                .is_some_and(|&(point, _)| profile::same_pixel(point, (x, y)))
            {
                path.pop();
            }
        }
        let pacer = profile::Pacer::new(path).from(self.state.pointer);
        super::paced_moves(
            &self.session,
            &mut self.state,
            Sink::Tracked(dispatch),
            pacer,
        )
        .await
    }

    async fn press_left(
        &mut self,
        dispatch: &Dispatch,
        (x, y): (f64, f64),
        count: i32,
    ) -> Result<()> {
        let buttons = self
            .state
            .reserve_mouse_down(MouseButton::Left, (x, y))
            .map_err(crate::Error::input_state)?;
        self.send_mouse(
            dispatch,
            mouse_event(
                MouseEventType::MousePressed,
                x,
                y,
                Some(MouseButton::Left),
                Some(count),
                buttons,
            ),
            false,
        )
        .await
    }

    async fn release_left(
        &mut self,
        dispatch: &Dispatch,
        (x, y): (f64, f64),
        count: i32,
    ) -> Result<()> {
        let buttons = self
            .state
            .mouse_up_mask(MouseButton::Left)
            .map_err(crate::Error::input_state)?;
        // Released once sent, not once answered: a click or drop handler that
        // opens a dialog gets no answer until the dialog closes, and the
        // action may end first. Cleanup must not send the release twice.
        self.state.forget_mouse_button(MouseButton::Left);
        self.send_mouse(
            dispatch,
            mouse_event(
                MouseEventType::MouseReleased,
                x,
                y,
                Some(MouseButton::Left),
                Some(count),
                buttons,
            ),
            false,
        )
        .await
    }

    pub(crate) async fn click(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        count: i32,
        human: bool,
    ) -> Result<()> {
        self.press_left(dispatch, (x, y), count).await?;
        self.state.pointer = Some((x, y));
        if human {
            profile::click_hold().await;
        }
        match self.release_left(dispatch, (x, y), count).await {
            // The press landed and the page's session ended before Chrome
            // answered the release: the click closed its own window (a
            // `window.close()` handler). Verification decides what it did.
            Err(error)
                if crate::error::classify::cdp_failure(&error)
                    == Some(crate::error::classify::CdpFailure::SessionGone) =>
            {
                tracing::debug!("click release raced its window closing: {error}");
                Ok(())
            }
            result => result,
        }
    }

    /// Select everything in the focused field from the keyboard, as a person
    /// does before retyping it: the platform's shortcut modifier goes down,
    /// then A, then the modifier comes up.
    pub(crate) async fn select_all(&mut self, dispatch: &Dispatch) -> Result<()> {
        let modifier = if cfg!(target_os = "macos") {
            "Meta"
        } else {
            "Control"
        };
        let (id, held) = held_key_from_combo(modifier);
        let modifiers = self
            .state
            .reserve_key_down(id.clone(), held.clone())
            .map_err(crate::Error::input_state)?;
        if let Err(error) = self
            .send_key(
                dispatch,
                key_event(&held, crate::cdp::KeyEventType::KeyDown, modifiers),
            )
            .await
        {
            self.state.forget_key(&id);
            return Err(error);
        }
        profile::shift_lead().await;
        let typed = type_char(
            &self.session,
            &mut self.state,
            Sink::Tracked(dispatch),
            'a',
            HUMAN_SPEED.keystroke().0,
        )
        .await;
        profile::shift_trail().await;
        let (held, modifiers) = self
            .state
            .key_up_event(&id)
            .map_err(crate::Error::input_state)?;
        let released = self
            .send_key(
                dispatch,
                key_event(&held, crate::cdp::KeyEventType::KeyUp, modifiers),
            )
            .await;
        self.state.forget_key(&id);
        typed.and(released)
    }

    pub(crate) async fn key(&mut self, dispatch: &Dispatch, key: &str) -> Result<()> {
        let (id, held) = held_key_from_combo(key);
        let modifiers = self
            .state
            .reserve_key_down(id.clone(), held.clone())
            .map_err(crate::Error::input_state)?
            | held.combo_modifiers;
        self.send_key(
            dispatch,
            key_event(&held, crate::cdp::KeyEventType::KeyDown, modifiers),
        )
        .await?;
        self.send_key(
            dispatch,
            key_event(&held, crate::cdp::KeyEventType::KeyUp, modifiers),
        )
        .await?;
        self.state.forget_key(&id);
        Ok(())
    }

    pub(crate) async fn text<F: Future<Output = Result<()>>>(
        &mut self,
        dispatch: &Dispatch,
        text: &str,
        mode: crate::InputMode,
        mut before_insert: impl FnMut() -> F,
    ) -> Result<()> {
        let text = &*crate::util::line_feeds(text);
        if mode == crate::InputMode::Human && !text.is_empty() {
            let pace = profile::fit_typing(text.chars().count(), dispatch.deadline());
            for ch in text.chars() {
                before_insert().await?;
                let (hold, gap) = HUMAN_SPEED.keystroke();
                let (hold, gap) = (hold.mul_f64(pace), gap.mul_f64(pace));
                type_char(
                    &self.session,
                    &mut self.state,
                    Sink::Tracked(dispatch),
                    ch,
                    hold,
                )
                .await?;
                tokio::time::sleep(gap).await;
            }
        } else if mode == crate::InputMode::Sequential && !text.is_empty() {
            self.machine_text(dispatch, text, before_insert).await?;
        } else {
            before_insert().await?;
            Sink::Tracked(dispatch)
                .send(
                    &self.session,
                    "Input.insertText",
                    serde_json::json!({"text":text}),
                    false,
                )
                .await?;
        }
        Ok(())
    }

    /// Real keystrokes at machine speed: a page sees keydown, keypress and
    /// keyup around each input event, as it does from a keyboard. With a
    /// guard, all but the last character go out on a clock; the last one
    /// follows alone, as it is often what submits a form and leaves the page.
    async fn machine_text<F: Future<Output = Result<()>>>(
        &mut self,
        dispatch: &Dispatch,
        text: &str,
        mut before_insert: impl FnMut() -> F,
    ) -> Result<()> {
        let chars: Vec<char> = text.chars().collect();
        let mut rest = chars.as_slice();
        let mut clock = KEY_CLOCK;
        while let (Some(guard), Some((_, most))) = (self.guard.clone(), rest.split_last()) {
            if most.is_empty() || clock > SLOWEST_KEY_CLOCK {
                self.remove_guard().await;
                break;
            }
            futures_util::future::try_join(before_insert(), guard.start()).await?;
            let typed = self.clocked_text(dispatch, most, &guard, clock).await?;
            rest = rest.get(typed..).unwrap_or_default();
            // Cut short: the check above tells whether the page only needed
            // more time, now and then or for every character.
            if typed < STEADY {
                clock = clock * 3 / 2;
            }
        }
        for &ch in rest {
            before_insert().await?;
            self.machine_char(dispatch, ch).await?;
        }
        Ok(())
    }

    /// One keystroke at machine speed, answered before this returns.
    pub(crate) async fn machine_char(&mut self, dispatch: &Dispatch, ch: char) -> Result<()> {
        let sink = Sink::Tracked(dispatch);
        type_char(&self.session, &mut self.state, sink, ch, Duration::ZERO).await
    }

    /// Type `chars` one `clock` apart without waiting for Chrome's answers,
    /// until `guard` drops a key. Returns how many were typed. The last one
    /// sent counts as held until every answer is in: an action cancelled
    /// before that releases it, which Chrome answers after the keys ahead.
    async fn clocked_text(
        &mut self,
        dispatch: &Dispatch,
        chars: &[char],
        guard: &Arc<KeyGuard>,
        clock: Duration,
    ) -> Result<usize> {
        let stopped = Arc::new(AtomicBool::new(false));
        let unanswered = Unanswered::new(dispatch);
        let mut keys = 0;
        let mut held = None;
        for &ch in chars {
            if stopped.load(Ordering::Acquire) {
                break;
            }
            if let Some(id) = held.take() {
                self.state.forget_key(&id);
            }
            let sink = Sink::Queued(&unanswered);
            type_char(&self.session, &mut self.state, sink, ch, Duration::ZERO).await?;
            keys += 1 + usize::from(crate::keyboard::char_key(ch).2);
            let (id, key) = typed_key(&char_key_events(ch, 0).0);
            self.state
                .reserve_key_down(id.clone(), key)
                .map_err(crate::Error::input_state)?;
            held = Some(id);
            let (guard, stopped) = (guard.clone(), stopped.clone());
            unanswered.send(async move {
                if guard.stopped().await? {
                    stopped.store(true, Ordering::Release);
                }
                Ok(())
            })?;
            tokio::time::sleep(clock).await;
            unanswered.drain(MAX_UNANSWERED).await?;
        }
        unanswered.drain(0).await?;
        if let Some(id) = held {
            self.state.forget_key(&id);
        }
        guard.finish(keys).await
    }

    async fn remove_guard(&mut self) {
        if let Some(guard) = &self.guard {
            guard.remove().await;
            self.guard = None;
        }
    }

    pub(crate) async fn drag(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    ) -> Result<()> {
        self.move_to(dispatch, x, y).await?;
        self.press_left(dispatch, (x, y), 1).await?;
        for step in 1..=24 {
            let t = f64::from(step) / 24.0;
            let shifted = t - 1.0;
            let t = 1.0 + 2.70158 * shifted.powi(3) + 1.70158 * shifted.powi(2);
            let (px, py) = (x + dx * t, y + dy * t);
            self.state.mouse_buttons.insert(MouseButton::Left, (px, py));
            self.pointer_to(dispatch, px, py, false).await?;
            tokio::time::sleep(DRAG_STEP_PAUSE).await;
        }
        let (end_x, end_y) = (x + dx, y + dy);
        self.release_left(dispatch, (end_x, end_y), 1).await?;
        self.state.pointer = Some((end_x, end_y));
        Ok(())
    }

    /// Release whatever this action still holds; stops at the first failure.
    pub(crate) async fn cleanup(&mut self) -> Result<()> {
        let released = release_held(&self.session, &mut self.state, Sink::Direct, false).await;
        // After the release, which Chrome answers behind any key on its way.
        self.remove_guard().await;
        released
    }
}
