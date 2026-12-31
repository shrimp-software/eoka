//! CDP mouse and key dispatch through the held-input coordinator.

use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;

use futures_util::future::{select, BoxFuture, Either};
use futures_util::stream::{FuturesUnordered, StreamExt};

use super::held::{
    combo_modifier, held_key_from_combo, typed_key, HeldInputState, HeldKey, HeldKeyId,
};
use super::MouseButton;
use crate::cdp::{MouseEventType, Session};
use crate::error::Result;
use crate::keyboard::{key_for_modifiers, key_text};
use crate::stealth::human::profile;

/// Keeps the moves of the held left button mouse moves, see the script.
pub(crate) const MOUSE_DRAG: &str = include_str!("mouse_drag.js");
/// [`MOUSE_DRAG`] in the top document, from a point.
const MOUSE_DRAG_AT: &str = concat!("(x,y)=>(", include_str!("mouse_drag.js"), ")(document,x,y)");

/// The held button a move names, as a real mouse's does. A move without one
/// ends the page's pointer capture and neither slides a range input nor
/// selects text. Naming the left button also lets Chrome start drag and drop
/// on links, images and selections, which takes the mouse away from the page:
/// it is named only once [`MOUSE_DRAG`] prevents that. A press in a frame of
/// another site is out of its reach, and those moves go without.
async fn named_button(session: &Session, state: &mut HeldInputState) -> Option<MouseButton> {
    use std::pin::pin;
    use MouseButton::{Back, Forward, Left, Middle, Right};
    let Some(&(x, y)) = state.mouse_buttons.get(&Left) else {
        // The order in which Chrome names several held buttons.
        return [Middle, Right, Back, Forward]
            .into_iter()
            .find(|button| state.mouse_buttons.contains_key(button));
    };
    let named = if let Some(named) = state.left_named {
        named
    } else {
        let args = [x.round().into(), y.round().into()];
        let session_id = session.session_id().as_str();
        // A dialog blocks the page's scripts until it is answered.
        let dialog = pin!(session.transport().dialog_opened(session_id));
        let answer = pin!(crate::action::call_in_top_world(
            session,
            MOUSE_DRAG_AT,
            &args
        ));
        match select(dialog, answer).await {
            Either::Left(_) => false,
            Either::Right((answer, _)) => answer.is_ok_and(|named| named == true),
        }
    };
    state.left_named = Some(named);
    named.then_some(Left)
}

/// The tab's held input, without what a document it has left was holding.
async fn held_input(session: &Session) -> tokio::sync::MutexGuard<'_, HeldInputState> {
    let mut state = session.held_input().lock().await;
    leave_documents(session, &mut state);
    state
}

pub(super) fn leave_documents(session: &Session, state: &mut HeldInputState) {
    state.leave_documents(|id| session.transport().document_epoch(id));
}

/// The document `session` shows now.
fn document(session: &Session) -> super::held::Document {
    let id = session.session_id().as_str();
    (id.to_owned(), session.transport().document_epoch(id))
}

pub(crate) async fn held_mouse_move(
    session: &Session,
    state: &mut HeldInputState,
    x: f64,
    y: f64,
) -> Result<()> {
    let button = named_button(session, state).await;
    let buttons = state.mouse_button_mask();
    let event = mouse_event(MouseEventType::MouseMoved, x, y, button, None, buttons);
    dispatch_held_mouse_event(session, state, event).await?;
    pointer_at(state, (x, y));
    Ok(())
}

/// Moves a path may have on the wire at once.
const MOVES_IN_FLIGHT: usize = 8;
/// How long a path waits for room among them: more than a frame. Then it goes
/// on at that pace, as the page may be busy or its iframe may hang.
const ROOM_WAIT: Duration = Duration::from_millis(25);
/// How long a move that another event follows is waited for.
pub(super) const MOVE_PATIENCE: Duration = Duration::from_secs(2);
/// A move of a drag that takes longer has its page asked whether it draws.
const ARRIVES_SOON: Duration = Duration::from_millis(500);
/// How long the move is waited for once the page has drawn.
const DRAWN_PATIENCE: Duration = Duration::from_millis(1500);

/// Pointer moves on their way. They go out in order on the one CDP socket, and
/// Chrome takes them in order.
///
/// Chrome answers a move when the process of the frame under it has, so one
/// over a cross-site iframe that hangs gets no answer, while later moves over
/// the page around it do. Once a move is answered, nobody waits for the ones
/// before it: the pointer has left whatever still holds them.
pub(super) struct Moves<'a> {
    session: &'a Session,
    sink: Sink<'a>,
    replies: FuturesUnordered<BoxFuture<'a, (usize, Result<()>)>>,
    /// The points of the moves nobody has passed yet, oldest first.
    waiting: VecDeque<(f64, f64)>,
    /// How many moves came before those.
    passed: usize,
}

impl<'a> Moves<'a> {
    pub(super) fn new(session: &'a Session, sink: Sink<'a>) -> Self {
        Self {
            session,
            sink,
            replies: FuturesUnordered::new(),
            waiting: VecDeque::new(),
            passed: 0,
        }
    }

    /// Queue the move to `point` that `event` makes; the next wait for an answer
    /// writes it. `preparation` is [`Sink::send`]'s. An observer is asked now:
    /// it may take its time, and no later move may pass this one.
    pub(super) async fn send(
        &mut self,
        point: (f64, f64),
        event: crate::cdp::InputDispatchMouseEvent,
        preparation: bool,
    ) -> Result<()> {
        let (session, sink) = (self.session, self.sink);
        if let Sink::Tracked(dispatch) = sink {
            dispatch.announce(preparation).await?;
        }
        let index = self.passed + self.waiting.len();
        self.waiting.push_back(point);
        self.replies.push(Box::pin(async move {
            let sent = sink.send_announced(session, "Input.dispatchMouseEvent", event, preparation);
            (index, sent.await)
        }));
        Ok(())
    }

    /// Whether a move is on its way that no later one has passed.
    pub(super) fn is_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The next answer, which `state` then follows. Never resolves without a
    /// move to wait for.
    pub(super) async fn answer(&mut self, state: &mut HeldInputState) -> Result<()> {
        while self.is_waiting() {
            let Some((index, reply)) = self.replies.next().await else {
                break;
            };
            if index < self.passed {
                continue;
            }
            reply?;
            let answered = self.waiting.drain(..=index - self.passed).next_back();
            self.passed = index + 1;
            if let Some(point) = answered {
                pointer_at(state, point);
            }
            return Ok(());
        }
        std::future::pending().await
    }

    /// Wait up to `limit` until at most `most` moves are waiting.
    async fn at_most(
        &mut self,
        state: &mut HeldInputState,
        most: usize,
        limit: Duration,
    ) -> Result<()> {
        let until = tokio::time::Instant::now() + limit;
        while self.waiting.len() > most {
            match tokio::time::timeout_at(until, self.answer(state)).await {
                Ok(answer) => answer?,
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// Wait for the answer to the last move, unless it is over an iframe that
    /// hangs. `drawn` resolves to whether the page that gets the events has
    /// drawn a frame since it was asked. One that is slow, stands still or shows
    /// a dialog has not, and its move is waited for: moves sent meanwhile would
    /// reach it as one.
    pub(super) async fn arrive<F: Future<Output = bool>>(
        &mut self,
        state: &mut HeldInputState,
        drawn: impl FnOnce() -> F,
    ) -> Result<()> {
        self.at_most(state, 0, ARRIVES_SOON).await?;
        if !self.is_waiting() {
            return Ok(());
        }
        let elsewhere = std::pin::pin!(async {
            if !drawn().await {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(DRAWN_PATIENCE).await;
        });
        let arrived = std::pin::pin!(self.arrived(state));
        match select(arrived, elsewhere).await {
            Either::Left((arrived, _)) => arrived,
            Either::Right(_) => Ok(()),
        }
    }

    /// Wait until the last move is answered.
    pub(super) async fn arrived(&mut self, state: &mut HeldInputState) -> Result<()> {
        while self.is_waiting() {
            self.answer(state).await?;
        }
        Ok(())
    }

    /// Wait up to [`MOVE_PATIENCE`] for the answer to the last move. Without it
    /// the pointer is there all the same.
    pub(super) async fn settle(&mut self, state: &mut HeldInputState) -> Result<()> {
        self.at_most(state, 0, MOVE_PATIENCE).await?;
        if let Some(&last) = self.waiting.back() {
            pointer_at(state, last);
        }
        Ok(())
    }
}

fn pointer_at(state: &mut HeldInputState, point: (f64, f64)) {
    state.pointer = Some(point);
    for position in state.mouse_buttons.values_mut() {
        *position = point;
    }
}

/// Send a paced pointer path without waiting for each move's reply. Chrome
/// answers a move only once it has drawn a frame, so a move sent after the
/// last one's reply goes out at 60 Hz and every `pointermove` carries one
/// coalesced event; a real mouse reports about every 8ms, faster than frames.
/// `state` follows each answered move, so a failure leaves the pointer where
/// Chrome last put it. The last move has to be answered, unless `goes_on`: the
/// caller then sends another event, whose answer counts.
pub(crate) async fn paced_moves(
    session: &Session,
    state: &mut HeldInputState,
    sink: Sink<'_>,
    mut pacer: crate::stealth::human::profile::Pacer,
    goes_on: bool,
) -> Result<()> {
    let button = named_button(session, state).await;
    let buttons = state.mouse_button_mask();
    let modifiers = state.active_key_modifiers();
    let mut moves = Moves::new(session, sink);
    // Moves are sent in whole pixels, so two path points can land on the
    // same pixel; a real mouse never reports a move without movement.
    let mut last_pixel = state.pointer.map(|(x, y)| (x.round(), y.round()));
    loop {
        let next = {
            let mut pace = std::pin::pin!(pacer.next());
            loop {
                let answer = std::pin::pin!(moves.answer(state));
                match select(pace.as_mut(), answer).await {
                    Either::Left((point, _)) => break point,
                    Either::Right((answer, _)) => answer?,
                }
            }
        };
        let Some(point) = next else { break };
        let pixel = (point.0.round(), point.1.round());
        if last_pixel == Some(pixel) {
            continue;
        }
        last_pixel = Some(pixel);
        moves.at_most(state, MOVES_IN_FLIGHT - 1, ROOM_WAIT).await?;
        // The next pace polls it at once, so it is written at its due time.
        let (x, y) = point;
        let event = mouse_event(MouseEventType::MouseMoved, x, y, button, None, buttons);
        moves.send(point, event.holding(modifiers), true).await?;
    }
    if goes_on {
        moves.settle(state).await?;
    }
    while moves.is_waiting() && !goes_on {
        moves.answer(state).await?;
    }
    Ok(())
}

pub(crate) async fn held_mouse_down(
    session: &Session,
    state: &mut HeldInputState,
    x: f64,
    y: f64,
    button: MouseButton,
) -> Result<()> {
    let buttons = state
        .reserve_mouse_down(button, (x, y))
        .map_err(crate::Error::input_state)?;
    let now = std::time::Instant::now();
    let count = state.count_press(button, (x, y), document(session), now);
    let pressed = MouseEventType::MousePressed;
    let event = mouse_event(pressed, x, y, Some(button), Some(count), buttons);
    let result = dispatch_held_mouse_event(session, state, event).await;
    if result.is_ok() {
        state.pointer = Some((x, y));
    } else {
        state.forget_mouse_button(button);
        state.end_click_row();
    }
    result
}

pub(crate) async fn held_mouse_up(
    session: &Session,
    state: &mut HeldInputState,
    x: f64,
    y: f64,
    button: MouseButton,
) -> Result<()> {
    let buttons = state
        .mouse_up_mask(button)
        .map_err(crate::Error::input_state)?;
    let released = MouseEventType::MouseReleased;
    let count = Some(state.release_count(button));
    let event = mouse_event(released, x, y, Some(button), count, buttons);
    let result = dispatch_held_mouse_event(session, state, event).await;
    state.forget_mouse_button(button);
    if result.is_ok() {
        state.pointer = Some((x, y));
    }
    result
}

pub(crate) async fn coordinated_mouse_move(session: &Session, x: f64, y: f64) -> Result<()> {
    held_mouse_move(session, &mut *held_input(session).await, x, y).await
}

pub(crate) async fn coordinated_mouse_down(
    session: &Session,
    x: f64,
    y: f64,
    button: MouseButton,
) -> Result<()> {
    held_mouse_down(session, &mut *held_input(session).await, x, y, button).await
}

pub(crate) async fn coordinated_mouse_up(
    session: &Session,
    x: f64,
    y: f64,
    button: MouseButton,
) -> Result<()> {
    held_mouse_up(session, &mut *held_input(session).await, x, y, button).await
}

pub(crate) async fn coordinated_mouse_wheel(
    session: &Session,
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
) -> Result<()> {
    let mut state = held_input(session).await;
    let buttons = state.mouse_button_mask();
    let mut event = mouse_event(MouseEventType::MouseWheel, x, y, None, None, buttons);
    event.delta_x = Some(delta_x);
    event.delta_y = Some(delta_y);
    dispatch_held_mouse_event(session, &state, event).await?;
    state.pointer = Some((x, y));
    Ok(())
}

pub(crate) async fn coordinated_key_down(session: &Session, key: &str) -> Result<()> {
    let (id, mut held_key) = held_key_from_combo(key);
    held_key.document = Some(document(session));
    let mut state = held_input(session).await;
    let modifiers = state
        .reserve_key_down(id.clone(), held_key.clone())
        .map_err(crate::Error::input_state)?
        | held_key.combo_modifiers;
    let result = dispatch_coordinated_key_event(
        session,
        &held_key,
        crate::cdp::KeyEventType::KeyDown,
        modifiers,
    )
    .await;
    if result.is_err() {
        state.forget_key(&id);
    }
    result
}

pub(crate) async fn coordinated_key_up(session: &Session, key: &str) -> Result<()> {
    let (id, _) = held_key_from_combo(key);
    let mut state = held_input(session).await;
    let (held_key, modifiers) = state.key_up_event(&id).map_err(crate::Error::input_state)?;
    let result = dispatch_coordinated_key_event(
        session,
        &held_key,
        crate::cdp::KeyEventType::KeyUp,
        modifiers,
    )
    .await;
    state.forget_key(&id);
    result
}

/// The answer to input that followed a press which landed. If the page's session
/// ended before Chrome answered, the press closed its own window (a
/// `window.close()` handler), which is no failure. Verification decides what it
/// did.
pub(super) fn after_press(answer: Result<()>) -> Result<()> {
    use crate::error::classify::{cdp_failure, CdpFailure};
    match answer {
        Err(error) if cdp_failure(&error) == Some(CdpFailure::SessionGone) => {
            tracing::debug!("input raced its window closing: {error}");
            Ok(())
        }
        answer => answer,
    }
}

/// Press and release a key or combination while other input may be held,
/// at a person's pace with `hold`; see [`press_combo`].
pub(crate) async fn coordinated_key_press(
    session: &Session,
    combo: &str,
    hold: Option<std::time::Duration>,
) -> Result<()> {
    let mut state = held_input(session).await;
    press_combo(session, &mut state, Sink::Direct, combo, hold).await
}

/// Press and release `combo` as a keyboard does. Its modifiers go down first,
/// in the order `combo` names them, and come up last: many shortcut handlers
/// follow the keys that are down and ignore `ctrlKey`. One the caller holds
/// already is neither pressed nor released.
///
/// `hold` is how long the key stays down at a person's pace, which also waits
/// around the modifiers. With `None`, a combination goes out at once: it costs
/// no round trip more than a key alone, and its releases reach Chrome even if
/// the key opens a dialog, leaves the page or is the last thing this process
/// does. All keys stay reserved in `state` until every answer is in, so after a
/// cancelled press cleanup releases them, some for a second time: Chrome drops
/// keys that arrive while a dialog is open.
pub(super) async fn press_combo(
    session: &Session,
    state: &mut HeldInputState,
    sink: Sink<'_>,
    combo: &str,
    hold: Option<std::time::Duration>,
) -> Result<()> {
    use crate::cdp::KeyEventType::{KeyDown, KeyUp};
    let mut down = state.active_key_modifiers();
    let (id, key) = held_key_from_combo(combo);
    state
        .reserve_key_down(id.clone(), key.clone())
        .map_err(crate::Error::input_state)?;
    let mut ids = vec![id];
    let (mut events, mut releases) = (Vec::new(), Vec::new());
    for name in combo.split('+') {
        let (id, modifier) = combo_modifier(name);
        let bit = modifier.modifier_bit & !key.modifier_bit;
        if bit & !down == 0 {
            continue;
        }
        state
            .reserve_key_down(id.clone(), modifier.clone())
            .map_err(crate::Error::input_state)?;
        ids.push(id);
        down |= bit;
        events.push(key_event(&modifier, KeyDown, down));
        releases.push(key_event(&modifier, KeyUp, down));
    }
    let modifiers = events.len();
    down |= key.combo_modifiers | key.modifier_bit;
    events.push(key_event(&key, KeyDown, down));
    events.push(key_event(&key, KeyUp, down));
    events.extend(releases.into_iter().rev());

    // eoka forgets the documents of a session that ended. One that ends only now
    // was closed while the keys were on their way.
    let open = document(session).1 > 0;
    let result = if modifiers > 0 && hold.is_none() {
        sink.send_keys(session, events, open).await
    } else {
        let last = events.len() - 1;
        async {
            for (sent, event) in events.into_iter().enumerate() {
                let answer = sink
                    .send(session, "Input.dispatchKeyEvent", event, false)
                    .await;
                if sent > 0 || open {
                    after_press(answer)?;
                } else {
                    answer?;
                }
                match hold {
                    Some(_) if sent < modifiers => profile::shift_lead().await,
                    Some(hold) if sent == modifiers => tokio::time::sleep(hold).await,
                    Some(_) if sent < last => profile::shift_trail().await,
                    _ => {}
                }
            }
            Ok(())
        }
        .await
    };
    // An action releases on its own what a failed press may have left down.
    if result.is_ok() || matches!(sink, Sink::Direct) {
        for id in &ids {
            state.forget_key(id);
        }
    }
    result
}

/// Type one character as a trusted keydown/keyup pair with the held
/// modifiers, holding the input lock so other input cannot interleave.
/// The key stays down for `hold`.
pub(crate) async fn coordinated_type_char(
    session: &Session,
    ch: char,
    hold: std::time::Duration,
) -> Result<()> {
    let mut state = held_input(session).await;
    type_char(session, &mut state, Sink::Direct, ch, Some(hold)).await
}

/// Type `ch` as a keyboard does: a capital or shifted symbol presses Shift
/// first and releases it after, unless the caller already holds Shift. `hold`
/// is how long the key stays down at a person's pace, which also waits around
/// Shift; `None` sends the same events at once: see [`type_char_at_once`]. Each
/// key is reserved in `state` before its keydown, so a future cancelled
/// between down and up leaves the release to cleanup.
pub(super) async fn type_char(
    session: &Session,
    state: &mut HeldInputState,
    sink: Sink<'_>,
    ch: char,
    hold: Option<std::time::Duration>,
) -> Result<()> {
    use crate::cdp::{modifiers::SHIFT, KeyEventType};
    let Some(hold) = hold else {
        return type_char_at_once(session, state, sink, ch).await;
    };
    let shift = crate::keyboard::char_key(ch).2 && state.active_key_modifiers() & SHIFT == 0;
    let shift_key = if shift {
        let (id, held) = held_key_from_combo("Shift");
        let modifiers = state
            .reserve_key_down(id.clone(), held.clone())
            .map_err(crate::Error::input_state)?;
        let down = key_event(&held, KeyEventType::KeyDown, modifiers);
        if let Err(error) = sink
            .send(session, "Input.dispatchKeyEvent", down, false)
            .await
        {
            state.forget_key(&id);
            return Err(error);
        }
        profile::shift_lead().await;
        Some(id)
    } else {
        None
    };
    let (down, up) = char_key_events(ch, state.active_key_modifiers());
    let (id, held) = typed_key(&down);
    state
        .reserve_key_down(id.clone(), held)
        .map_err(crate::Error::input_state)?;
    if let Err(error) = sink
        .send(session, "Input.dispatchKeyEvent", down, false)
        .await
    {
        state.forget_key(&id);
        return Err(error);
    }
    tokio::time::sleep(hold).await;
    let result = sink
        .send(session, "Input.dispatchKeyEvent", up, false)
        .await;
    state.forget_key(&id);
    result?;
    if let Some(id) = shift_key {
        profile::shift_trail().await;
        let (held, modifiers) = state.key_up_event(&id).map_err(crate::Error::input_state)?;
        let up = key_event(&held, KeyEventType::KeyUp, modifiers);
        let result = sink
            .send(session, "Input.dispatchKeyEvent", up, false)
            .await;
        state.forget_key(&id);
        result?;
    }
    Ok(())
}

/// The events that type a character, each with the pause after it.
type Strokes = Vec<(crate::cdp::InputDispatchKeyEventFull, Duration)>;

/// How many of the events that type `ch` are releases.
pub(super) fn keyups(ch: char) -> u32 {
    1 + u32::from(crate::keyboard::char_key(ch).2)
}

/// Reserves the keys that type `ch` in `state` and returns them with their
/// events in order: Shift first and last if `ch` needs it. `hold` is
/// [`type_char`]'s.
fn char_strokes(
    state: &mut HeldInputState,
    ch: char,
    hold: Option<Duration>,
) -> Result<(Vec<HeldKeyId>, Strokes)> {
    use crate::cdp::{modifiers::SHIFT, KeyEventType};
    let mut ids = Vec::new();
    let (mut strokes, mut release) = (Vec::new(), None);
    let lead = || hold.map_or(Duration::ZERO, |_| profile::shift_lead_time());
    let trail = || hold.map_or(Duration::ZERO, |_| profile::shift_trail_time());
    if crate::keyboard::char_key(ch).2 && state.active_key_modifiers() & SHIFT == 0 {
        let (id, held) = held_key_from_combo("Shift");
        let modifiers = state
            .reserve_key_down(id.clone(), held.clone())
            .map_err(crate::Error::input_state)?;
        let down = key_event(&held, KeyEventType::KeyDown, modifiers);
        strokes.push((down, lead()));
        release = Some(key_event(&held, KeyEventType::KeyUp, modifiers));
        ids.push(id);
    }
    let (down, up) = char_key_events(ch, state.active_key_modifiers());
    let (id, held) = typed_key(&down);
    state
        .reserve_key_down(id.clone(), held)
        .map_err(crate::Error::input_state)?;
    ids.push(id);
    strokes.push((down, hold.unwrap_or_default()));
    if let Some(release) = release {
        strokes.extend([(up, trail()), (release, Duration::ZERO)]);
    } else {
        strokes.push((up, Duration::ZERO));
    }
    Ok((ids, strokes))
}

/// [`type_char`] at machine speed: all events of the key go out together, as
/// those of a combination do in [`press_combo`]. A page that draws all the time
/// answers once a frame, so waiting for each answer would cost a frame.
async fn type_char_at_once(
    session: &Session,
    state: &mut HeldInputState,
    sink: Sink<'_>,
    ch: char,
) -> Result<()> {
    let (ids, strokes) = char_strokes(state, ch, None)?;
    let events = strokes.into_iter().map(|(event, _)| event).collect();
    let result = sink.send_keys(session, events, false).await;
    // An action releases on its own what a failed press may have left down.
    if result.is_ok() || matches!(sink, Sink::Direct) {
        for id in &ids {
            state.forget_key(id);
        }
    }
    result
}

/// [`type_char`] for a distant Chrome: every event goes out when it is due,
/// answered or not. Once the last one is out `then` runs, while the answers
/// come in; a failed event ends both. The keys stay reserved in `state` until
/// every answer is in, so that cleanup can release them.
pub(super) async fn type_char_then<T: Send>(
    session: &Session,
    state: &mut HeldInputState,
    dispatch: &crate::action::dispatch::Dispatch,
    ch: char,
    hold: Option<Duration>,
    then: impl Future<Output = T> + Send,
) -> Result<()> {
    let sink = Sink::Tracked(dispatch);
    let (ids, strokes) = char_strokes(state, ch, hold)?;
    let mut answers = FuturesUnordered::<BoxFuture<'_, Result<()>>>::new();
    for (sent, (event, pause)) in strokes.into_iter().enumerate() {
        dispatch.announce(false).await?;
        answers.push(Box::pin(async move {
            let send = sink.send_announced(session, "Input.dispatchKeyEvent", event, false);
            let answer = send.await;
            // The key before it may have closed the window.
            if sent > 0 {
                after_press(answer)
            } else {
                answer
            }
        }));
        // The first wait for an answer writes the event.
        let due = tokio::time::Instant::now() + pause;
        while let Ok(Some(answer)) = tokio::time::timeout_at(due, answers.next()).await {
            answer?;
        }
        tokio::time::sleep_until(due).await;
    }
    let answered = async {
        while let Some(answer) = answers.next().await {
            answer?;
        }
        Ok(())
    };
    let then = async { Ok::<_, crate::Error>(then.await) };
    futures_util::future::try_join(answered, then).await?;
    for id in &ids {
        state.forget_key(id);
    }
    Ok(())
}

/// `nativeVirtualKeyCode` for a Windows virtual-key code. Chrome reads it as
/// the platform's own key code: on macOS that is a different numbering, and a
/// modifier-only keydown carrying any native code matched a menu item with no
/// key equivalent (a held Shift opened `chrome://settings/help`). macOS gets
/// none; pages read `keyCode` from `windowsVirtualKeyCode` either way.
fn native_key_code(virtual_key: Option<i32>) -> Option<i32> {
    if cfg!(target_os = "macos") {
        None
    } else {
        virtual_key
    }
}

/// `KeyboardEvent.location` a keyboard reports for the key with `code`:
/// `ShiftLeft` is location 1 and `ShiftRight` 2 on real hardware, so a
/// dispatched Shift at location 0 is a combination no keyboard produces.
fn key_location(code: &str) -> Option<i32> {
    if code.starts_with("Numpad") {
        Some(3)
    } else if code.ends_with("Left") && !code.starts_with("Arrow") {
        Some(1)
    } else if code.ends_with("Right") && !code.starts_with("Arrow") {
        Some(2)
    } else {
        None
    }
}

/// The editing command macOS runs for a shortcut. Chrome interprets
/// shortcuts such as Cmd+A only for native keyboard input, so on macOS a
/// dispatched key carries the command itself, as Cocoa's key bindings would
/// produce it. Other platforms resolve shortcuts from the key event alone.
fn editing_commands(code: &str, modifiers: i32) -> Vec<&'static str> {
    use crate::cdp::modifiers::{ALT, CTRL, META, SHIFT};
    if !cfg!(target_os = "macos") || modifiers & CTRL != 0 {
        return Vec::new();
    }
    let shift = modifiers & SHIFT != 0;
    let command = match (modifiers & (META | ALT), code) {
        (META, "KeyA") if !shift => "selectAll",
        (META, "KeyC") if !shift => "copy",
        (META, "KeyX") if !shift => "cut",
        (META, "KeyV") if !shift => "paste",
        (META, "KeyZ") if shift => "redo",
        (META, "KeyZ") => "undo",
        (META, "ArrowLeft") if shift => "moveToLeftEndOfLineAndModifySelection",
        (META, "ArrowLeft") => "moveToLeftEndOfLine",
        (META, "ArrowRight") if shift => "moveToRightEndOfLineAndModifySelection",
        (META, "ArrowRight") => "moveToRightEndOfLine",
        (META, "ArrowUp") if shift => "moveToBeginningOfDocumentAndModifySelection",
        (META, "ArrowUp") => "moveToBeginningOfDocument",
        (META, "ArrowDown") if shift => "moveToEndOfDocumentAndModifySelection",
        (META, "ArrowDown") => "moveToEndOfDocument",
        (META, "Backspace") => "deleteToBeginningOfLine",
        (ALT, "ArrowLeft") if shift => "moveWordLeftAndModifySelection",
        (ALT, "ArrowLeft") => "moveWordLeft",
        (ALT, "ArrowRight") if shift => "moveWordRightAndModifySelection",
        (ALT, "ArrowRight") => "moveWordRight",
        (ALT, "Backspace") => "deleteWordBackward",
        (ALT, "Delete") => "deleteWordForward",
        _ => return Vec::new(),
    };
    vec![command]
}

/// The keydown/keyup pair a keyboard sends for `ch`. A newline is Enter
/// (Chrome inserts it only as `"\r"`); uppercase and shifted symbols carry
/// Shift. Control, Alt and Meta suppress the inserted text.
pub(super) fn char_key_events(
    ch: char,
    held_modifiers: i32,
) -> (
    crate::cdp::InputDispatchKeyEventFull,
    crate::cdp::InputDispatchKeyEventFull,
) {
    use crate::cdp::{
        modifiers::{ALT, CTRL, META, SHIFT},
        KeyEventType,
    };
    let (key, typed) = if ch == '\n' {
        ("Enter".to_string(), "\r".to_string())
    } else {
        (ch.to_string(), ch.to_string())
    };
    let (code, virtual_key, shift) = crate::keyboard::char_key(ch);
    let modifiers = held_modifiers | if shift { SHIFT } else { 0 };
    let text = (modifiers & (ALT | CTRL | META) == 0).then_some(typed);
    let commands = editing_commands(&code, modifiers);
    let location = key_location(&code);
    let down = crate::cdp::InputDispatchKeyEventFull {
        r#type: KeyEventType::KeyDown,
        modifiers: Some(modifiers),
        unmodified_text: text.clone(),
        text,
        key: Some(key),
        code: Some(code),
        windows_virtual_key_code: Some(virtual_key),
        native_virtual_key_code: native_key_code(Some(virtual_key)),
        location,
        commands,
    };
    let up = crate::cdp::InputDispatchKeyEventFull {
        r#type: KeyEventType::KeyUp,
        text: None,
        unmodified_text: None,
        commands: Vec::new(),
        ..down.clone()
    };
    (down, up)
}

/// Where input events go: straight to the session, or through an action's
/// tracked dispatch (which records whether a primary command may have run).
#[derive(Clone, Copy)]
pub(crate) enum Sink<'a> {
    Direct,
    Tracked(&'a crate::action::dispatch::Dispatch),
}

impl Sink<'_> {
    /// Send one input event. `preparation` marks a tracked command that
    /// cannot change page state (pointer moves before the real input).
    pub(super) async fn send(
        self,
        session: &Session,
        method: &str,
        event: impl serde::Serialize,
        preparation: bool,
    ) -> Result<()> {
        if let Sink::Tracked(dispatch) = self {
            dispatch.announce(preparation).await?;
        }
        self.send_announced(session, method, event, preparation)
            .await
    }

    /// [`Self::send`] for an event its observer has been asked about.
    pub(super) async fn send_announced(
        self,
        session: &Session,
        method: &str,
        event: impl serde::Serialize,
        preparation: bool,
    ) -> Result<()> {
        match self {
            Sink::Direct => session
                .send::<_, serde_json::Value>(method, &event)
                .await
                .map(drop)
                .map_err(crate::Error::input_may_have_landed),
            Sink::Tracked(dispatch) => dispatch
                .send_announced(session, method, serde_json::to_value(event)?, preparation)
                .await
                .map(drop),
        }
    }
}

impl Sink<'_> {
    /// Send the key events of one press in one go, in order, without waiting for
    /// each answer. If the page is `open` as they go out, any of them may close
    /// it, and then even the first may get no answer.
    async fn send_keys(
        self,
        session: &Session,
        events: Vec<crate::cdp::InputDispatchKeyEventFull>,
        open: bool,
    ) -> Result<()> {
        const METHOD: &str = "Input.dispatchKeyEvent";
        // Each send queues its command the first time it is polled, and
        // `join_all` polls them in order.
        let answers = match self {
            Sink::Direct => {
                let sends = events
                    .into_iter()
                    .map(|event| self.send(session, METHOD, event, false));
                futures_util::future::join_all(sends).await
            }
            Sink::Tracked(dispatch) => {
                // An observer may take its time over one of them, or refuse it.
                for _ in &events {
                    dispatch.announce(false).await?;
                }
                let events = events
                    .into_iter()
                    .map(serde_json::to_value)
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let sends = events.into_iter().map(|event| async {
                    let answer = dispatch.send_announced(session, METHOD, event, false);
                    answer.await.map(drop)
                });
                futures_util::future::join_all(sends).await
            }
        };
        let mut answers = answers.into_iter();
        if !open {
            answers.next().unwrap_or(Ok(()))?;
        }
        answers.try_for_each(after_press)
    }
}

/// Release every held key, modifiers last, end an HTML drag, then release every held button.
/// With `keep_going`, a failed release is kept for a later retry and the rest
/// still go out; the first error is returned at the end. Without it the first
/// error stops.
pub(super) async fn release_held(
    session: &Session,
    state: &mut HeldInputState,
    sink: Sink<'_>,
    keep_going: bool,
) -> Result<()> {
    let mut first_error = None;
    let mut keys = state
        .keys
        .iter()
        .map(|(id, key)| (key.modifier_bit, id.clone()))
        .collect::<Vec<_>>();
    keys.sort_by_key(|(modifier, _)| *modifier);
    for (_, id) in keys {
        let Ok((key, modifiers)) = state.key_up_event(&id) else {
            continue;
        };
        let event = key_event(&key, crate::cdp::KeyEventType::KeyUp, modifiers);
        match sink
            .send(session, "Input.dispatchKeyEvent", event, false)
            .await
        {
            Ok(()) => state.forget_key(&id),
            Err(error) if keep_going => {
                first_error.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    // Cancel an HTML drag before the button goes up, which would drop it where
    // it happens to be. It also frees the source of a finished drop in another
    // process (a cross-site frame), which Chrome reports only to the page
    // dropped on, and does nothing to one whose drag has ended.
    if let Some((x, y)) = state.html_drag {
        let cancel = serde_json::json!({
            "type": "dragCancel", "x": x, "y": y,
            "data": {"items": [], "dragOperationsMask": 1},
        });
        // An error means the source is gone.
        let _ = sink
            .send(session, "Input.dispatchDragEvent", cancel, false)
            .await;
        state.html_drag = None;
    }
    let held = state
        .mouse_buttons
        .iter()
        .map(|(button, position)| (*button, *position))
        .collect::<Vec<_>>();
    for (button, (x, y)) in held {
        let Ok(buttons) = state.mouse_up_mask(button) else {
            continue;
        };
        let event = mouse_event(
            MouseEventType::MouseReleased,
            x,
            y,
            Some(button),
            Some(1),
            buttons,
        );
        match sink
            .send(session, "Input.dispatchMouseEvent", event, false)
            .await
        {
            Ok(()) => {
                state.forget_mouse_button(button);
                state.pointer = Some((x, y));
            }
            Err(error) if keep_going => {
                first_error.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// A pointer event as every input path sends it: `buttons` is the mask
/// after the event, and pressure is 0.5 while any button is held. The point
/// is rounded to whole CSS pixels: a mouse reports device pixels, so a
/// fractional coordinate at a device pixel ratio of 1 is a synthetic tell.
pub(super) fn mouse_event(
    event_type: MouseEventType,
    x: f64,
    y: f64,
    button: Option<MouseButton>,
    click_count: Option<i32>,
    buttons: i32,
) -> crate::cdp::InputDispatchMouseEvent {
    crate::cdp::InputDispatchMouseEvent {
        r#type: event_type,
        x: x.round(),
        y: y.round(),
        button: button.map(MouseButton::cdp),
        click_count,
        buttons: Some(buttons),
        force: Some(if buttons == 0 { 0.0 } else { 0.5 }),
        modifiers: None,
        delta_x: None,
        delta_y: None,
    }
}

impl crate::cdp::InputDispatchMouseEvent {
    /// The event as it is while the keys of `modifiers` are held. Only raw
    /// input can meet one: an action does not start while a key is held.
    fn holding(mut self, modifiers: i32) -> Self {
        self.modifiers = (modifiers != 0).then_some(modifiers);
        self
    }
}

async fn dispatch_held_mouse_event(
    session: &Session,
    state: &HeldInputState,
    event: crate::cdp::InputDispatchMouseEvent,
) -> Result<()> {
    let event = event.holding(state.active_key_modifiers());
    Sink::Direct
        .send(session, "Input.dispatchMouseEvent", event, false)
        .await
}

/// The event `held_key` sends under `modifiers`, its own included. As from a
/// real keyboard, a modifier's keyup no longer reports that modifier, except
/// Meta on Linux, where Chrome still does.
pub(super) fn key_event(
    held_key: &HeldKey,
    event_type: crate::cdp::KeyEventType,
    modifiers: i32,
) -> crate::cdp::InputDispatchKeyEventFull {
    use crate::cdp::{
        modifiers::{ALT, CTRL, META},
        KeyEventType,
    };

    let released = match (event_type, held_key.modifier_bit) {
        (KeyEventType::KeyDown, _) => 0,
        (KeyEventType::KeyUp, META) if cfg!(target_os = "linux") => 0,
        (KeyEventType::KeyUp, own) => own,
    };
    let modifiers = modifiers & !released;

    let key = key_for_modifiers(&held_key.key, modifiers);
    let text =
        if matches!(event_type, KeyEventType::KeyDown) && modifiers & (ALT | CTRL | META) == 0 {
            key_text(&key).map(str::to_owned)
        } else {
            None
        };
    let unmodified_text = text
        .as_ref()
        .and_then(|_| key_text(&held_key.key))
        .map(str::to_owned);
    crate::cdp::InputDispatchKeyEventFull {
        r#type: event_type,
        modifiers: (modifiers != 0).then_some(modifiers),
        key: Some(key),
        code: Some(held_key.code.clone()),
        text,
        unmodified_text,
        windows_virtual_key_code: held_key.virtual_key_code,
        native_virtual_key_code: native_key_code(held_key.virtual_key_code),
        location: key_location(&held_key.code),
        commands: if matches!(event_type, KeyEventType::KeyDown) {
            editing_commands(&held_key.code, modifiers)
        } else {
            Vec::new()
        },
    }
}

async fn dispatch_coordinated_key_event(
    session: &Session,
    held_key: &HeldKey,
    event_type: crate::cdp::KeyEventType,
    modifiers: i32,
) -> Result<()> {
    let event = key_event(held_key, event_type, modifiers);
    Sink::Direct
        .send(session, "Input.dispatchKeyEvent", event, false)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // The action engine built these payloads as JSON literals before it
    // shared the typed builders; the wire format must not change, except that
    // points are whole CSS pixels (a fractional mouse point is a tell).
    #[test]
    fn typed_events_match_the_engine_payloads_they_replaced() {
        use MouseEventType::{MouseMoved, MousePressed, MouseReleased};
        let wire =
            |event: crate::cdp::InputDispatchMouseEvent| serde_json::to_value(event).unwrap();
        assert_eq!(
            wire(mouse_event(MouseMoved, 1.5, 2.0, None, None, 0)),
            json!({"type":"mouseMoved","x":2.0,"y":2.0,"buttons":0,"force":0.0})
        );
        assert_eq!(
            wire(mouse_event(
                MousePressed,
                1.5,
                2.0,
                Some(MouseButton::Left),
                Some(2),
                1
            )),
            json!({"type":"mousePressed","x":2.0,"y":2.0,"button":"left","buttons":1,"clickCount":2,"force":0.5})
        );
        assert_eq!(
            wire(mouse_event(
                MouseReleased,
                1.5,
                2.0,
                Some(MouseButton::Left),
                Some(2),
                0
            )),
            json!({"type":"mouseReleased","x":2.0,"y":2.0,"button":"left","buttons":0,"clickCount":2,"force":0.0})
        );
        assert_eq!(
            wire(mouse_event(MouseMoved, 3.0, 4.0, None, None, 1)),
            json!({"type":"mouseMoved","x":3.0,"y":4.0,"buttons":1,"force":0.5})
        );

        for (ch, key, code, text, vk, modifiers) in [
            ('a', "a", "KeyA", "a", 65, 0),
            ('A', "A", "KeyA", "A", 65, 8),
            ('\n', "Enter", "Enter", "\r", 13, 0),
        ] {
            let (down, up) = char_key_events(ch, 0);
            let native = |mut event: serde_json::Value| {
                if cfg!(target_os = "macos") {
                    event
                        .as_object_mut()
                        .unwrap()
                        .remove("nativeVirtualKeyCode");
                }
                event
            };
            assert_eq!(
                serde_json::to_value(down).unwrap(),
                native(
                    json!({"type":"keyDown","key":key,"code":code,"text":text,"unmodifiedText":text,
                    "windowsVirtualKeyCode":vk,"nativeVirtualKeyCode":vk,"modifiers":modifiers})
                ),
                "{ch:?}"
            );
            assert_eq!(
                serde_json::to_value(up).unwrap(),
                native(json!({"type":"keyUp","key":key,"code":code,
                    "windowsVirtualKeyCode":vk,"nativeVirtualKeyCode":vk,"modifiers":modifiers})),
                "{ch:?}"
            );
        }
    }

    #[test]
    fn a_held_control_key_turns_a_typed_character_into_a_shortcut() {
        use crate::cdp::modifiers::{CTRL, SHIFT};
        let (down, _) = char_key_events('a', CTRL);
        assert_eq!(down.modifiers, Some(CTRL));
        assert!(down.text.is_none() && down.unmodified_text.is_none());
        let (down, _) = char_key_events('a', SHIFT);
        assert_eq!(down.text.as_deref(), Some("a"));
    }

    #[test]
    fn key_payload_carries_text_only_on_unmodified_or_shift_key_down() {
        use crate::cdp::{
            modifiers::{ALT, CTRL, META, SHIFT},
            KeyEventType,
        };
        let (_, key) = held_key_from_combo("o");
        for modifiers in [0, SHIFT, CTRL, ALT, META, CTRL | SHIFT] {
            let down = key_event(&key, KeyEventType::KeyDown, modifiers);
            assert_eq!(
                down.key.as_deref(),
                Some(if modifiers & SHIFT != 0 { "O" } else { "o" })
            );
            let expected = match modifiers {
                0 => Some("o"),
                SHIFT => Some("O"),
                _ => None,
            };
            assert_eq!(down.text.as_deref(), expected);
            assert_eq!(down.unmodified_text.as_deref(), expected.map(|_| "o"));
            let up = key_event(&key, KeyEventType::KeyUp, modifiers);
            assert!(up.text.is_none() && up.unmodified_text.is_none());
        }
        for name in ["Tab", "Backspace", "ArrowLeft", "Shift", "Ctrl"] {
            let (_, key) = held_key_from_combo(name);
            assert!(key_event(&key, KeyEventType::KeyDown, 0).text.is_none());
        }
        let (_, enter) = held_key_from_combo("Enter");
        assert_eq!(
            key_event(&enter, KeyEventType::KeyDown, 0).text.as_deref(),
            Some("\r")
        );
    }

    #[test]
    fn macos_shortcuts_carry_their_editing_command() {
        use crate::cdp::modifiers::{ALT, CTRL, META, SHIFT};
        let mac = cfg!(target_os = "macos");
        let expect = |command: &'static str| if mac { vec![command] } else { Vec::new() };
        assert_eq!(editing_commands("KeyA", META), expect("selectAll"));
        assert_eq!(editing_commands("KeyZ", META | SHIFT), expect("redo"));
        assert_eq!(
            editing_commands("Backspace", ALT),
            expect("deleteWordBackward")
        );
        assert!(editing_commands("KeyA", CTRL | META).is_empty());
        assert!(editing_commands("KeyA", SHIFT).is_empty());
        let (down, up) = char_key_events('a', META);
        assert_eq!(down.commands, expect("selectAll"));
        assert!(up.commands.is_empty());
    }

    // What Chrome reports for keys pressed on an X11 keyboard.
    #[test]
    fn a_released_modifier_is_no_longer_in_its_own_keyup() {
        use crate::cdp::{
            modifiers::{ALT, CTRL, META, SHIFT},
            KeyEventType::{KeyDown, KeyUp},
        };
        let modifiers = |name: &str, event, held| {
            let (_, key) = held_key_from_combo(name);
            key_event(&key, event, held).modifiers
        };
        for (name, own) in [("Shift", SHIFT), ("Control", CTRL), ("Alt", ALT)] {
            assert_eq!(modifiers(name, KeyDown, own), Some(own), "{name}");
            assert_eq!(modifiers(name, KeyUp, own), None, "{name}");
            assert_eq!(modifiers(name, KeyUp, own | META), Some(META), "{name}");
        }
        let meta = cfg!(target_os = "linux").then_some(META);
        assert_eq!(modifiers("Meta", KeyUp, META), meta);
        assert_eq!(modifiers("a", KeyUp, SHIFT), Some(SHIFT));
    }

    #[test]
    fn modifier_and_keypad_keys_carry_their_keyboard_location() {
        let location = |name: &str| {
            let (_, key) = held_key_from_combo(name);
            key_event(&key, crate::cdp::KeyEventType::KeyDown, 0).location
        };
        // What X11 hardware input reports: ShiftLeft is 1, letters 0.
        assert_eq!(location("Shift"), Some(1));
        assert_eq!(location("Control"), Some(1));
        assert_eq!(location("a"), None);
        assert_eq!(location("ArrowLeft"), None);
        assert_eq!(location("Enter"), None);
        assert_eq!(key_location("ShiftRight"), Some(2));
        assert_eq!(key_location("Numpad1"), Some(3));
        let (down, up) = char_key_events('A', 0);
        assert_eq!((down.location, up.location), (None, None));
    }
}
