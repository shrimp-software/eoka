//! The one human input profile. `Human`, `Action { human: true }`,
//! `InputMode::Human` and shadow clicks all take their mouse paths, click
//! timing and typing rhythm from here, so a page sees one behaviour whichever
//! API drove it. Pure planning plus sleeps: no CDP.

use std::time::Duration;
use tokio::time::sleep;

/// Speed mode for human simulation
#[derive(Debug, Clone, Copy, Default)]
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

/// Press and release timing of a human click, in milliseconds.
const PRE_PRESS: (u64, u64) = (50, 150);
const CLICK_HOLD: (u64, u64) = (50, 120);
const AFTER_CLICK: (u64, u64) = (30, 100);
/// How long a typed character's key stays down.
const KEY_HOLD: (u64, u64) = (15, 45);
/// Between Shift and the key it modifies, and between that key's release
/// and Shift's.
const SHIFT_LEAD: (u64, u64) = (30, 80);
/// How long a named key press (Enter, Tab, ...) stays down.
const PRESS_HOLD: (u64, u64) = (50, 100);

impl HumanSpeed {
    #[allow(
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

    fn type_delay_ms(self) -> (u64, u64) {
        match self {
            HumanSpeed::Fast => (10, 30),
            HumanSpeed::Normal => (50, 150),
            HumanSpeed::Slow => (100, 300),
        }
    }

    /// The points of a Bezier path from `start` to `end`, as many as this
    /// speed gives the distance. `start` itself is left out: the pointer is
    /// already there, and a move without movement is not something a mouse
    /// sends.
    pub(crate) fn path(self, start: Point, end: Point) -> Vec<Point> {
        let distance = ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)).sqrt();
        let mut points = bezier_curve(start, end, self.mouse_points(distance) + 1);
        points.remove(0);
        points
    }

    /// Pause between two points of a path.
    pub(crate) async fn move_pause(self) {
        let (min, max) = self.move_delay_ms();
        pause(min, max).await;
    }

    /// Gap after typing `ch`: slower after spaces and punctuation, with an
    /// occasional thinking pause at Normal and Slow.
    pub(crate) fn key_gap(self, ch: char) -> Duration {
        let (min, max) = self.type_delay_ms();
        let extra = if ch == ' ' {
            30
        } else if ch.is_ascii_punctuation() {
            50
        } else {
            0
        };
        let mut gap = random_range(min + extra, max + extra);
        if matches!(self, HumanSpeed::Normal | HumanSpeed::Slow) && random_bool(0.05) {
            gap += random_range(200, 500);
        }
        Duration::from_millis(gap)
    }

    /// A wrong character to type and correct, at Slow only and only in
    /// longer text.
    pub(crate) fn typo(self, text_len: usize) -> Option<char> {
        if !matches!(self, HumanSpeed::Slow) || text_len <= 10 || !random_bool(0.01) {
            return None;
        }
        #[allow(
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

/// How long a typed character's key stays down.
pub(crate) async fn key_hold() {
    pause(KEY_HOLD.0, KEY_HOLD.1).await;
}

/// Between Shift and the key it modifies.
pub(crate) async fn shift_lead() {
    pause(SHIFT_LEAD.0, SHIFT_LEAD.1).await;
}

/// How long a named key press stays down.
pub(crate) async fn press_hold() {
    pause(PRESS_HOLD.0, PRESS_HOLD.1).await;
}

pub(crate) fn random_range(min: u64, max: u64) -> u64 {
    debug_assert!(
        min < max,
        "random_range: min ({min}) must be less than max ({max})"
    );
    if min >= max {
        return min;
    }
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
    if min >= max {
        return min;
    }
    min + fastrand::f64() * (max - min)
}

fn random_bool(probability: f64) -> bool {
    fastrand::f64() < probability
}

/// Generate Bezier curve for natural mouse movement
pub(crate) fn bezier_curve(start: Point, end: Point, num_points: usize) -> Vec<Point> {
    let num_points = num_points.max(2);

    let cp1 = (
        start.0 + (end.0 - start.0) * random_f64_range(0.2, 0.4) + random_f64_range(-50.0, 50.0),
        start.1 + (end.1 - start.1) * random_f64_range(0.0, 0.3) + random_f64_range(-50.0, 50.0),
    );
    let cp2 = (
        start.0 + (end.0 - start.0) * random_f64_range(0.6, 0.8) + random_f64_range(-50.0, 50.0),
        start.1 + (end.1 - start.1) * random_f64_range(0.7, 1.0) + random_f64_range(-50.0, 50.0),
    );

    let mut points = Vec::with_capacity(num_points);

    for i in 0..num_points {
        let t = i as f64 / (num_points - 1) as f64;
        let t2 = t * t;
        let t3 = t2 * t;
        let mt = 1.0 - t;
        let mt2 = mt * mt;
        let mt3 = mt2 * mt;

        // Clamp to >= 0 so we never dispatch a negative mouse position.
        let x =
            (mt3 * start.0 + 3.0 * mt2 * t * cp1.0 + 3.0 * mt * t2 * cp2.0 + t3 * end.0).max(0.0);
        let y =
            (mt3 * start.1 + 3.0 * mt2 * t * cp1.1 + 3.0 * mt * t2 * cp2.1 + t3 * end.1).max(0.0);

        points.push((x, y));
    }

    points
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

    // Engine human clicks used a fixed 24-point path; they now share the
    // speed profile, which scales with distance.
    #[test]
    fn a_path_scales_with_distance_and_ends_on_the_target() {
        let short = HumanSpeed::Normal.path((0.0, 0.0), (30.0, 0.0));
        let long = HumanSpeed::Normal.path((0.0, 0.0), (600.0, 0.0));
        assert_eq!(short.len(), 10);
        assert_eq!(long.len(), 50);
        // The pointer is already at the start; a path never repeats it.
        assert!(long.iter().all(|point| *point != (0.0, 0.0)));
        let end = long.last().unwrap();
        assert!((end.0 - 600.0).abs() < 0.001 && end.1.abs() < 0.001);
    }

    #[test]
    fn key_gaps_follow_the_speed_and_slow_down_after_spaces_and_punctuation() {
        for _ in 0..500 {
            let letter = HumanSpeed::Fast.key_gap('a').as_millis();
            assert!((10..30).contains(&letter), "{letter}");
            let space = HumanSpeed::Fast.key_gap(' ').as_millis();
            assert!((40..60).contains(&space), "{space}");
            let comma = HumanSpeed::Fast.key_gap(',').as_millis();
            assert!((60..80).contains(&comma), "{comma}");
            let normal = HumanSpeed::Normal.key_gap('a').as_millis();
            assert!((50..650).contains(&normal), "{normal}");
        }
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
