//! Turns at the front of a window, for tabs that share one.
//!
//! A hidden tab renders no frames and holds pointer moves back, so an action
//! on one first shows it, which hides the tab in front. Tabs acting at once
//! would hide one another over and over, none keeping the front long enough
//! to act. So each keeps its window's front for one attempt, in order.

use crate::util::{spawn_detached, LockExt};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{oneshot, Mutex as AsyncMutex};

/// How long a tab may keep the others waiting. A human click takes about a
/// second; long typing, or a click held up by the dialog it opened, goes on
/// without the turn.
const LONGEST_TURN: Duration = Duration::from_secs(3);

/// One window's queue.
pub(super) type Window = Arc<AsyncMutex<()>>;

/// The windows tabs have taken turns in, kept by those tabs.
#[derive(Default)]
pub(super) struct Windows(Mutex<HashMap<i64, Weak<AsyncMutex<()>>>>);

impl Windows {
    /// Whether an open tab ever had to be shown.
    pub(super) fn contended(&self) -> bool {
        self.0
            .lock_unpoisoned()
            .values()
            .any(|window| window.strong_count() > 0)
    }

    pub(super) fn window(&self, id: i64) -> Window {
        let mut windows = self.0.lock_unpoisoned();
        if let Some(window) = windows.get(&id).and_then(Weak::upgrade) {
            return window;
        }
        windows.retain(|_, window| window.strong_count() > 0);
        let window = Window::default();
        windows.insert(id, Arc::downgrade(&window));
        window
    }
}

/// The front of a window, until dropped or for [`LONGEST_TURN`].
#[derive(Debug)]
pub(crate) struct WindowTurn {
    _done: oneshot::Sender<()>,
}

impl WindowTurn {
    pub(super) async fn take(window: Window) -> Self {
        let turn = window.lock_owned().await;
        let (done, dropped) = oneshot::channel::<()>();
        spawn_detached(async move {
            let _ = tokio::time::timeout(LONGEST_TURN, dropped).await;
            drop(turn);
        });
        Self { _done: done }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn turns_go_in_order_and_end_when_dropped_or_too_long() {
        let windows = Windows::default();
        assert!(!windows.contended());
        let window = windows.window(1);
        assert!(windows.contended());
        let first = WindowTurn::take(windows.window(1)).await;
        let started = tokio::time::Instant::now();
        let other = WindowTurn::take(windows.window(2)).await;
        assert_eq!(started.elapsed(), Duration::ZERO, "another window is free");
        drop(other);

        let second = tokio::spawn(WindowTurn::take(windows.window(1)));
        tokio::task::yield_now().await;
        assert!(!second.is_finished());
        drop(first);
        let second = second.await.unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);

        let _third = WindowTurn::take(windows.window(1)).await;
        assert_eq!(started.elapsed(), LONGEST_TURN);
        drop((second, window));
    }

    #[test]
    fn a_window_is_forgotten_with_its_last_tab() {
        let windows = Windows::default();
        drop(windows.window(1));
        assert!(!windows.contended());
        let _kept = windows.window(2);
        assert_eq!(windows.0.lock_unpoisoned().len(), 1);
    }
}
