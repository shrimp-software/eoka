//! Human-like browser interactions
//!
//! Simulates realistic mouse movements and typing patterns to avoid
//! behavior-based bot detection. Timing and paths come from [`profile`],
//! which the action engine shares.

mod drag;
pub(crate) mod profile;

use drag::{validate_drag, PendingRelease};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::sleep;

pub use profile::HumanSpeed;
use profile::{approach_start, bezier_curve, pause, random_f64_range, random_range, Point};

use crate::action::{wheel_place, WheelPlace};
use crate::cdp::Session;
use crate::error::Result;
use crate::page::{
    coordinated_key_down, coordinated_key_press, coordinated_key_up, coordinated_mouse_down,
    coordinated_mouse_up, coordinated_mouse_wheel, coordinated_type_char, paced_moves, MouseButton,
    Sink,
};

/// Where wheel events land: the real pointer, or the viewport centre.
fn scroll_origin(pointer: Option<Point>, viewport: Point) -> Point {
    pointer.unwrap_or((viewport.0 / 2.0, viewport.1 / 2.0))
}

/// Low-level human-like pointer and key input at a chosen [`HumanSpeed`]:
/// raw moves, coordinate drags, wheel scrolls. Actions take the same profile
/// through [`ActionCall::human`](crate::ActionCall::human); reach for `Human`
/// only for input that has no target element.
///
/// ```no_run
/// # async fn demo(page: &eoka::Page) -> eoka::Result<()> {
/// use eoka::stealth::{Human, HumanSpeed};
///
/// let human = Human::new(page).with_speed(HumanSpeed::Slow);
/// human.move_to(200.0, 300.0).await?;
/// human.drag_horizontal_by(120.0, 120.0, 150.0).await?;
/// # Ok(()) }
/// ```
///
/// # Drop
///
/// `Human` holds no browser resources of its own. A drag future dropped while
/// the button is held spawns a task that releases it; the next drag through
/// the same `Human` waits for that release first and reports if it failed.
pub struct Human<'a> {
    session: &'a Session,
    speed: HumanSpeed,
    pending_releases: Mutex<Vec<PendingRelease>>,
    cleanup_wait: tokio::sync::Mutex<()>,
}

impl<'a> Human<'a> {
    /// Create a Human helper for `page`. Its input shares the page's
    /// held-input coordinator, so it never interleaves with an action.
    pub fn new(page: &'a crate::Page) -> Self {
        Self {
            session: page.session(),
            speed: HumanSpeed::Normal,
            pending_releases: Mutex::new(Vec::new()),
            cleanup_wait: tokio::sync::Mutex::new(()),
        }
    }

    /// Set the speed mode
    pub fn with_speed(mut self, speed: HumanSpeed) -> Self {
        self.speed = speed;
        self
    }

    /// `choose` applied to the last dispatched pointer position on this
    /// target (shared with Page input) and the viewport, which is only
    /// measured when no pointer position is known.
    async fn pointer_point(&self, choose: fn(Option<Point>, Point) -> Point) -> Point {
        let pointer = self.session.held_input().lock().await.pointer();
        let viewport = match pointer {
            Some(_) => (0.0, 0.0),
            None => self.viewport().await,
        };
        choose(pointer, viewport)
    }

    /// CSS layout viewport size; a desktop default when metrics are unavailable.
    async fn viewport(&self) -> Point {
        let metrics: Result<serde_json::Value> = self
            .session
            .send("Page.getLayoutMetrics", &serde_json::json!({}))
            .await;
        profile::viewport_size(metrics.as_ref().ok())
    }

    /// Move mouse to target position with human-like Bezier curve, starting
    /// from the last dispatched pointer position.
    pub async fn move_to(&self, target_x: f64, target_y: f64) -> Result<()> {
        let start = self.pointer_point(approach_start).await;
        let pacer = profile::Pacer::new(self.speed.motion(
            start,
            (target_x, target_y),
            None,
            Some(self.viewport().await),
        ));
        let mut state = self.session.held_input().lock().await;
        paced_moves(self.session, &mut state, Sink::Direct, pacer, false).await
    }

    /// Move mouse to target and click
    pub async fn move_and_click(&self, target_x: f64, target_y: f64) -> Result<()> {
        self.move_to(target_x, target_y).await?;
        profile::pre_press().await;

        // Click with slight jitter
        let click_x = target_x + random_f64_range(-2.0, 2.0);
        let click_y = target_y + random_f64_range(-2.0, 2.0);

        coordinated_mouse_down(self.session, click_x, click_y, MouseButton::Left).await?;
        profile::click_hold().await;
        coordinated_mouse_up(self.session, click_x, click_y, MouseButton::Left).await?;
        profile::after_click().await;

        Ok(())
    }

    /// Drag by signed `dx` pixels with easing, Y jitter and optional overshoot.
    /// Exclusively holds the target input coordinator until release, preserving
    /// other buttons and rejecting an already-held left button.
    /// Cancellation schedules a bounded release; retain this helper and call
    /// [`Human::finish_drag_cleanup`] before further input.
    pub async fn drag_by(&self, x: f64, y: f64, dx: f64) -> Result<()> {
        validate_drag(x, y, dx)?;
        let mut release = self.approach_drag(x, y).await?;
        pause(80, 200).await;
        let moved = async {
            release.press().await?;
            pause(60, 140).await;

            let overshoot = if dx.abs() > 40.0 {
                random_f64_range(4.0, 14.0).min(dx.abs() * 0.3) * dx.signum()
            } else {
                0.0
            };

            let target_x = (x + dx).max(0.0);
            let over_x = (x + dx + overshoot).max(0.0);
            let end_y = (y + random_f64_range(-3.0, 3.0)).max(0.0);

            let distance = (over_x - x).abs();
            let num_points = self.speed.mouse_points(distance);
            let (min_delay, max_delay) = self.speed.move_delay_ms();

            let path = bezier_curve((x, y), (over_x, end_y), num_points);

            // Increase delays toward the endpoint.
            let n = path.len().max(2);
            for (i, (px, py)) in path.into_iter().enumerate() {
                let t = i as f64 / (n - 1) as f64;
                let jitter_y = if i > 0 && i < n - 1 {
                    random_f64_range(-1.5, 1.5)
                } else {
                    0.0
                };
                release.move_to(px, (py + jitter_y).max(0.0)).await?;
                let delay = random_range(min_delay, max_delay);
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a non-negative delay of at most 50ms scaled by at most 2.5"
                )]
                let eased = (delay as f64 * (0.5 + 2.0 * t * t)) as u64;
                sleep(Duration::from_millis(eased.max(min_delay))).await;
            }

            if overshoot != 0.0 {
                pause(60, 150).await;
                let settle_points = random_range(3, 6);
                for i in 1..=settle_points {
                    let t = i as f64 / settle_points as f64;
                    let sx = over_x + (target_x - over_x) * t;
                    let sy = (end_y + (y - end_y) * t + random_f64_range(-0.8, 0.8)).max(0.0);
                    release.move_to(sx.max(0.0), sy).await?;
                    pause(20, 60).await;
                }
            }

            pause(30, 100).await;
            release.x = target_x;
            release.y = y;
            Ok(())
        }
        .await;
        release.release().await.and(moved)
    }

    /// Drag on a horizontal track without overshoot, reversal or vertical drift.
    /// Intended for bounded sliders whose target is the end of the track.
    /// Shares the ownership and cancellation contract of [`Human::drag_by`].
    pub async fn drag_horizontal_by(&self, x: f64, y: f64, dx: f64) -> Result<()> {
        validate_drag(x, y, dx)?;
        let mut release = self.approach_drag(x, y).await?;
        sleep(Duration::from_millis(100)).await;
        let moved = async {
            release.press().await?;
            let (points, delay) = match self.speed {
                HumanSpeed::Fast => (25, 20),
                HumanSpeed::Normal => (60, 20),
                HumanSpeed::Slow => (100, 25),
            };
            sleep(Duration::from_millis(100)).await;
            for i in 1..=points {
                let t = f64::from(i) / f64::from(points);
                let next_x = x + dx * (t * t * (3.0 - 2.0 * t));
                release.move_to(next_x, y).await?;
                sleep(Duration::from_millis(delay)).await;
            }
            Ok(())
        }
        .await;
        release.release().await.and(moved)
    }

    /// Type text with human-like timing. Each character is a trusted
    /// keydown/keyup pair, with any held modifiers, as a keyboard sends it.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        for ch in text.chars() {
            let (hold, gap) = self.speed.keystroke();
            coordinated_type_char(self.session, ch, hold).await?;
            sleep(gap).await;

            if let Some(wrong) = self.speed.typo(text.len()) {
                coordinated_type_char(self.session, wrong, self.speed.keystroke().0).await?;
                pause(100, 300).await;
                coordinated_key_down(self.session, "Backspace").await?;
                coordinated_key_up(self.session, "Backspace").await?;
                pause(50, 150).await;
            }
        }
        Ok(())
    }

    /// Press a key or combination through the session's held-key coordinator,
    /// modifiers first, as [`Keyboard::press`](crate::Keyboard::press) does.
    ///
    /// An unknown key name, or two non-modifier keys, fails with
    /// `invalid_argument` before any input is sent.
    pub async fn press_key(&self, key: &str) -> Result<()> {
        crate::keyboard::validate_key_combo(key)?;
        coordinated_key_press(self.session, key, Some(profile::key_hold())).await
    }

    /// Scroll the page by about `delta_y` pixels (positive = down, negative =
    /// up) in whole wheel notches of the claimed platform's size (120px on
    /// Linux, 100 on Windows, 40 on macOS), so the page scrolls by the
    /// nearest whole number of notches, at least one. Wheel events land at the
    /// current pointer, or the viewport centre when no pointer position is
    /// known yet.
    ///
    /// Chrome takes a notch over a focused number field as a step of its value
    /// and scrolls nothing, so the pointer first moves beside such a field, or
    /// another control that counts with the wheel. If it fills the viewport,
    /// the wheel stays still. A field in a cross-site iframe is not seen.
    pub async fn scroll(&self, delta_y: f64) -> Result<()> {
        let (notch, holds_button) = {
            let state = self.session.held_input().lock().await;
            (state.wheel_notch(), state.mouse_button_mask() != 0)
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small, non-negative notch count"
        )]
        let notches = (delta_y.abs() / notch).round().max(1.0) as usize;
        let (mut x, mut y) = self.pointer_point(scroll_origin).await;
        // A move with a button down would drag. Without an answer the wheel
        // turns where it is.
        if !holds_button {
            match wheel_place(self.session, (x, y), delta_y > 0.0).await {
                Ok(WheelPlace::At(at)) => {
                    self.move_to(at.0, at.1).await?;
                    (x, y) = at;
                }
                Ok(WheelPlace::Nowhere) => return Ok(()),
                Ok(WheelPlace::Here) | Err(_) => {}
            }
        }
        for i in 0..notches {
            if i > 0 {
                profile::wheel_gap().await;
            }
            coordinated_mouse_wheel(self.session, x, y, 0.0, notch.copysign(delta_y)).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer::{self, send_json};
    use crate::cdp::Connection;
    use futures_util::StreamExt;
    use serde_json::{json, Value};

    // Regression: wheel events landed at random coordinates regardless of
    // pointer or viewport.
    #[test]
    fn test_scrolls_start_at_the_known_pointer() {
        assert_eq!(scroll_origin(Some((5.0, 6.0)), (800.0, 600.0)), (5.0, 6.0));
        assert_eq!(scroll_origin(None, (640.0, 360.0)), (320.0, 180.0));
    }

    /// Every command of `drag_by` from one seed, the guard answering `named`.
    async fn drag_commands(session_id: &str, named: bool) -> Vec<Value> {
        let timeout = Duration::from_secs(600);
        let (transport, mut peer) = test_peer::connect(None, timeout, true).await;
        let connection = Connection::new(transport);
        let mut seen = Vec::new();
        let answer = async {
            while let Some(Ok(message)) = peer.next().await {
                let Ok(command) = serde_json::from_str::<Value>(message.to_text().unwrap()) else {
                    continue;
                };
                let result = match command["method"].as_str().unwrap() {
                    "Target.attachToTarget" => json!({ "sessionId": session_id }),
                    "Page.createIsolatedWorld" => json!({"executionContextId":1}),
                    "Runtime.evaluate" => json!({"result":{"type":"number","value":1}}),
                    "Runtime.callFunctionOn" => {
                        json!({"result":{"type":"boolean","value":named}})
                    }
                    _ => json!({}),
                };
                let id = command["id"].clone();
                seen.push(command);
                send_json(&mut peer, json!({"id":id,"result":result})).await;
            }
        };
        let drag = async {
            let session = connection.attach_to_target("page").await.unwrap();
            // Its token is random too: draw it before the seed.
            crate::action::open_top_world(&session).await.unwrap();
            let human = Human {
                session: &session,
                speed: HumanSpeed::Fast,
                pending_releases: Mutex::new(Vec::new()),
                cleanup_wait: tokio::sync::Mutex::new(()),
            };
            human.move_to(20.0, 100.0).await.unwrap();
            fastrand::seed(7);
            human.drag_by(100.0, 100.0, 200.0).await.unwrap();
        };
        tokio::select! {
            () = answer => panic!("connection closed"),
            () = drag => {}
        }
        seen
    }

    // CAPTCHA solvers depend on the path; what the moves name must not touch it.
    #[tokio::test]
    async fn drag_by_asks_once_and_keeps_its_path_whatever_the_answer() {
        let mut paths = Vec::new();
        for (session, named) in [("drag-named", true), ("drag-unnamed", false)] {
            let seen = drag_commands(session, named).await;
            let asked = |method: &str| seen.iter().filter(|c| c["method"] == method).count();
            assert_eq!(asked("Runtime.callFunctionOn"), 1);
            let mouse: Vec<&Value> = seen
                .iter()
                .filter(|c| c["method"] == "Input.dispatchMouseEvent")
                .map(|c| &c["params"])
                .collect();
            let held = mouse
                .iter()
                .filter(|e| e["type"] == "mouseMoved" && e["buttons"] == 1);
            let button = if named { json!("left") } else { Value::Null };
            assert!(held.clone().count() > 5);
            assert!(held.clone().all(|e| e["button"] == button));
            let hover = mouse
                .iter()
                .filter(|e| e["type"] == "mouseMoved" && e["buttons"] == 0);
            assert!(hover.clone().count() > 0);
            assert!(hover.clone().all(|e| e["button"].is_null()));
            // From the press on: the approach before it runs on the clock.
            let press = mouse.iter().position(|e| e["type"] == "mousePressed");
            let path: Vec<String> = mouse[press.unwrap()..]
                .iter()
                .map(|e| format!("{} {} {}", e["type"], e["x"], e["y"]))
                .collect();
            paths.push(path);
        }
        assert_eq!(paths[0], paths[1]);
    }
}
