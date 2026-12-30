//! Turns at the front of a window, for tabs that share one.
//!
//! A hidden tab renders no frames and holds pointer moves back, so an action
//! on one first shows it, which hides the tab in front. Tabs acting at once
//! would hide one another over and over, none keeping the front long enough
//! to act. So each keeps its window's front for one attempt, in order.

use crate::util::{spawn_detached, LockExt};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::sync::{oneshot, RwLock};

/// How long a tab may keep the others waiting. A human click takes about a
/// second; long typing, or a click held up by the dialog it opened, goes on
/// without the turn.
const LONGEST_TURN: Duration = Duration::from_secs(3);

/// One window's queue: a tab that acts has it alone, tabs that open share it.
pub(super) type Window = Arc<RwLock<()>>;

/// The windows tabs have taken turns in, kept by those tabs.
#[derive(Default)]
pub(super) struct Windows {
    queues: Mutex<HashMap<i64, Weak<RwLock<()>>>>,
    /// Tabs eoka opened without a window of their own.
    shared_tabs: AtomicUsize,
    pub(super) last_picture: Arc<super::connection::LastPicture>,
}

impl Windows {
    /// Whether tabs may share a window: an open one had to be shown before,
    /// or eoka opened several without a window of their own.
    pub(super) fn contended(&self) -> bool {
        self.shared_tabs.load(Ordering::Relaxed) > 1 || !self.known().is_empty()
    }

    fn known(&self) -> Vec<Window> {
        let windows = self.queues.lock_unpoisoned();
        let mut known: Vec<_> = windows
            .iter()
            .filter_map(|(id, window)| Some((*id, window.upgrade()?)))
            .collect();
        known.sort_unstable_by_key(|(id, _)| *id);
        known.into_iter().map(|(_, window)| window).collect()
    }

    /// The front of every window with a queue, for a tab about to open in
    /// one of them: it comes up in front, and would hide the tab that acts.
    /// Tabs that open at once share it.
    pub(super) async fn turns_to_open_a_tab(&self) -> Vec<WindowTurn> {
        self.shared_tabs.fetch_add(1, Ordering::Relaxed);
        // One by one, in one order, so that two tabs that open never wait
        // for each other.
        let mut turns = Vec::new();
        for window in self.known() {
            turns.push(WindowTurn::keep(window.read_owned().await));
        }
        turns
    }

    pub(super) fn window(&self, id: i64) -> Window {
        let mut windows = self.queues.lock_unpoisoned();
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
    done: oneshot::Sender<()>,
}

impl WindowTurn {
    pub(super) async fn take(window: Window) -> Self {
        Self::keep(window.write_owned().await)
    }

    /// Whether it ended because it took too long: another tab may be in front.
    pub(crate) fn is_over(&self) -> bool {
        self.done.is_closed()
    }

    fn keep(turn: impl Send + 'static) -> Self {
        let (done, dropped) = oneshot::channel::<()>();
        spawn_detached(async move {
            let _ = tokio::time::timeout(LONGEST_TURN, dropped).await;
            drop(turn);
        });
        Self { done }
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

        assert!(!second.is_over());
        let _third = WindowTurn::take(windows.window(1)).await;
        assert_eq!(started.elapsed(), LONGEST_TURN);
        assert!(second.is_over(), "its tab has to queue again");
        drop((second, window));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_tab_waits_for_the_tab_that_acts() {
        let windows = Windows::default();
        assert!(windows.turns_to_open_a_tab().await.is_empty());
        assert!(!windows.contended(), "a lone tab takes no turns");
        assert!(windows.turns_to_open_a_tab().await.is_empty());
        assert!(windows.contended(), "two tabs may hide each other");

        let window = windows.window(1);
        let acting = WindowTurn::take(Arc::clone(&window)).await;
        let mut opening = std::pin::pin!(windows.turns_to_open_a_tab());
        let waited = tokio::time::timeout(Duration::from_secs(1), &mut opening).await;
        assert!(waited.is_err());
        drop(acting);
        assert_eq!(opening.await.len(), 1);
    }

    #[test]
    fn a_window_is_forgotten_with_its_last_tab() {
        let windows = Windows::default();
        drop(windows.window(1));
        assert!(!windows.contended());
        let _kept = windows.window(2);
        assert_eq!(windows.queues.lock_unpoisoned().len(), 1);
    }
}
