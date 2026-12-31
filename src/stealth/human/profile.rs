//! The one human input profile. `Human`, `Action { human: true }`,
//! `InputMode::Human` and shadow clicks all take their mouse paths, click
//! timing and typing rhythm from here, so a page sees one behaviour whichever
//! API drove it. Pure planning plus sleeps: no CDP.

use std::time::Duration;
use tokio::time::sleep;

/// Speed mode for human simulation
///
/// # Examples
///
/// ```no_run
/// use eoka::HumanSpeed;
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// // Stealth actions use the profile at Normal speed; `.human()` asks for it in plain mode.
/// page.locator("#next").click().human().await?;
/// // The low-level facade takes a speed.
/// eoka::stealth::Human::new(&page).with_speed(HumanSpeed::Slow).move_to(200.0, 300.0).await?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub enum HumanSpeed {
    /// Fast mode - minimal delays
    Fast,
    /// Normal mode - balanced
    #[default]
    Normal,
    /// Slow mode - maximum realism
    Slow,
}

/// Point type
pub(crate) type Point = (f64, f64);

/// A way through a menu that closes once the pointer leaves it.
#[derive(serde::Deserialize)]
pub(crate) struct Steering {
    /// Corners to go around, in order.
    pub(crate) via: Vec<Point>,
    /// How far, in pixels, the pointer may stray to either side.
    pub(crate) room: f64,
}

impl Steering {
    /// The same way, `by` further on.
    pub(crate) fn shifted(mut self, by: Point) -> Self {
        for corner in &mut self.via {
            *corner = (corner.0 + by.0, corner.1 + by.1);
        }
        self
    }
}

/// Press and release timing of a human click, in milliseconds.
const PRE_PRESS: (u64, u64) = (50, 150);
const CLICK_HOLD: (u64, u64) = (50, 120);
const AFTER_CLICK: (u64, u64) = (30, 100);

/// How long a key stays down: mean 116.25ms, SD 23.88ms, from 136M
/// keystrokes in Dhakal et al., "Observations on Typing from 136 Million
/// Keystrokes", CHI 2018 (also what Camoufox uses).
const KEY_HOLD: Normal = Normal {
    mean: 116.25,
    sd: 23.88,
    min: 50.0,
    max: 250.0,
};
/// Press-to-press interval at `Normal` speed: mean 238.66ms, SD 111.60ms
/// (Dhakal et al. 2018). `Fast` and `Slow` scale it.
const KEY_INTERVAL: Normal = Normal {
    mean: 238.66,
    sd: 111.60,
    min: 80.0,
    max: 900.0,
};
/// Shift goes down about 60ms before the key it modifies and comes up about
/// 40ms after it (Camoufox's auto-Shift timing).
const SHIFT_LEAD: Normal = Normal {
    mean: 60.0,
    sd: 15.0,
    min: 25.0,
    max: 120.0,
};
const SHIFT_TRAIL: Normal = Normal {
    mean: 40.0,
    sd: 10.0,
    min: 15.0,
    max: 90.0,
};

/// Mouse moves go out like a 125 Hz mouse: about one every 8ms.
const MOVE_TICK: Normal = Normal {
    mean: 8.0,
    sd: 0.6,
    min: 7.0,
    max: 10.0,
};
/// Fitts's law slope for mouse pointing: about 4.5 bits/s, i.e. 220ms per
/// bit of difficulty (Soukoreff & `MacKenzie` 2004, mouse throughput
/// 3.7–4.9 bits/s). The intercept is close to zero.
const FITTS_MS_PER_BIT: f64 = 220.0;
/// Target size assumed when the caller does not know it.
const DEFAULT_TARGET: f64 = 40.0;
/// Moves longer than this overshoot and correct (ghost-cursor's threshold;
/// no published rate was found, so the overshoot is a heuristic).
const OVERSHOOT_BEYOND: f64 = 500.0;

/// A clamped normal distribution, in milliseconds.
#[derive(Clone, Copy)]
struct Normal {
    mean: f64,
    sd: f64,
    min: f64,
    max: f64,
}

impl Normal {
    fn sample(self) -> f64 {
        // Box-Muller.
        let u1 = fastrand::f64().max(f64::MIN_POSITIVE);
        let u2 = fastrand::f64();
        let z = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
        (self.mean + z * self.sd).clamp(self.min, self.max)
    }

    fn scaled(self, factor: f64) -> Self {
        Self {
            mean: self.mean * factor,
            sd: self.sd * factor,
            min: self.min * factor,
            max: self.max * factor,
        }
    }

    fn duration(self) -> Duration {
        Duration::from_secs_f64(self.sample() / 1000.0)
    }
}

impl HumanSpeed {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "each count is clamped to a small positive range (at most 100)"
    )]
    pub(crate) fn mouse_points(self, distance: f64) -> usize {
        match self {
            HumanSpeed::Fast => (distance / 50.0).clamp(3.0, 10.0) as usize,
            HumanSpeed::Normal => (distance / 10.0).clamp(10.0, 50.0) as usize,
            HumanSpeed::Slow => (distance / 5.0).clamp(20.0, 100.0) as usize,
        }
    }

    pub(crate) fn move_delay_ms(self) -> (u64, u64) {
        match self {
            HumanSpeed::Fast => (1, 5),
            HumanSpeed::Normal => (5, 25),
            HumanSpeed::Slow => (10, 50),
        }
    }

    /// How much slower than `Normal` this speed moves and types.
    fn factor(self) -> f64 {
        match self {
            HumanSpeed::Fast => 0.6,
            HumanSpeed::Normal => 1.0,
            HumanSpeed::Slow => 1.5,
        }
    }

    /// How long an aimed move takes: Fitts's law for the distance and the
    /// target size, at least 100ms, scaled by speed.
    fn movement_ms(self, distance: f64, target: f64) -> f64 {
        let difficulty = (distance / target.max(1.0) + 1.0).log2();
        (FITTS_MS_PER_BIT * difficulty).max(100.0) * self.factor()
    }

    /// One segment: a curve sampled every mouse tick over the Fitts time,
    /// with minimum-jerk timing so speed rises and falls in a bell (Flash &
    /// Hogan 1985). The start point is left out: the pointer is already
    /// there, and a mouse never reports a move without movement.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a tick count from a bounded, positive duration"
    )]
    fn along(self, curve: &Curve, target: f64) -> Vec<Point> {
        let [start, _, _, end] = curve.points;
        let distance = ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)).sqrt();
        if distance < 0.5 {
            // Too short to curve, but it may still cross into the next
            // pixel; `quantize` drops it when it does not.
            return vec![end];
        }
        let ticks = (self.movement_ms(distance, target) / MOVE_TICK.mean)
            .ceil()
            .max(2.0) as usize;
        (1..=ticks)
            .map(|i| {
                let t = i as f64 / ticks as f64;
                curve.at(t * t * t * (10.0 - 15.0 * t + 6.0 * t * t))
            })
            .collect()
    }

    /// [`Self::along`] the usual curve.
    fn segment(self, start: Point, end: Point, target: f64, spread: f64) -> Vec<Point> {
        self.along(&curve_points(start, end, spread), target)
    }

    /// The mouse positions of a human move from `start` to `end`, each with
    /// the number of mouse ticks to wait before it (sleep [`move_tick`] that
    /// many times). `target` is the target's width and height when known. A
    /// long move with `overshoot` passes the target a little and comes back.
    /// Like a real mouse, which reports whole device pixels and nothing when
    /// it has not moved, every position but the last is a whole pixel and
    /// differs from the one before; ticks without movement are waited out.
    pub(crate) fn motion(
        self,
        start: Point,
        end: Point,
        target: Option<(f64, f64)>,
        overshoot: Option<Point>,
    ) -> Vec<(Point, u32)> {
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let target = extent(target, dx, dy);
        quantize(start, end, &self.raw_motion(start, end, target, overshoot))
    }

    /// Like [`Self::motion`], but along `route`: the hand slows down into each
    /// corner, strays to the sides only as far as there is room, and does not
    /// pass the end.
    pub(crate) fn steer(
        self,
        start: Point,
        route: &Steering,
        end: Point,
        target: Option<(f64, f64)>,
    ) -> Vec<(Point, u32)> {
        let mut raw = Vec::new();
        let mut from = start;
        for (i, &to) in route.via.iter().chain([&end]).enumerate() {
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let last = i == route.via.len();
            let target = extent(target.filter(|_| last), dx, dy);
            let room = route.room.min(dx.hypot(dy) / 4.0);
            raw.extend(self.along(&steady_curve(from, to, room), target));
            from = to;
        }
        quantize(start, end, &raw)
    }

    /// `overshoot` is the viewport size when the move may overshoot: the
    /// point past the target stays inside it, as the page could not see a
    /// pointer outside its window.
    fn raw_motion(
        self,
        start: Point,
        end: Point,
        target: f64,
        overshoot: Option<Point>,
    ) -> Vec<Point> {
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let distance = (dx * dx + dy * dy).sqrt();
        let spread = (distance * 0.25).min(50.0);
        let Some(viewport) = overshoot.filter(|_| distance > OVERSHOOT_BEYOND) else {
            return self.segment(start, end, target, spread);
        };
        let past = (distance * random_f64_range(0.02, 0.05)).clamp(10.0, 40.0);
        let side = random_f64_range(-past, past) / 3.0;
        let (ux, uy) = (dx / distance, dy / distance);
        let beyond = (
            (end.0 + ux * past - uy * side).clamp(0.0, (viewport.0 - 1.0).max(0.0)),
            (end.1 + uy * past + ux * side).clamp(0.0, (viewport.1 - 1.0).max(0.0)),
        );
        if ((beyond.0 - end.0).powi(2) + (beyond.1 - end.1).powi(2)).sqrt() < 5.0 {
            // Against the edge: no room to pass the target.
            return self.segment(start, end, target, spread);
        }
        let mut points = self.segment(start, beyond, target, spread);
        points.extend(self.segment(beyond, end, target, 2.0));
        points
    }

    /// One keystroke: how long the key stays down and the gap after it. The
    /// press-to-press interval follows the published distribution; the hold
    /// does too, but never leaves less than a 20–50ms gap (a fast typist
    /// releases sooner), so short intervals do not pile gaps onto one floor.
    pub(crate) fn keystroke(self) -> (Duration, Duration) {
        let interval = KEY_INTERVAL.scaled(self.factor()).sample();
        let floor = random_f64_range(20.0, 50.0);
        let hold = KEY_HOLD.sample().min(interval - floor).max(25.0);
        let gap = (interval - hold).max(10.0);
        (
            Duration::from_secs_f64(hold / 1000.0),
            Duration::from_secs_f64(gap / 1000.0),
        )
    }

    /// A wrong character to type and correct, at Slow only and only in
    /// longer text.
    pub(crate) fn typo(self, text_len: usize) -> Option<char> {
        if !matches!(self, HumanSpeed::Slow) || text_len <= 10 || fastrand::f64() >= 0.01 {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "random_range(0, 26) is below 26"
        )]
        Some((b'a' + random_range(0, 26) as u8) as char)
    }
}

/// Between arriving at a target and pressing.
pub(crate) async fn pre_press() {
    pause(PRE_PRESS.0, PRE_PRESS.1).await;
}

/// How long a click holds the button.
pub(crate) async fn click_hold() {
    pause(CLICK_HOLD.0, CLICK_HOLD.1).await;
}

/// After a click is released.
pub(crate) async fn after_click() {
    pause(AFTER_CLICK.0, AFTER_CLICK.1).await;
}

/// How long a key stays down.
pub(crate) fn key_hold() -> Duration {
    KEY_HOLD.duration()
}

/// Between Shift going down and the key it modifies.
pub(crate) fn shift_lead_time() -> Duration {
    SHIFT_LEAD.duration()
}

/// Waits for [`shift_lead_time`].
pub(crate) async fn shift_lead() {
    sleep(shift_lead_time()).await;
}

/// Between a shifted key's release and Shift's.
pub(crate) fn shift_trail_time() -> Duration {
    SHIFT_TRAIL.duration()
}

/// Waits for [`shift_trail_time`].
pub(crate) async fn shift_trail() {
    sleep(shift_trail_time()).await;
}

/// Plays a [`HumanSpeed::motion`] on the clock: each position is due after
/// its ticks (about 8ms each) counted from the start, so the move takes the
/// time Fitts's law gives it even though Chrome acknowledges a mouse event
/// only after its next frame. A position that is already more than a tick
/// late is skipped, as a mouse whose reports were coalesced; the last one is
/// always sent, and no position repeats the one sent before it.
pub(crate) struct Pacer {
    motion: std::vec::IntoIter<(Point, u32)>,
    started: tokio::time::Instant,
    due_ms: f64,
    sent: Option<Point>,
}

impl Pacer {
    pub(crate) fn new(motion: Vec<(Point, u32)>) -> Self {
        Self {
            motion: motion.into_iter(),
            started: tokio::time::Instant::now(),
            due_ms: 0.0,
            sent: None,
        }
    }

    /// Treat `pointer` as already sent, so the path's first point never
    /// repeats the pixel the pointer is on.
    pub(crate) fn from(mut self, pointer: Option<Point>) -> Self {
        self.sent = pointer;
        self
    }

    /// The next position to send, once it is due.
    pub(crate) async fn next(&mut self) -> Option<Point> {
        loop {
            let (point, ticks) = self.motion.next()?;
            self.due_ms += (0..ticks).map(|_| MOVE_TICK.sample()).sum::<f64>();
            let due = self.started + Duration::from_secs_f64(self.due_ms / 1000.0);
            let last = self.motion.len() == 0;
            let late = tokio::time::Instant::now()
                > due + Duration::from_secs_f64(MOVE_TICK.mean / 1000.0);
            let repeat = self.sent.is_some_and(|sent| same_pixel(sent, point));
            if (late || repeat) && !last {
                continue;
            }
            if repeat {
                // The end lands in the pixel already reported: a mouse would
                // not report it again.
                return None;
            }
            tokio::time::sleep_until(due).await;
            self.sent = Some(point);
            return Some(point);
        }
    }
}

/// Pixels one wheel notch scrolls in Chrome on each platform (Chromium:
/// `kWheelScrollAmount = 120` on Linux, 100 for Windows' default three
/// lines, 40 per slow notch on macOS, which accelerates faster spins).
pub(crate) fn wheel_notch(platform: crate::stealth::fingerprint::Platform) -> f64 {
    use crate::stealth::fingerprint::Platform;
    match platform {
        Platform::Linux => 120.0,
        Platform::Windows => 100.0,
        Platform::MacOS => 40.0,
    }
}

/// Between wheel notches of one scroll (not from a published figure).
pub(crate) async fn wheel_gap() {
    pause(30, 90).await;
}

pub(crate) fn random_range(min: u64, max: u64) -> u64 {
    debug_assert!(
        min < max,
        "random_range: min ({min}) must be less than max ({max})"
    );
    fastrand::u64(min..max)
}

/// Sleep for a uniformly random duration in `min..max` milliseconds.
pub(crate) async fn pause(min: u64, max: u64) {
    sleep(Duration::from_millis(random_range(min, max))).await;
}

pub(crate) fn random_f64_range(min: f64, max: f64) -> f64 {
    debug_assert!(
        min < max,
        "random_f64_range: min ({min}) must be less than max ({max})"
    );
    min + fastrand::f64() * (max - min)
}

/// Whether Chrome may report `a` and `b` as the same pixel. Chrome versions
/// differ on fractional mouse coordinates (156 rounds, 158 truncates), so a
/// position is the same as another when either way agrees.
pub(crate) fn same_pixel(a: Point, b: Point) -> bool {
    (a.0.floor(), a.1.floor()) == (b.0.floor(), b.1.floor())
        || (a.0.round(), a.1.round()) == (b.0.round(), b.1.round())
}

/// Whole-pixel positions with the ticks to wait before each, dropping ticks
/// where the pixel does not change; the last position is `end` exactly.
fn quantize(start: Point, end: Point, raw: &[Point]) -> Vec<(Point, u32)> {
    let key = |p: Point| (p.0.floor(), p.1.floor());
    let mut out: Vec<(Point, u32)> = Vec::new();
    let mut last = key(start);
    let mut wait = 0;
    for (i, &point) in raw.iter().enumerate() {
        wait += 1;
        if i + 1 == raw.len() {
            // The end may be fractional; a whole pixel just before it that
            // Chrome reports as the same pixel would be a move without
            // movement.
            while let Some(&(previous, ticks)) = out.last() {
                if !same_pixel(end, previous) {
                    break;
                }
                out.pop();
                wait += ticks;
            }
            if out.is_empty() && same_pixel(end, start) {
                break;
            }
            out.push((end, wait));
        } else if key(point) != last {
            last = key(point);
            out.push((last, wait));
            wait = 0;
        }
    }
    out
}

/// A cubic Bezier from `start` to `end` whose control points stray up to
/// `spread` pixels off the line.
struct Curve {
    points: [Point; 4],
}

impl Curve {
    fn at(&self, t: f64) -> Point {
        let [p0, p1, p2, p3] = self.points;
        let mt = 1.0 - t;
        let (a, b, c, d) = (mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t);
        // Clamp to >= 0 so we never dispatch a negative mouse position.
        (
            (a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0).max(0.0),
            (a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1).max(0.0),
        )
    }
}

fn curve_points(start: Point, end: Point, spread: f64) -> Curve {
    let off = || {
        if spread > 0.0 {
            random_f64_range(-spread, spread)
        } else {
            0.0
        }
    };
    let cp1 = (
        start.0 + (end.0 - start.0) * random_f64_range(0.2, 0.4) + off(),
        start.1 + (end.1 - start.1) * random_f64_range(0.0, 0.3) + off(),
    );
    let cp2 = (
        start.0 + (end.0 - start.0) * random_f64_range(0.6, 0.8) + off(),
        start.1 + (end.1 - start.1) * random_f64_range(0.7, 1.0) + off(),
    );
    Curve {
        points: [start, cp1, cp2, end],
    }
}

/// A curve that strays from the straight line by up to `room` pixels, at right
/// angles only: [`curve_points`] also bends slanted lines.
fn steady_curve(start: Point, end: Point, room: f64) -> Curve {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = dx.hypot(dy).max(1.0);
    let point = |part: f64| {
        let off = (fastrand::f64() * 2.0 - 1.0) * room / length;
        (
            start.0 + dx * part - dy * off,
            start.1 + dy * part + dx * off,
        )
    };
    Curve {
        points: [
            start,
            point(random_f64_range(0.2, 0.4)),
            point(random_f64_range(0.6, 0.8)),
            end,
        ],
    }
}

/// The size of a target along an approach by `(dx, dy)`: Fitts's width.
fn extent(target: Option<(f64, f64)>, dx: f64, dy: f64) -> f64 {
    let distance = (dx * dx + dy * dy).sqrt();
    target.map_or(DEFAULT_TARGET, |(w, h)| {
        if distance > 0.0 {
            (w * dx.abs() + h * dy.abs()) / distance
        } else {
            w.min(h)
        }
    })
}

/// Generate Bezier curve for natural mouse movement (the held-button part
/// of `drag_by`, whose shape the solvers depend on).
pub(crate) fn bezier_curve(start: Point, end: Point, num_points: usize) -> Vec<Point> {
    let num_points = num_points.max(2);
    let curve = curve_points(start, end, 50.0);
    (0..num_points)
        .map(|i| curve.at(i as f64 / (num_points - 1) as f64))
        .collect()
}

/// Where a human path starts: the real pointer, or for an untouched page a
/// random point inside the viewport.
pub(crate) fn approach_start(pointer: Option<Point>, viewport: Point) -> Point {
    pointer.unwrap_or_else(|| {
        (
            random_f64_range(0.0, viewport.0.max(1.0)),
            random_f64_range(0.0, viewport.1.max(1.0)),
        )
    })
}

/// What sending one keystroke costs besides its pauses (key events and the
/// focus check before each character): about 4ms headless, doubled for
/// slower hosts.
const KEYSTROKE_OVERHEAD: f64 = 0.008;

/// When typing that starts now must end to leave a quarter of the time before
/// `deadline` (at most 2s) for verification.
pub(crate) fn typing_end(deadline: std::time::Instant) -> std::time::Instant {
    let now = std::time::Instant::now();
    let left = deadline.saturating_duration_since(now);
    now + left.saturating_sub((left / 4).min(Duration::from_secs(2)))
}

/// How much to scale human keystroke timing so `chars` more characters are
/// typed by `end`: 1.0 when a person's pace fits, less when the text is too
/// long for it, and 0.0 (machine speed) when even that is tight.
pub(crate) fn fit_typing(chars: usize, end: std::time::Instant) -> f64 {
    let budget = end.saturating_duration_since(std::time::Instant::now());
    #[expect(
        clippy::cast_precision_loss,
        reason = "a character count far below 2^52"
    )]
    let chars = chars as f64;
    let pauses = chars * KEY_INTERVAL.mean / 1000.0;
    if pauses <= 0.0 {
        return 1.0;
    }
    ((budget.as_secs_f64() - chars * KEYSTROKE_OVERHEAD) / pauses).clamp(0.0, 1.0)
}

/// Whether `chars` characters can be typed by `end` at machine speed, of which a
/// Chrome that is `distance` away takes one a round trip.
pub(crate) fn typing_fits(
    chars: usize,
    distance: Option<Duration>,
    end: std::time::Instant,
) -> bool {
    let each = distance.map_or(KEYSTROKE_OVERHEAD, |trip| trip.as_secs_f64());
    let budget = end.saturating_duration_since(std::time::Instant::now());
    #[expect(
        clippy::cast_precision_loss,
        reason = "a character count far below 2^52"
    )]
    let chars = chars as f64;
    chars * each.max(KEYSTROKE_OVERHEAD) <= budget.as_secs_f64()
}

/// CSS layout viewport size from `Page.getLayoutMetrics`; a desktop default
/// when metrics are unavailable.
pub(crate) fn viewport_size(metrics: Option<&serde_json::Value>) -> Point {
    metrics
        .and_then(|m| {
            let viewport = &m["cssLayoutViewport"];
            Some((
                viewport["clientWidth"].as_f64()?,
                viewport["clientHeight"].as_f64()?,
            ))
        })
        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
        .unwrap_or((1280.0, 720.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_fits_at_a_key_each_eight_milliseconds_or_a_round_trip() {
        let end = typing_end(std::time::Instant::now() + Duration::from_secs(30));
        assert!(typing_fits(3400, None, end) && !typing_fits(3600, None, end));
        let trip = Some(Duration::from_millis(150));
        assert!(typing_fits(180, trip, end) && !typing_fits(190, trip, end));
    }

    #[test]
    fn typing_keeps_a_persons_pace_unless_the_deadline_is_too_close() {
        let now = std::time::Instant::now();
        // 10 characters take ~2.4s; 30s leaves room.
        let end = typing_end(now + Duration::from_secs(30));
        assert!((fit_typing(10, end) - 1.0).abs() < f64::EPSILON);
        // 1,000 characters (~239s) must fit in 28s of a 30s deadline.
        let pace = fit_typing(1000, end);
        assert!(pace > 0.07 && pace < 0.09, "{pace}");
        // A slow host with 900 left when half the time is gone speeds up.
        let late = fit_typing(900, end.checked_sub(Duration::from_secs(14)).unwrap());
        assert!(late < pace / 2.0, "{late}");
        assert!(fit_typing(5, now).abs() < f64::EPSILON);
    }

    #[test]
    fn a_steered_move_keeps_to_its_room_and_is_never_the_same_twice() {
        let (start, end) = ((60.0, 20.0), (190.0, 172.0));
        let corner = (186.0, 23.0);
        let mut paths = std::collections::HashSet::new();
        let (mut strayed, mut fastest, mut slowest) = (0.0_f64, 0.0_f64, f64::MAX);
        for _ in 0..200 {
            let way = Steering {
                via: vec![corner],
                room: 6.0,
            };
            let path = HumanSpeed::Normal.steer(start, &way, end, Some((120.0, 36.0)));
            assert_eq!(path.last().unwrap().0, end);
            let mut from = start;
            for &((x, y), ticks) in &path {
                // Along the item, then down the box, by whole pixels.
                let across = (y - 20.0 - (x - 60.0) * 3.0 / 126.0).abs();
                let down = (x - 186.0 - (y - 23.0) * 4.0 / 149.0).abs();
                assert!(across.min(down) <= 7.0, "{x} {y}");
                strayed = strayed.max(across.min(down));
                let speed = (x - from.0).hypot(y - from.1) / f64::from(ticks);
                fastest = fastest.max(speed);
                slowest = slowest.min(speed);
                from = (x, y);
            }
            paths.insert(format!("{path:?}"));
        }
        assert_eq!(paths.len(), 200);
        assert!(strayed > 2.0, "{strayed}");
        assert!(fastest > 4.0 * slowest, "{slowest} {fastest}");
    }

    #[test]
    fn test_bezier_curve_endpoints() {
        let start = (50.0, 75.0);
        let end = (200.0, 300.0);

        let points = bezier_curve(start, end, 10);

        let first = points.first().unwrap();
        assert!((first.0 - start.0).abs() < 0.001);
        assert!((first.1 - start.1).abs() < 0.001);

        let last = points.last().unwrap();
        assert!((last.0 - end.0).abs() < 0.001);
        assert!((last.1 - end.1).abs() < 0.001);
    }

    #[test]
    fn test_bezier_curve_clamps_to_nonnegative() {
        // Target very near the origin: the randomized control points can push
        // the raw cubic below zero, so every emitted point must be clamped to
        // >= 0 (and stay finite).
        for _ in 0..500 {
            for (x, y) in bezier_curve((0.0, 0.0), (2.0, 2.0), 25) {
                assert!(x >= 0.0 && y >= 0.0 && x.is_finite() && y.is_finite());
            }
        }
    }

    // Regression: paths started at a random point within 300px of the target
    // instead of the real pointer, so consecutive moves teleported.
    #[test]
    fn test_paths_start_at_the_known_pointer() {
        let viewport = (800.0, 600.0);
        assert_eq!(approach_start(Some((12.0, 34.0)), viewport), (12.0, 34.0));
        for _ in 0..200 {
            let (x, y) = approach_start(None, viewport);
            assert!((0.0..800.0).contains(&x) && (0.0..600.0).contains(&y));
        }
    }

    #[test]
    fn test_human_speed_mouse_points() {
        let distance = 500.0;
        let fast = HumanSpeed::Fast.mouse_points(distance);
        let normal = HumanSpeed::Normal.mouse_points(distance);
        let slow = HumanSpeed::Slow.mouse_points(distance);
        assert!(fast < normal);
        assert!(normal < slow);
    }

    // A move lasts as long as Fitts's law gives it, sampled every mouse tick:
    // a harder (longer, smaller-target) move takes more ticks.
    #[test]
    fn a_motion_follows_fitts_law_and_ends_on_the_target() {
        let ticks = |end: f64, target: f64| {
            HumanSpeed::Normal
                .motion((0.0, 0.0), (end, 0.0), Some((target, target)), None)
                .iter()
                .map(|(_, wait)| *wait)
                .sum::<u32>()
        };
        // 220ms/bit: log2(100/40+1) = 1.81 bits = 398ms = 50 ticks of 8ms.
        assert_eq!(ticks(100.0, 40.0), 50);
        assert!(ticks(100.0, 40.0) < ticks(480.0, 40.0));
        assert!(ticks(480.0, 40.0) < ticks(480.0, 10.0));
        let fast = HumanSpeed::Fast.motion((0.0, 0.0), (480.0, 0.0), None, None);
        let normal = HumanSpeed::Normal.motion((0.0, 0.0), (480.0, 0.0), None, None);
        let total = |m: &[(Point, u32)]| m.iter().map(|(_, wait)| *wait).sum::<u32>();
        assert!(total(&fast) < total(&normal));
        // Fitts's width is the extent along the approach: a wide, short
        // button is easier to reach horizontally than vertically.
        let across = HumanSpeed::Normal.motion((0.0, 0.0), (400.0, 0.0), Some((120.0, 20.0)), None);
        let down = HumanSpeed::Normal.motion((0.0, 0.0), (0.0, 400.0), Some((120.0, 20.0)), None);
        assert!(total(&across) < total(&down));
    }

    // A real mouse reports whole pixels and nothing when it has not moved.
    #[test]
    fn a_motion_moves_whole_pixels_and_never_repeats_a_position() {
        for _ in 0..200 {
            let end = (fastrand::f64() * 900.0, fastrand::f64() * 700.0);
            let start = (fastrand::f64() * 900.0, fastrand::f64() * 700.0);
            if (start.0.floor(), start.1.floor()) == (end.0.floor(), end.1.floor()) {
                // Same pixel: nothing to send (covered below).
                continue;
            }
            let motion = HumanSpeed::Normal.motion(start, end, None, Some((1280.0, 720.0)));
            let (last, rest) = motion.split_last().unwrap();
            assert_eq!(last.0, end);
            let mut previous = (start.0.floor(), start.1.floor());
            for (point, wait) in rest {
                assert_eq!(*point, (point.0.floor(), point.1.floor()));
                assert_ne!(*point, previous);
                assert!(*wait >= 1);
                previous = *point;
            }
            assert_ne!((end.0.floor(), end.1.floor()), previous);
        }
        // Under half a pixel away but across a pixel edge: one move there.
        let end = (133.94, 145.40);
        let nudge = HumanSpeed::Normal.motion((134.24, 145.59), end, None, Some((1280.0, 720.0)));
        assert_eq!(nudge, [(end, 1)]);
        // Already there: nothing to send.
        assert!(HumanSpeed::Normal
            .motion((5.0, 5.0), (5.2, 5.1), None, Some((1280.0, 720.0)))
            .is_empty());
    }

    // Minimum-jerk timing: the pointer covers little ground in the first and
    // last ticks and most in the middle.
    #[test]
    fn a_motion_speeds_up_then_slows_down() {
        let points = HumanSpeed::Normal.raw_motion((0.0, 0.0), (400.0, 0.0), 400.0, None);
        let step = |i: usize| {
            let (a, b) = (points[i], points[i + 1]);
            ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
        };
        let mid = points.len() / 2;
        assert!(step(0) < step(mid) / 3.0 && step(points.len() - 2) < step(mid) / 3.0);
    }

    #[test]
    fn long_motions_overshoot_and_come_back() {
        for _ in 0..50 {
            let points =
                HumanSpeed::Normal.motion((0.0, 0.0), (800.0, 0.0), None, Some((1280.0, 720.0)));
            let furthest = points.iter().map(|p| p.0 .0).fold(0.0, f64::max);
            assert!((810.0..=841.0).contains(&furthest), "{furthest}");
            let end = points.last().unwrap().0;
            assert!((end.0 - 800.0).abs() < 0.001 && end.1.abs() < 0.001);
            let short =
                HumanSpeed::Normal.motion((0.0, 0.0), (400.0, 0.0), None, Some((1280.0, 720.0)));
            assert!(short.iter().all(|p| p.0 .0 <= 400.0 + 50.0));
        }
    }

    // Chrome acknowledges a mouse event after its next frame; a move still
    // takes its Fitts time because late positions are skipped, and the last
    // position is always sent.
    #[tokio::test]
    async fn a_pacer_keeps_the_motion_on_the_clock_when_sending_is_slow() {
        let motion = HumanSpeed::Normal.motion((0.0, 0.0), (480.0, 0.0), Some((40.0, 40.0)), None);
        let ticks: u32 = motion.iter().map(|(_, wait)| *wait).sum();
        let end = motion.last().unwrap().0;
        let started = std::time::Instant::now();
        let mut pacer = Pacer::new(motion);
        let mut sent = Vec::new();
        while let Some(point) = pacer.next().await {
            sent.push(point);
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        let planned = f64::from(ticks) * MOVE_TICK.mean;
        assert!(
            elapsed < planned * 1.25 + 40.0,
            "{elapsed}ms for {planned}ms"
        );
        assert_eq!(*sent.last().unwrap(), end);
        assert!(sent.len() < ticks as usize);
        assert!(sent.windows(2).all(|w| w[0] != w[1]));
    }

    // A late point skipped on the way back from an overshoot must not let
    // a fractional end land in the pixel already sent: Chrome would report
    // a move without movement.
    #[tokio::test(start_paused = true)]
    async fn a_pacer_never_sends_the_end_into_the_pixel_it_already_sent() {
        let motion = vec![
            ((622.0, 517.0), 1),
            ((623.0, 517.0), 1),
            ((622.7, 517.0), 1),
        ];
        let mut pacer = Pacer::new(motion);
        assert_eq!(pacer.next().await, Some((622.0, 517.0)));
        tokio::time::advance(Duration::from_millis(40)).await;
        assert_eq!(pacer.next().await, None);
    }

    // Chrome 156 rounds a fractional end and 158 truncates it; in neither
    // may it report the end in the pixel of the move before.
    #[test]
    fn a_fractional_end_never_shares_the_pixel_of_the_move_before() {
        for _ in 0..2000 {
            let start = (random_f64_range(0.0, 50.0), random_f64_range(0.0, 50.0));
            let end = (
                random_f64_range(600.0, 650.0),
                random_f64_range(500.0, 530.0),
            );
            let motion =
                HumanSpeed::Normal.motion(start, end, Some((40.0, 30.0)), Some((800.0, 600.0)));
            assert_eq!(motion.last().unwrap().0, end);
            for pair in motion.windows(2) {
                assert!(!same_pixel(pair[0].0, pair[1].0), "{pair:?}");
            }
        }
        // 629 then 628.7: different floors, one rounded pixel.
        let path = quantize(
            (0.0, 0.0),
            (628.7, 519.4),
            &[(629.0, 519.0), (628.7, 519.4)],
        );
        assert_eq!(path, vec![((628.7, 519.4), 2)]);
    }

    // The point past the target stays inside the viewport.
    #[test]
    fn an_overshoot_stays_inside_the_viewport() {
        for _ in 0..200 {
            let motion = HumanSpeed::Normal.motion(
                (0.0, 300.0),
                (1270.0, 300.0),
                None,
                Some((1280.0, 720.0)),
            );
            assert!(motion.iter().all(|(p, _)| p.0 <= 1279.0), "{motion:?}");
            assert_eq!(motion.last().unwrap().0, (1270.0, 300.0));
        }
    }

    #[test]
    fn key_timing_follows_the_published_distributions() {
        let holds: Vec<f64> = (0..5000).map(|_| KEY_HOLD.sample()).collect();
        let mean = holds.iter().sum::<f64>() / holds.len() as f64;
        assert!((110.0..122.0).contains(&mean), "{mean}");
        assert!(holds.iter().all(|h| (50.0..=250.0).contains(h)));
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let strokes: Vec<(f64, f64)> = (0..5000)
            .map(|_| {
                let (hold, gap) = HumanSpeed::Normal.keystroke();
                (ms(hold), ms(gap))
            })
            .collect();
        let press_to_press =
            strokes.iter().map(|(hold, gap)| hold + gap).sum::<f64>() / strokes.len() as f64;
        // Dhakal et al.: 238.66ms press to press (clamped below at 80ms).
        assert!((230.0..260.0).contains(&press_to_press), "{press_to_press}");
        let mean_hold = strokes.iter().map(|s| s.0).sum::<f64>() / strokes.len() as f64;
        assert!((95.0..122.0).contains(&mean_hold), "{mean_hold}");
        // No floor spike: no 1ms bin holds more than 3% of the gaps.
        let mut bins = std::collections::HashMap::new();
        for (_, gap) in &strokes {
            *bins.entry(format!("{:.0}", gap.floor())).or_insert(0) += 1;
        }
        assert!(bins.values().all(|n| *n < 150), "{:?}", bins.values().max());
        let total = |speed: HumanSpeed| {
            (0..2000)
                .map(|_| {
                    let (hold, gap) = speed.keystroke();
                    (hold + gap).as_secs_f64()
                })
                .sum::<f64>()
        };
        let (fast, slow) = (total(HumanSpeed::Fast), total(HumanSpeed::Slow));
        assert!(fast < slow);
    }

    #[test]
    fn typos_happen_only_at_slow_speed_in_longer_text() {
        for _ in 0..2000 {
            assert!(HumanSpeed::Fast.typo(100).is_none());
            assert!(HumanSpeed::Normal.typo(100).is_none());
            assert!(HumanSpeed::Slow.typo(10).is_none());
        }
    }

    #[test]
    fn the_viewport_falls_back_to_a_desktop_size() {
        let metrics =
            serde_json::json!({"cssLayoutViewport":{"clientWidth":640,"clientHeight":360}});
        assert_eq!(viewport_size(Some(&metrics)), (640.0, 360.0));
        assert_eq!(viewport_size(None), (1280.0, 720.0));
        let empty = serde_json::json!({"cssLayoutViewport":{"clientWidth":0,"clientHeight":0}});
        assert_eq!(viewport_size(Some(&empty)), (1280.0, 720.0));
    }
}
