use super::held::HeldKeyId;
use super::{
    after_press, char_key_events, held_key_from_combo, key_event, keyups, mouse_event, press_combo,
    release_held, type_char, type_char_then, typed_key, HeldInputState, MouseButton,
    MouseEventType, Moves, Session, Sink,
};
use crate::action::dispatch::Dispatch;
use crate::error::Result;
use crate::stealth::human::profile::{self, HumanSpeed, Steering};
use futures_util::future::{join, select, Either};
use std::future::Future;
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// Key events a popup may have on the wire at once.
const POPUP_KEYS_IN_FLIGHT: usize = 32;
/// Pause between the pointer moves of a drag.
const DRAG_STEP_PAUSE: Duration = Duration::from_millis(8);
/// How many steps a drag takes.
const DRAG_STEPS: u32 = 24;

/// How far the pointer moves to start an HTML drag; Chrome wants over 3px.
const DRAG_START: f64 = 6.0;

/// The profile engine human actions use.
const HUMAN_SPEED: HumanSpeed = HumanSpeed::Normal;

/// The key that shortcuts such as "select all" are held with.
const SHORTCUT: &str = if cfg!(target_os = "macos") {
    "Meta"
} else {
    "Control"
};

/// How long after the release a [`ActionInput::click_watched`] waits for its
/// watch, which can miss the release on a busy page.
const WATCH_WAIT: Duration = Duration::from_millis(250);

/// What [`ActionInput::text`] asks before each character.
pub(crate) trait Typist {
    /// Whether the next character may be typed.
    fn ready(&self) -> impl Future<Output = Result<()>> + Send;

    /// For a distant Chrome: asked right after a character's keys went out, of
    /// which `keyups` are releases, so that the next [`Self::ready`] need not
    /// wait for another answer. It must not trust an answer from before those
    /// keys reached the page.
    fn look_ahead(&self, _keyups: u32) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

impl<F, R> Typist for F
where
    F: Fn() -> R,
    R: Future<Output = Result<()>> + Send,
{
    fn ready(&self) -> impl Future<Output = Result<()>> + Send {
        self()
    }
}

/// What becomes of a tab in typed text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    /// The Tab key is pressed, which moves on to the next field.
    Key,
    /// It goes into the field like any other text.
    Text,
}

/// What the moves of a drag may do, asked once its button is down.
#[derive(PartialEq)]
pub(crate) enum HeldMoves {
    /// Name the button and start the page's HTML drag and drop, past the
    /// iframes on the way that hang.
    HtmlDrag { hanging: Vec<Area> },
    /// Name the button: [`super::MOUSE_DRAG`] prevents drag and drop.
    Named,
    /// Name no button: naming it might start a drag nobody asked for.
    Unnamed,
}

/// A part of the page's viewport.
#[derive(Debug, PartialEq)]
pub(crate) struct Area {
    pub(crate) left: f64,
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
}

impl Area {
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }
}

/// What an action does where a person's path has taken the pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathEnd {
    /// It presses, once the pointer has arrived.
    Press,
    /// It makes the last move itself: the path stops one point short.
    Move,
    /// It turns the wheel.
    Wheel,
}

/// Where a drag's pointer is after each step: slow, fast, then slow into the
/// end, as a hand that places something moves. It never passes the end and
/// never turns back: carousels take the last movement for the direction of the
/// swipe, and maps glide on with the speed left at the release.
fn drag_path(from: (f64, f64), to: (f64, f64)) -> impl Iterator<Item = (f64, f64)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    (1..=DRAG_STEPS).map(move |step| {
        if step == DRAG_STEPS {
            return to;
        }
        let t = f64::from(step) / f64::from(DRAG_STEPS);
        let part = 1.0 - (1.0 - t).powi(3) * (1.0 + 3.0 * t);
        // By whole pixels, as a mouse; cut off, not rounded, to stay short.
        (from.0 + (dx * part).trunc(), from.1 + (dy * part).trunc())
    })
}

/// How long a page that draws its form anew for a choice may take to do so: the
/// next timer or two, and the frame after.
pub(crate) const REDRAWS_SOON: Duration = Duration::from_millis(30);

pub(crate) struct ActionInput {
    session: Session,
    state: OwnedMutexGuard<HeldInputState>,
    redrawn: bool,
}

impl ActionInput {
    pub(crate) fn has_held_input(&self) -> bool {
        !self.state.keys.is_empty()
            || !self.state.mouse_buttons.is_empty()
            || self.state.html_drag.is_some()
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
            redrawn: false,
        })
    }

    /// The cleanup could not release what is still held.
    pub(crate) fn note_leftover(&mut self) {
        self.state.leftover = true;
    }

    /// An action for which the page may draw its form anew went through.
    pub(crate) fn note_acted(&mut self) {
        self.state.acted = Some(tokio::time::Instant::now());
    }

    /// Gives the page a moment to do so, so that a fill finds the new field. It
    /// cannot type again once the page may have acted on the text.
    pub(crate) async fn let_redraw(&self) {
        // In the page a timer goes off after the page's earlier ones, however
        // busy the page is. Those of a hidden tab may take a second.
        const WAIT: &str =
            "function(ms){if(!document.hidden)return new Promise(done=>setTimeout(done,ms))}";
        const AT_MOST: Duration = Duration::from_secs(1);
        let Some(until) = self.state.acted.map(|acted| acted + REDRAWS_SOON) else {
            return;
        };
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return;
        }
        // A distant page has had the time by when the fill reaches it.
        if self.session.transport().distance().is_none() {
            let ms = [serde_json::json!(REDRAWS_SOON.as_millis())];
            let page = crate::action::call_in_top_world(&self.session, WAIT, &ms);
            let _ = tokio::time::timeout(AT_MOST, page).await;
        }
        tokio::time::sleep_until(until).await;
    }

    /// Make Chrome draw the page anew within `limit`; only once per action.
    /// Whether it was asked to now.
    pub(crate) async fn redraw_once(&mut self, limit: std::time::Duration) -> bool {
        if std::mem::replace(&mut self.redrawn, true) {
            return false;
        }
        match tokio::time::timeout(limit, self.session.redraw()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::debug!("Chrome did not draw the page anew: {error}"),
            Err(_) => tracing::debug!("Chrome did not draw the page anew within {limit:?}"),
        }
        true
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
        button: Option<MouseButton>,
        preparation: bool,
    ) -> Result<()> {
        let buttons = self.state.mouse_button_mask();
        self.send_mouse(
            dispatch,
            mouse_event(MouseEventType::MouseMoved, x, y, button, None, buttons),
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
        self.pointer_to(dispatch, x, y, None, true).await
    }

    /// Move the pointer as the action itself (hover).
    pub(crate) async fn hover(&mut self, dispatch: &Dispatch, x: f64, y: f64) -> Result<()> {
        self.pointer_to(dispatch, x, y, None, false).await
    }

    /// Follow the human profile's path from the real pointer. An untouched
    /// page has no pointer, and then the path comes in from a random point
    /// in the viewport, as `Human::move_to` does.
    /// `next` is what the caller does there. A `route` replaces the usual wide
    /// curve.
    pub(crate) async fn human_move(
        &mut self,
        dispatch: &Dispatch,
        x: f64,
        y: f64,
        target: Option<(f64, f64)>,
        next: PathEnd,
        route: Option<Steering>,
    ) -> Result<()> {
        // A read, not input: sent directly, outside the action's dispatch record.
        let metrics = self
            .session
            .send::<_, serde_json::Value>("Page.getLayoutMetrics", &serde_json::json!({}))
            .await
            .ok();
        let viewport = profile::viewport_size(metrics.as_ref());
        let start = profile::approach_start(self.state.pointer, viewport);
        let mut path = match route {
            Some(route) => HUMAN_SPEED.steer(start, &route, (x, y), target),
            None => HUMAN_SPEED.motion(start, (x, y), target, Some(viewport)),
        };
        if next == PathEnd::Move {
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
            next != PathEnd::Press,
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
        // An action says itself which click of a row this is.
        self.state.end_click_row();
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
        self.finish_click(dispatch, (x, y), count, human).await
    }

    /// One click at a person's pace, and what `watch` answers, unless that
    /// takes over [`WATCH_WAIT`] from the release.
    pub(crate) async fn click_watched<T>(
        &mut self,
        dispatch: &Dispatch,
        at: (f64, f64),
        watch: impl Future<Output = T>,
    ) -> Result<Option<T>> {
        self.press_left(dispatch, at, 1).await?;
        let finish = std::pin::pin!(self.finish_click(dispatch, at, 1, true));
        let watch = std::pin::pin!(watch);
        match select(finish, watch).await {
            Either::Left((finished, watch)) => {
                finished?;
                Ok(tokio::time::timeout(WATCH_WAIT, watch).await.ok())
            }
            Either::Right((seen, finish)) => {
                finish.await?;
                Ok(Some(seen))
            }
        }
    }

    /// Holds the button and releases it.
    async fn finish_click(
        &mut self,
        dispatch: &Dispatch,
        (x, y): (f64, f64),
        count: i32,
        human: bool,
    ) -> Result<()> {
        self.state.pointer = Some((x, y));
        if human {
            profile::click_hold().await;
        }
        after_press(self.release_left(dispatch, (x, y), count).await)
    }

    /// Select everything in the focused field from the keyboard, as a person
    /// does before retyping it: the platform's shortcut modifier goes down,
    /// then A, then the modifier comes up.
    pub(crate) async fn select_all(&mut self, dispatch: &Dispatch) -> Result<()> {
        let modifier = self.hold_key(dispatch, SHORTCUT).await?;
        profile::shift_lead().await;
        let typed = type_char(
            &self.session,
            &mut self.state,
            Sink::Tracked(dispatch),
            'a',
            Some(HUMAN_SPEED.keystroke().0),
        )
        .await;
        profile::shift_trail().await;
        typed.and(self.let_go(dispatch, &modifier).await)
    }

    /// Move the caret to the end of its line or, with `document`, of all the
    /// text, with the platform's key for it.
    pub(crate) async fn end_key(
        &mut self,
        dispatch: &Dispatch,
        document: bool,
        human: bool,
    ) -> Result<()> {
        let (shortcut, key) = match (cfg!(target_os = "macos"), document) {
            (true, true) => (true, "ArrowDown"),
            (true, false) => (true, "ArrowRight"),
            (false, document) => (document, "End"),
        };
        if !human {
            let combo = if shortcut {
                format!("{SHORTCUT}+{key}")
            } else {
                key.to_owned()
            };
            return self.key(dispatch, &combo).await;
        }
        let (hold, gap) = HUMAN_SPEED.keystroke();
        let modifier = if shortcut {
            let id = self.hold_key(dispatch, SHORTCUT).await?;
            profile::shift_lead().await;
            Some(id)
        } else {
            None
        };
        let key = self.hold_key(dispatch, key).await?;
        tokio::time::sleep(hold).await;
        self.let_go(dispatch, &key).await?;
        if let Some(id) = modifier {
            profile::shift_trail().await;
            self.let_go(dispatch, &id).await?;
        }
        tokio::time::sleep(gap).await;
        Ok(())
    }

    /// Press a key and keep it down.
    async fn hold_key(&mut self, dispatch: &Dispatch, key: &str) -> Result<HeldKeyId> {
        let (id, held) = held_key_from_combo(key);
        let modifiers = self
            .state
            .reserve_key_down(id.clone(), held.clone())
            .map_err(crate::Error::input_state)?;
        let down = key_event(&held, crate::cdp::KeyEventType::KeyDown, modifiers);
        if let Err(error) = self.send_key(dispatch, down).await {
            self.state.forget_key(&id);
            return Err(error);
        }
        Ok(id)
    }

    /// Release a key that [`Self::hold_key`] pressed.
    async fn let_go(&mut self, dispatch: &Dispatch, id: &HeldKeyId) -> Result<()> {
        let (held, modifiers) = self
            .state
            .key_up_event(id)
            .map_err(crate::Error::input_state)?;
        let up = key_event(&held, crate::cdp::KeyEventType::KeyUp, modifiers);
        let released = self.send_key(dispatch, up).await;
        self.state.forget_key(id);
        released
    }

    /// Press and release a key or combination at machine speed.
    pub(crate) async fn key(&mut self, dispatch: &Dispatch, key: &str) -> Result<()> {
        let sink = Sink::Tracked(dispatch);
        press_combo(&self.session, &mut self.state, sink, key, None).await
    }

    /// Pick the option an open `<select>` popup is on. Only the press is sent:
    /// it closes the popup, and Chrome keeps the release of a real Enter from
    /// the page, but would hand it a dispatched one.
    pub(crate) async fn popup_enter(&mut self, dispatch: &Dispatch) -> Result<()> {
        let (_, held) = held_key_from_combo("Enter");
        let press = key_event(
            &held,
            crate::cdp::KeyEventType::KeyDown,
            held.combo_modifiers,
        );
        self.send_key(dispatch, press).await
    }

    /// Press keys in an open `<select>` popup: `anchor` (Home or End), the
    /// characters of `typed`, then `arrows` steps (negative: up). They go out
    /// without waiting for each reply, so a slow link neither adds a round
    /// trip per key nor separates the letters by the second after which Chrome
    /// takes the next one for a new search.
    pub(crate) async fn popup_keys(
        &mut self,
        dispatch: &Dispatch,
        anchor: Option<&str>,
        typed: &str,
        arrows: i64,
    ) -> Result<()> {
        use crate::cdp::KeyEventType::{KeyDown, KeyUp};
        use futures_util::future::{BoxFuture, FutureExt};
        use futures_util::stream::{FuturesUnordered, StreamExt};
        let named = |key: &str| {
            let (id, held) = held_key_from_combo(key);
            let events = [
                key_event(&held, KeyDown, held.combo_modifiers),
                key_event(&held, KeyUp, held.combo_modifiers),
            ];
            ((id, held), events)
        };
        let letter = |ch| {
            let (down, up) = char_key_events(ch, 0);
            (typed_key(&down), [down, up])
        };
        let arrow = if arrows < 0 { "ArrowUp" } else { "ArrowDown" };
        let steps = (0..arrows.unsigned_abs()).map(|_| named(arrow));
        let presses = anchor.map(named).into_iter();
        let presses = presses.chain(typed.chars().map(letter)).chain(steps);
        let (keys, events): (Vec<_>, Vec<_>) = presses.unzip();
        // Held until every release is answered, so that cleanup can release
        // the keys of a cancelled action.
        self.state.keys.extend(keys);
        let session = &self.session;
        let mut answers = FuturesUnordered::<BoxFuture<'_, Result<()>>>::new();
        for event in events.into_iter().flatten() {
            // An observer may take its time over one key; the next must not pass it.
            dispatch.announce(false).await?;
            if answers.len() >= POPUP_KEYS_IN_FLIGHT {
                answers.next().await.transpose()?;
            }
            answers.push(Box::pin(Sink::Tracked(dispatch).send_announced(
                session,
                "Input.dispatchKeyEvent",
                event,
                false,
            )));
            // The first look for an answer writes the event.
            answers.next().now_or_never().flatten().transpose()?;
        }
        while let Some(answer) = answers.next().await {
            answer?;
        }
        self.state.keys.clear();
        Ok(())
    }

    pub(crate) async fn text(
        &mut self,
        dispatch: &Dispatch,
        text: &str,
        mode: crate::InputMode,
        tab: Tab,
        typist: impl Typist,
    ) -> Result<()> {
        let text = &*crate::util::line_feeds(text);
        // From afar each answer waited for is a round trip.
        let distant = self.session.transport().distance().is_some();
        let ahead = |ch, more| distant && more && !(ch == '\t' && tab == Tab::Text);
        if mode == crate::InputMode::Human && !text.is_empty() {
            let end = profile::typing_end(dispatch.deadline());
            let total = text.chars().count();
            for (typed, ch) in text.chars().enumerate() {
                typist.ready().await?;
                // Asked again for each character: a host slower than expected
                // gets shorter pauses instead of missing the deadline.
                let pace = profile::fit_typing(total - typed, end);
                let (hold, gap) = HUMAN_SPEED.keystroke();
                let (hold, gap) = (hold.mul_f64(pace), gap.mul_f64(pace));
                if ahead(ch, typed + 1 < total) {
                    let look = typist.look_ahead(keyups(ch));
                    let then = join(look, tokio::time::sleep(gap));
                    self.character_then(dispatch, ch, Some(hold), then).await?;
                } else {
                    self.character(dispatch, ch, tab, Some(hold)).await?;
                    tokio::time::sleep(gap).await;
                }
            }
        } else if mode == crate::InputMode::Sequential && !text.is_empty() {
            // Real keystrokes at machine speed: a page sees keydown, keypress
            // and keyup around each input event, as it does from a keyboard.
            let mut rest = text.chars();
            while let Some(ch) = rest.next() {
                typist.ready().await?;
                if ahead(ch, !rest.as_str().is_empty()) {
                    let look = typist.look_ahead(keyups(ch));
                    self.character_then(dispatch, ch, None, look).await?;
                } else {
                    self.character(dispatch, ch, tab, None).await?;
                }
            }
        } else {
            typist.ready().await?;
            self.insert(dispatch, text).await?;
        }
        Ok(())
    }

    /// Type one character of a text, holding its key for `hold`.
    async fn character(
        &mut self,
        dispatch: &Dispatch,
        ch: char,
        tab: Tab,
        hold: Option<Duration>,
    ) -> Result<()> {
        if ch == '\t' && tab == Tab::Text {
            self.insert(dispatch, "\t").await?;
            if let Some(hold) = hold {
                tokio::time::sleep(hold).await;
            }
            return Ok(());
        }
        let sink = Sink::Tracked(dispatch);
        type_char(&self.session, &mut self.state, sink, ch, hold).await
    }

    /// Type one character of a text without waiting for an answer before its
    /// last key event is out, then wait for all of them and for `then`.
    async fn character_then<T: Send>(
        &mut self,
        dispatch: &Dispatch,
        ch: char,
        hold: Option<Duration>,
        then: impl Future<Output = T> + Send,
    ) -> Result<()> {
        type_char_then(&self.session, &mut self.state, dispatch, ch, hold, then).await
    }

    /// Insert `text` without key presses.
    async fn insert(&self, dispatch: &Dispatch, text: &str) -> Result<()> {
        let text = serde_json::json!({ "text": text });
        Sink::Tracked(dispatch)
            .send(&self.session, "Input.insertText", text, false)
            .await
    }

    /// Types `text` like [`crate::InputMode::Sequential`], but with one
    /// insertion for what can go in at once; see [`strokes`].
    pub(crate) async fn lines<F: std::future::Future<Output = Result<()>>>(
        &mut self,
        dispatch: &Dispatch,
        text: &str,
        mut before_insert: impl FnMut() -> F,
    ) -> Result<()> {
        for stroke in strokes(&crate::util::line_feeds(text)) {
            before_insert().await?;
            match stroke {
                Stroke::Key(ch) => self.character(dispatch, ch, Tab::Text, None).await?,
                Stroke::Text(text) => self.insert(dispatch, &text).await?,
            }
        }
        Ok(())
    }

    /// Drag from `(x, y)` by `(dx, dy)`. `moves` is asked once the button is
    /// down (libraries mark their element draggable on the press) whether the
    /// page takes this as HTML drag and drop. Chrome starts one only on moves
    /// that name the left button, and then turns the rest of the drag into
    /// drag events itself. Returns whether it is one; if so, the caller ends
    /// it with [`Self::html_drag_ended`] or [`Self::cleanup`]. `drawn` tells
    /// whether the page and the dragged element's document have both drawn a
    /// frame since it was called.
    pub(crate) async fn drag<F, D>(
        &mut self,
        dispatch: &Dispatch,
        (x, y): (f64, f64),
        (dx, dy): (f64, f64),
        moves: impl FnOnce() -> F,
        drawn: impl Fn() -> D,
    ) -> Result<bool>
    where
        F: Future<Output = HeldMoves>,
        D: Future<Output = bool>,
    {
        if self.state.pointer != Some((x, y)) {
            self.move_to(dispatch, x, y).await?;
        }
        self.press_left(dispatch, (x, y), 1).await?;
        let moves = moves().await;
        let button = (moves != HeldMoves::Unnamed).then_some(MouseButton::Left);
        let (draggable, hanging) = match moves {
            HeldMoves::HtmlDrag { hanging } => (true, hanging),
            HeldMoves::Named | HeldMoves::Unnamed => (false, Vec::new()),
        };
        let mut from = (x, y);
        if draggable {
            self.state.html_drag = Some((x, y));
            // The first step may already leave a small cross-site frame, which
            // would then never see the pointer move: start the drag inside.
            let part = (DRAG_START / dx.hypot(dy)).min(1.0);
            from = (x + dx * part, y + dy * part);
            self.pointer_to(dispatch, from.0, from.1, button, false)
                .await?;
        }
        let end = (x + dx, y + dy);
        // Chrome keeps the drop of an HTML drag back until every move of it is
        // answered, so none goes to an iframe that hangs.
        let path = drag_path(from, end)
            .filter(|&at| at == end || !hanging.iter().any(|area| area.contains(at)));
        self.drag_moves(dispatch, from, path, button, drawn).await?;
        self.release_left(dispatch, end, 1).await?;
        self.state.pointer = Some(end);
        Ok(draggable)
    }

    /// The moves of a drag, each made once the last one is answered. If one
    /// gets no answer while its page draws, the pointer is over a cross-site
    /// iframe that hangs: the ones after it only keep the pace, until one is
    /// answered. The last one has to be.
    async fn drag_moves<D: Future<Output = bool>>(
        &mut self,
        dispatch: &Dispatch,
        from: (f64, f64),
        path: impl Iterator<Item = (f64, f64)>,
        button: Option<MouseButton>,
        drawn: impl Fn() -> D,
    ) -> Result<()> {
        let buttons = self.state.mouse_button_mask();
        let mut moves = Moves::new(&self.session, Sink::Tracked(dispatch));
        let mut at = from;
        for next in path {
            let answered = !moves.is_waiting();
            // A mouse that stands still sends no move.
            if next != at {
                at = next;
                self.state.mouse_buttons.insert(MouseButton::Left, at);
                let moved = MouseEventType::MouseMoved;
                let event = mouse_event(moved, at.0, at.1, button, None, buttons);
                moves.send(at, event, false).await?;
                if answered {
                    moves.arrive(&mut self.state, &drawn).await?;
                }
            }
            let pause = tokio::time::Instant::now() + DRAG_STEP_PAUSE;
            while let Ok(answer) =
                tokio::time::timeout_at(pause, moves.answer(&mut self.state)).await
            {
                answer?;
            }
        }
        moves.arrived(&mut self.state).await
    }

    /// The source page saw its HTML drag end, so cleanup need not end it.
    pub(crate) fn html_drag_ended(&mut self) {
        self.state.html_drag = None;
    }

    /// Release whatever this action still holds; stops at the first failure.
    pub(crate) async fn cleanup(&mut self) -> Result<()> {
        release_held(&self.session, &mut self.state, Sink::Direct, false).await
    }
}

/// A key press or a piece of text that goes in at once.
#[derive(Debug, PartialEq)]
enum Stroke {
    Key(char),
    Text(String),
}

/// `text` for an editor that builds a document from what is typed: Enter for
/// each line break, because editors keep an inserted one inside a paragraph or
/// drop it, and a key for each further space in a gap between words, because
/// Chrome shows a gap that was inserted as one space.
fn strokes(text: &str) -> Vec<Stroke> {
    let mut strokes = Vec::new();
    let (mut piece, mut in_words) = (String::new(), false);
    for ch in text.chars() {
        let gap = ch == ' ' && in_words && (piece.is_empty() || piece.ends_with(' '));
        if ch != '\n' && !gap {
            in_words |= ch != ' ';
            piece.push(ch);
            continue;
        }
        if !piece.is_empty() {
            strokes.push(Stroke::Text(std::mem::take(&mut piece)));
        }
        strokes.push(Stroke::Key(ch));
        in_words &= gap;
    }
    if !piece.is_empty() {
        strokes.push(Stroke::Text(piece));
    }
    strokes
}

#[cfg(test)]
mod tests {
    use super::super::coordinated::MOVE_PATIENCE;
    use super::*;
    use crate::cdp::test_peer::{self, next_command, send_json, Peer};
    use crate::cdp::Connection;
    use crate::InputMode;

    #[test]
    fn an_editor_gets_enter_and_the_text_between_at_once() {
        let spelled = |text: &str| -> String {
            strokes(text)
                .iter()
                .map(|stroke| match stroke {
                    Stroke::Key(ch) => format!("<{ch}>"),
                    Stroke::Text(text) => format!("[{text}]"),
                })
                .collect()
        };
        assert_eq!(
            spelled("One two.\n\n  if x\n"),
            "[One two.]<\n><\n>[  if x]<\n>"
        );
        assert_eq!(spelled("a   b c\n   d  "), "[a ]< >< >[b c]<\n>[   d ]< >");
        assert_eq!(spelled("\tx\n    "), "[\tx]<\n>[    ]");
        assert_eq!(spelled(""), "");
    }
    use futures_util::StreamExt;
    use serde_json::{json, Value};
    use tokio::time::Instant;

    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn a_drag_goes_straight_to_its_end_and_slows_into_it() {
        for (from, to) in [
            ((100.5, 40.25), (450.5, 40.25)),
            ((450.6, 40.0), (100.0, 80.7)),
            ((10.0, 10.0), (10.0, 13.0)),
            ((10.0, 10.0), (10.4, 9.8)),
            ((10.0, 10.0), (10.0, 10.0)),
        ] {
            let path: Vec<_> = std::iter::once(from).chain(drag_path(from, to)).collect();
            assert_eq!(*path.last().unwrap(), to);
            let steps: Vec<_> = path
                .windows(2)
                .map(|pair| (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1))
                .collect();
            for &(x, y) in &steps {
                assert!(x * (to.0 - from.0) >= 0.0, "{path:?}");
                assert!(y * (to.1 - from.1) >= 0.0, "{path:?}");
            }
            // Leaflet and others read the speed of the last 50ms.
            let tail: f64 = steps[steps.len() - 3..].iter().map(|step| step.0).sum();
            assert!(tail.abs() <= 1.0 + (to.0 - from.0).abs() * 0.01, "{tail}");
        }
    }

    async fn input() -> (ActionInput, Peer) {
        let (transport, mut peer) = test_peer::connect(None, LONG, true).await;
        let connection = Connection::new(transport);
        let (session, ()) = tokio::join!(connection.attach_to_target("page"), async {
            let command = next_command(&mut peer).await;
            let result = json!({"sessionId":"session"});
            send_json(&mut peer, json!({"id":command["id"],"result":result})).await;
        });
        (ActionInput::acquire(&session.unwrap()).await.unwrap(), peer)
    }

    /// Record each command and when it came, and answer it. Leaves the
    /// `last`th without an answer and returns.
    async fn serve(peer: &mut Peer, seen: &mut Vec<(Value, Instant)>, last: usize) {
        while let Some(Ok(message)) = peer.next().await {
            let Ok(command) = serde_json::from_str::<Value>(message.to_text().unwrap()) else {
                continue;
            };
            let id = command["id"].clone();
            seen.push((command, Instant::now()));
            if seen.len() == last {
                return;
            }
            send_json(peer, json!({"id":id,"result":{}})).await;
        }
    }

    fn keys(seen: &[(Value, Instant)]) -> Vec<String> {
        seen.iter()
            .map(|(command, _)| {
                let event = &command["params"];
                format!(
                    "{} {} {} {}",
                    event["type"].as_str().unwrap(),
                    event["key"].as_str().unwrap(),
                    event["code"].as_str().unwrap(),
                    event["modifiers"]
                )
            })
            .collect()
    }

    /// Type `text` on a clock that stands still, or runs only as this test
    /// moves it.
    async fn typed(text: &str, mode: InputMode, clock_runs: bool) -> Vec<(Value, Instant)> {
        let (mut input, mut peer) = input().await;
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        tokio::time::pause();
        // Paused time does not jump ahead while a blocking task runs. This one
        // gives up after a while, so an unexpected wait fails and never hangs.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let hold = tokio::task::spawn_blocking(move || held.recv_timeout(Duration::from_secs(20)));
        let mut seen = Vec::new();
        let clock = async {
            loop {
                if !clock_runs {
                    std::future::pending::<()>().await;
                }
                tokio::time::advance(Duration::from_millis(1)).await;
                std::thread::sleep(Duration::from_micros(100));
            }
        };
        tokio::select! {
            result = input.text(&dispatch, text, mode, Tab::Key, || async { Ok(()) }) => result.unwrap(),
            () = serve(&mut peer, &mut seen, usize::MAX) => panic!("connection closed"),
            () = clock => {}
        }
        drop(release);
        let _ = hold.await;
        tokio::time::resume();
        assert!(!input.has_held_input());
        seen
    }

    /// Answer every command but the moves over x = 150 to 650, where an iframe
    /// hangs, and note the x of each move and press.
    async fn serve_around_an_iframe(peer: &mut Peer, seen: &mut Vec<(String, f64)>) {
        while let Some(Ok(message)) = peer.next().await {
            let Ok(command) = serde_json::from_str::<Value>(message.to_text().unwrap()) else {
                continue;
            };
            let event = &command["params"];
            if let Some((x, kind)) = event["x"].as_f64().zip(event["type"].as_str()) {
                seen.push((kind.to_owned(), x));
                if (150.0..650.0).contains(&x) {
                    continue;
                }
            }
            send_json(peer, json!({"id":command["id"],"result":{}})).await;
        }
    }

    #[tokio::test]
    async fn a_path_goes_on_past_moves_that_get_no_answer_but_not_past_its_end() {
        let (mut input, mut peer) = input().await;
        input.state.pointer = Some((80.0, 270.0));
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        let mut seen = Vec::new();
        tokio::select! {
            result = input.human_move(&dispatch, 750.0, 270.0, None, PathEnd::Press, None) => result.unwrap(),
            () = serve_around_an_iframe(&mut peer, &mut seen) => panic!("connection closed"),
        }
        assert_eq!(seen.last().unwrap().1, 750.0, "{seen:?}");
        assert_eq!(input.pointer(), Some((750.0, 270.0)));
        let silent = |seen: &[(String, f64)]| {
            let over = |x: &f64| (150.0..650.0).contains(x);
            seen.iter().filter(|(_, x)| over(x)).count()
        };
        assert!(silent(&seen) > 1, "{seen:?}");

        // A press waits for the pointer to arrive; a wheel turn need not.
        let mut seen = Vec::new();
        let limit = MOVE_PATIENCE + Duration::from_secs(1);
        tokio::select! {
            result = input.human_move(&dispatch, 400.0, 270.0, None, PathEnd::Press, None) => {
                panic!("arrived without an answer: {result:?}")
            }
            () = serve_around_an_iframe(&mut peer, &mut seen) => panic!("connection closed"),
            () = tokio::time::sleep(limit) => {}
        }
        tokio::select! {
            result = input.human_move(&dispatch, 410.0, 270.0, None, PathEnd::Wheel, None) => result.unwrap(),
            () = serve_around_an_iframe(&mut peer, &mut seen) => panic!("connection closed"),
        }
        assert_eq!(input.pointer(), Some((410.0, 270.0)));
    }

    #[tokio::test]
    async fn a_drag_goes_on_past_moves_that_get_no_answer() {
        let (mut input, mut peer) = input().await;
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        let mut seen = Vec::new();
        let named = || async { HeldMoves::Named };
        let drawn = || async { true };
        tokio::select! {
            result = input.drag(&dispatch, (80.0, 270.0), (670.0, 0.0), named, drawn) => {
                assert!(!result.unwrap());
            }
            () = serve_around_an_iframe(&mut peer, &mut seen) => panic!("connection closed"),
        }
        assert!(!input.has_held_input());
        // Every step went out once and in order, between the press and the
        // release, and only what got no answer is in doubt.
        let kinds: Vec<_> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(kinds[..2], ["mouseMoved", "mousePressed"]);
        assert_eq!(kinds[kinds.len() - 1], "mouseReleased");
        assert_eq!(kinds.len(), DRAG_STEPS as usize + 3);
        assert!(
            seen.windows(2).all(|pair| pair[0].1 <= pair[1].1),
            "{seen:?}"
        );
        assert_eq!(dispatch.state(), crate::DispatchState::MayHaveBeenSent);
    }

    // Regression: after 2s the other moves followed, and reached the page as one.
    #[tokio::test]
    async fn a_drag_waits_for_a_page_that_stands_still() {
        let (mut input, mut peer) = input().await;
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        let mut seen = Vec::new();
        let named = || async { HeldMoves::Named };
        let drawn = || std::future::pending::<bool>();
        let limit = MOVE_PATIENCE + Duration::from_secs(1);
        tokio::select! {
            result = input.drag(&dispatch, (80.0, 270.0), (670.0, 0.0), named, drawn) => {
                panic!("went on without an answer: {result:?}")
            }
            () = serve_around_an_iframe(&mut peer, &mut seen) => panic!("connection closed"),
            () = tokio::time::sleep(limit) => {}
        }
        let unanswered = seen.iter().filter(|(_, x)| *x >= 150.0).count();
        assert_eq!(unanswered, 1, "{seen:?}");
    }

    // Each capital or shifted symbol waited about 100ms around Shift in every
    // mode, so 300 of them ran out a plain fill's 30s.
    #[tokio::test]
    async fn machine_speed_typing_never_waits() {
        let seen = typed("Ab C!\nÉ", InputMode::Sequential, false).await;
        let (first, last) = (seen[0].1, seen[seen.len() - 1].1);
        assert_eq!(last - first, Duration::ZERO);
        assert_eq!(
            keys(&seen[..6]),
            [
                "keyDown Shift ShiftLeft 8",
                "keyDown A KeyA 8",
                "keyUp A KeyA 8",
                "keyUp Shift ShiftLeft null",
                "keyDown b KeyB 0",
                "keyUp b KeyB 0",
            ]
        );
    }

    // A page that draws all the time answers once a frame.
    #[tokio::test]
    async fn the_events_of_a_character_wait_for_no_answer() {
        let (mut input, mut peer) = input().await;
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        let sent = async {
            let mut sent = Vec::new();
            while sent.len() < 4 {
                sent.push((next_command(&mut peer).await, Instant::now()));
            }
            sent
        };
        let ready = || async { Ok(()) };
        let sent = tokio::select! {
            _ = input.text(&dispatch, "Ab", InputMode::Sequential, Tab::Key, ready) => {
                panic!("no event was answered")
            }
            sent = sent => sent,
        };
        assert_eq!(
            keys(&sent),
            [
                "keyDown Shift ShiftLeft 8",
                "keyDown A KeyA 8",
                "keyUp A KeyA 8",
                "keyUp Shift ShiftLeft null",
            ]
        );
        assert!(input.has_held_input());
    }

    #[tokio::test]
    async fn a_persons_pace_waits_around_shift_and_sends_the_same_events() {
        let human = typed("A!", InputMode::Human, true).await;
        let machine = typed("A!", InputMode::Sequential, false).await;
        let params = |seen: &[(Value, Instant)]| {
            seen.iter()
                .map(|(command, _)| command["params"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(params(&human), params(&machine));
        assert_eq!(human.len(), 8);
        for key in human.chunks(4) {
            let gap = |i: usize| (key[i + 1].1 - key[i].1).as_millis();
            // Shift's lead, the key's hold and Shift's trail, at their least.
            assert!(gap(0) >= 25, "{}", gap(0));
            assert!(gap(1) >= 25, "{}", gap(1));
            assert!(gap(2) >= 15, "{}", gap(2));
        }
    }

    // Regression: each answer cost a distant Chrome's round trip, and 100
    // characters ran out the deadline.
    #[tokio::test]
    async fn a_distant_page_gets_the_keys_of_a_character_unanswered() {
        for mode in [InputMode::Human, InputMode::Sequential] {
            let (mut input, mut peer) = input().await;
            let transport = input.session().transport();
            transport.set_distance(Duration::from_millis(150));
            let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
            let sent = async {
                let mut sent = Vec::new();
                while sent.len() < 4 {
                    sent.push((next_command(&mut peer).await, Instant::now()));
                }
                sent
            };
            let ready = || async { Ok(()) };
            let sent = tokio::select! {
                _ = input.text(&dispatch, "Ab", mode, Tab::Key, ready) => {
                    panic!("no event was answered")
                }
                sent = sent => sent,
            };
            assert_eq!(
                keys(&sent),
                [
                    "keyDown Shift ShiftLeft 8",
                    "keyDown A KeyA 8",
                    "keyUp A KeyA 8",
                    "keyUp Shift ShiftLeft null",
                ]
            );
            if mode == InputMode::Human {
                assert!(sent[2].1 - sent[1].1 >= Duration::from_millis(20));
            }
            // Nothing is known of them yet, and cleanup can release them.
            assert_eq!(dispatch.state(), crate::DispatchState::MayHaveBeenSent);
            assert!(input.has_held_input());
        }
    }

    #[tokio::test]
    async fn typing_cut_off_at_any_event_of_a_capital_releases_its_keys() {
        for last in 1..=4 {
            let (mut input, mut peer) = input().await;
            let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
            let mut seen = Vec::new();
            tokio::select! {
                _ = input.text(&dispatch, "A", InputMode::Sequential, Tab::Key, || async { Ok(()) }) => {
                    panic!("event {last} was not answered")
                }
                () = serve(&mut peer, &mut seen, last) => {}
            }
            assert!(input.has_held_input(), "event {last}");
            tokio::select! {
                result = input.cleanup() => result.unwrap(),
                () = serve(&mut peer, &mut seen, usize::MAX) => panic!("connection closed"),
            }
            assert!(!input.has_held_input(), "event {last}");
            for key in ["Shift", "A"] {
                let mut events = seen.iter().rev().map(|(command, _)| &command["params"]);
                let end = events.find(|event| event["key"] == key);
                assert!(
                    end.is_none_or(|event| event["type"] == "keyUp"),
                    "event {last}: {key} stayed down"
                );
            }
        }
    }

    /// Presses `combo` with the commands answered or not, and returns them.
    async fn pressed(combo: &str, answered: bool) -> (ActionInput, Vec<(Value, Instant)>) {
        let (mut input, mut peer) = input().await;
        let dispatch = Dispatch::new(None, std::time::Instant::now() + LONG);
        let mut seen = Vec::new();
        let served = async {
            if answered {
                return serve(&mut peer, &mut seen, usize::MAX).await;
            }
            while let Some(Ok(message)) = peer.next().await {
                let command = serde_json::from_str(message.to_text().unwrap()).unwrap();
                seen.push((command, Instant::now()));
                if seen.len() == 6 {
                    return;
                }
            }
        };
        tokio::select! {
            result = input.key(&dispatch, combo) => result.unwrap(),
            () = served => assert!(!answered, "connection closed"),
        }
        (input, seen)
    }

    #[tokio::test]
    async fn a_combination_presses_its_modifiers_first_and_waits_for_no_answer() {
        let expected = [
            "keyDown Control ControlLeft 2",
            "keyDown Shift ShiftLeft 10",
            "keyDown S KeyS 10",
            "keyUp S KeyS 10",
            "keyUp Shift ShiftLeft 2",
            "keyUp Control ControlLeft null",
        ];
        let (input, seen) = pressed("Ctrl+Shift+s", true).await;
        assert_eq!(keys(&seen), expected);
        assert!(seen.iter().all(|(event, _)| {
            let event = &event["params"];
            event["text"].is_null()
                && event["location"] == [Value::Null, json!(1)][usize::from(event["key"] != "S")]
        }));
        assert!(!input.has_held_input());

        // Without one answer, as behind a dialog, all of it is sent, and
        // cleanup still knows the keys, to release them after the dialog.
        let (input, seen) = pressed("Ctrl+Shift+s", false).await;
        assert_eq!(keys(&seen), expected);
        assert!(input.has_held_input());

        let first_of = async |combo| {
            let (input, seen) = pressed(combo, true).await;
            assert!(!input.has_held_input());
            (keys(&seen)[0].clone(), seen.len())
        };
        // A modifier alone is one key. The order is the caller's.
        assert_eq!(
            first_of("Ctrl").await,
            ("keyDown Control ControlLeft 2".into(), 2)
        );
        assert_eq!(
            first_of("Enter").await,
            ("keyDown Enter Enter null".into(), 2)
        );
        assert_eq!(
            first_of("Alt+Ctrl+a").await,
            ("keyDown Alt AltLeft 1".into(), 6)
        );
    }

    // A move without the button ends pointer capture; asking costs a round
    // trip, so a drag asks once and a click never does.
    #[tokio::test]
    async fn held_moves_name_their_button_and_a_click_asks_nothing() {
        use super::super::{coordinated_mouse_down, coordinated_mouse_move, coordinated_mouse_up};
        let (input, mut peer) = input().await;
        let session = input.session().clone();
        drop(input);
        let mut seen = Vec::new();
        let mouse = async {
            for button in [MouseButton::Left, MouseButton::Middle] {
                coordinated_mouse_move(&session, 1.0, 1.0).await.unwrap();
                for moves in [0, 3] {
                    coordinated_mouse_down(&session, 1.0, 1.0, button)
                        .await
                        .unwrap();
                    for x in 0..moves {
                        coordinated_mouse_move(&session, f64::from(x), 9.0)
                            .await
                            .unwrap();
                    }
                    coordinated_mouse_up(&session, 9.0, 9.0, button)
                        .await
                        .unwrap();
                }
            }
        };
        let answer = async {
            while let Some(Ok(message)) = peer.next().await {
                let command: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                let result = match command["method"].as_str().unwrap() {
                    "Page.createIsolatedWorld" => json!({"executionContextId":1}),
                    "Runtime.evaluate" => json!({"result":{"value":1}}),
                    "Runtime.callFunctionOn" => json!({"result":{"value":true}}),
                    _ => json!({}),
                };
                let id = command["id"].clone();
                if command["method"] == "Input.dispatchMouseEvent" {
                    let event = &command["params"];
                    let button = event["button"].as_str().unwrap_or("-");
                    seen.push(format!("{} {button}", event["type"].as_str().unwrap()));
                } else if command["method"] == "Runtime.callFunctionOn" {
                    seen.push("asked".into());
                }
                send_json(&mut peer, json!({"id":id,"result":result})).await;
            }
        };
        tokio::select! {
            () = mouse => {}
            () = answer => panic!("connection closed"),
        }
        let expected = |button: &str, asked: &[&str]| -> Vec<String> {
            let press = format!("mousePressed {button}");
            let release = format!("mouseReleased {button}");
            let moved = format!("mouseMoved {button}");
            let mut events = vec!["mouseMoved -", &press, &release, &press];
            events.extend(asked);
            events.extend([&*moved, &moved, &moved, &release]);
            events.into_iter().map(str::to_owned).collect()
        };
        assert_eq!(
            seen,
            [expected("left", &["asked"]), expected("middle", &[])].concat()
        );
    }

    #[tokio::test]
    async fn an_action_draws_the_page_anew_once_and_does_not_mind_a_refusal() {
        let place = json!({"pageX":0,"pageY":0,"x":0,"y":0,"width":0,"height":0});
        for refused in [true, false] {
            let (mut input, mut peer) = input().await;
            let mut captures = 0;
            let redraws = async {
                assert!(input.redraw_once(LONG).await);
                assert!(!input.redraw_once(LONG).await);
            };
            let answer = async {
                while let Some(Ok(message)) = peer.next().await {
                    let command: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                    let id = command["id"].clone();
                    let result = json!({"sessionId":"viewport","cssVisualViewport":place,"cssContentSize":place});
                    let mut reply = json!({"id":id,"result":result});
                    if command["method"] == "Page.captureScreenshot" {
                        // A part of the page would turn a recording black.
                        assert_eq!(command["params"]["clip"], Value::Null);
                        captures += 1;
                        if refused {
                            let error = json!({"code":-32000,"message":"Unable to capture"});
                            reply = json!({"id":id,"error":error});
                        }
                    }
                    send_json(&mut peer, reply).await;
                }
            };
            tokio::select! {
                () = redraws => {}
                () = answer => panic!("connection closed"),
            }
            assert_eq!(captures, 1);
        }
        // One that is never answered ends with its limit.
        let (mut input, _peer) = input().await;
        let redraw = input.redraw_once(Duration::from_millis(50));
        tokio::time::timeout(LONG, redraw).await.unwrap();
    }
}
