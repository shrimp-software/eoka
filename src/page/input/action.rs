use super::{
    char_key_events, held_key_from_combo, key_event, mouse_event, release_held, typed_key,
    HeldInputState, MouseButton, MouseEventType, Session, Sink,
};
use crate::action::dispatch::Dispatch;
use crate::error::Result;
use crate::stealth::human::profile::{self, HumanSpeed};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// Pause between the pointer moves of a drag.
const DRAG_STEP_PAUSE: Duration = Duration::from_millis(8);

/// The profile engine human actions use.
const HUMAN_SPEED: HumanSpeed = HumanSpeed::Normal;

pub(crate) struct ActionInput {
    session: Session,
    state: OwnedMutexGuard<HeldInputState>,
}

impl ActionInput {
    pub(crate) fn has_held_input(&self) -> bool {
        !self.state.keys.is_empty() || !self.state.mouse_buttons.is_empty()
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
    pub(crate) async fn human_move(&mut self, dispatch: &Dispatch, x: f64, y: f64) -> Result<()> {
        let start = match self.state.pointer {
            Some(pointer) => pointer,
            None => {
                let metrics = dispatch
                    .send(
                        &self.session,
                        "Page.getLayoutMetrics",
                        serde_json::json!({}),
                        true,
                    )
                    .await
                    .ok();
                profile::approach_start(None, profile::viewport_size(metrics.as_ref()))
            }
        };
        for (px, py) in HUMAN_SPEED.path(start, (x, y)) {
            self.move_to(dispatch, px, py).await?;
            HUMAN_SPEED.move_pause().await;
        }
        Ok(())
    }

    pub(crate) async fn click(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        count: i32,
        human: bool,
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
        .await?;
        self.state.pointer = Some((x, y));
        if human {
            profile::click_hold().await;
        }
        let buttons = self
            .state
            .mouse_up_mask(MouseButton::Left)
            .map_err(crate::Error::input_state)?;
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
        .await?;
        self.state.finish_mouse_up(MouseButton::Left);
        Ok(())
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
        self.state.finish_key_up(&id);
        Ok(())
    }

    pub(crate) async fn text<F: std::future::Future<Output = Result<()>>>(
        &mut self,
        dispatch: &Dispatch,
        text: &str,
        mode: crate::InputMode,
        mut before_insert: impl FnMut() -> F,
    ) -> Result<()> {
        if mode == crate::InputMode::Human && !text.is_empty() {
            for ch in text.chars() {
                before_insert().await?;
                let (down, up) = char_key_events(ch, self.state.active_key_modifiers());
                // Reserved so cleanup releases a key whose up was never sent.
                let (id, held) = typed_key(&down);
                self.state
                    .reserve_key_down(id.clone(), held)
                    .map_err(crate::Error::input_state)?;
                self.send_key(dispatch, down).await?;
                profile::key_hold().await;
                self.send_key(dispatch, up).await?;
                self.state.finish_key_up(&id);
                tokio::time::sleep(HUMAN_SPEED.key_gap(ch)).await;
            }
        } else if mode == crate::InputMode::Sequential && !text.is_empty() {
            for ch in text.chars() {
                before_insert().await?;
                Sink::Tracked(dispatch)
                    .send(
                        &self.session,
                        "Input.insertText",
                        serde_json::json!({"text":ch.to_string()}),
                        false,
                    )
                    .await?;
            }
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

    pub(crate) async fn drag(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    ) -> Result<()> {
        self.move_to(dispatch, x, y).await?;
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
                Some(1),
                buttons,
            ),
            false,
        )
        .await?;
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
        let buttons = self
            .state
            .mouse_up_mask(MouseButton::Left)
            .map_err(crate::Error::input_state)?;
        self.send_mouse(
            dispatch,
            mouse_event(
                MouseEventType::MouseReleased,
                end_x,
                end_y,
                Some(MouseButton::Left),
                Some(1),
                buttons,
            ),
            false,
        )
        .await?;
        self.state.finish_mouse_up(MouseButton::Left);
        self.state.pointer = Some((end_x, end_y));
        Ok(())
    }

    /// Release whatever this action still holds; stops at the first failure.
    pub(crate) async fn cleanup(&mut self) -> Result<()> {
        release_held(&self.session, &mut self.state, Sink::Direct, false).await
    }
}
