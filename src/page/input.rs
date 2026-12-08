mod action;
mod coordinated;
mod drag;
mod held;
pub(crate) use action::ActionInput;
pub(crate) use coordinated::{
    coordinated_key_down, coordinated_key_up, coordinated_mouse_down, coordinated_mouse_move,
    coordinated_mouse_up, coordinated_mouse_wheel, coordinated_type_char, held_mouse_down,
    held_mouse_move, held_mouse_up, Sink,
};
use coordinated::{key_event, mouse_event, release_held, type_char};
pub(crate) use drag::DragInput;
use held::held_key_from_combo;
pub(crate) use held::HeldInputState;

use super::{MouseButton, Page};
use crate::action::ActionCall;
use crate::cdp::{MouseButton as CdpMouseButton, MouseEventType, Session};
use crate::error::Result;
use crate::stealth::Human;

/// Brief pause between micro-interactions (e.g. focus→type, `select_all→delete`).
const INTERACTION_DELAY: std::time::Duration = std::time::Duration::from_millis(50);

impl MouseButton {
    fn cdp(self) -> CdpMouseButton {
        match self {
            Self::Left => CdpMouseButton::Left,
            Self::Middle => CdpMouseButton::Middle,
            Self::Right => CdpMouseButton::Right,
            Self::Back => CdpMouseButton::Back,
            Self::Forward => CdpMouseButton::Forward,
        }
    }

    fn bit(self) -> i32 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
            Self::Back => 8,
            Self::Forward => 16,
        }
    }
}
/// Raw mouse input at viewport coordinates: what [`Page::mouse`] returns.
///
/// These are primitives: they verify nothing and are not serialized with
/// actions beyond the shared held-input coordinator. Prefer locator actions.
#[derive(Clone, Copy)]
pub struct Mouse<'a> {
    session: &'a Session,
}

impl Mouse<'_> {
    /// Click at viewport coordinates with the primary button.
    pub async fn click(self, x: f64, y: f64) -> Result<()> {
        self.down(x, y, MouseButton::Left).await?;
        tokio::time::sleep(INTERACTION_DELAY).await;
        self.up(x, y, MouseButton::Left).await
    }

    /// Press and hold `button` at viewport coordinates.
    ///
    /// The press remains held until [`Mouse::up`] or
    /// [`Page::release_all_inputs`]. If this future is cancelled while CDP is
    /// in flight, its reservation is retained for `release_all_inputs`.
    /// Pressing a button that is already held returns an
    /// [`ErrorCode::InputState`](crate::ErrorCode::InputState) error.
    pub async fn down(self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        coordinated_mouse_down(self.session, x, y, button).await
    }

    /// Move the pointer to viewport coordinates, preserving held buttons.
    pub async fn move_to(self, x: f64, y: f64) -> Result<()> {
        coordinated_mouse_move(self.session, x, y).await
    }

    /// Release a held mouse button at viewport coordinates.
    ///
    /// Local held state is cleared even if CDP rejects the release, so it
    /// cannot remain permanently tracked after a transport error.
    pub async fn up(self, x: f64, y: f64, button: MouseButton) -> Result<()> {
        coordinated_mouse_up(self.session, x, y, button).await
    }
}

/// Raw key input that can hold keys across calls: what [`Page::keyboard`]
/// returns. For one key press, use [`Page::press_key`].
#[derive(Clone, Copy)]
pub struct Keyboard<'a> {
    session: &'a Session,
}

impl Keyboard<'_> {
    /// Press and hold a key, optionally including modifiers in `key`.
    ///
    /// For example, `down("Ctrl+A")` dispatches `A` with the Control
    /// modifier. To hold a modifier across calls, use `down("Ctrl")`,
    /// then `down("A")`. Printable key-downs can insert text; key-up and
    /// cleanup never insert text. A literal `"A"` means uppercase, while `"a"`
    /// means lowercase unless Shift is held. An unknown key name fails with
    /// `invalid_argument` before anything is sent; holding a key that is
    /// already held returns an [`ErrorCode::InputState`](crate::ErrorCode::InputState) error.
    pub async fn down(self, key: &str) -> Result<()> {
        crate::keyboard::validate_key_combo(key)?;
        coordinated_key_down(self.session, key).await
    }

    /// Press and release `key` (`down` then `up`) as a raw primitive that,
    /// unlike [`Page::press_key`], runs while other keys or buttons are held,
    /// so held modifiers apply. It verifies nothing and returns no receipt.
    pub async fn press(self, key: &str) -> Result<()> {
        self.down(key).await?;
        self.up(key).await
    }

    /// Release a key held with [`Keyboard::down`].
    ///
    /// Local held state is cleared even if CDP rejects the release.
    pub async fn up(self, key: &str) -> Result<()> {
        crate::keyboard::validate_key_combo(key)?;
        coordinated_key_up(self.session, key).await
    }
}

impl Page {
    /// Raw mouse input at viewport coordinates, sharing this page's
    /// held-input coordinator.
    pub fn mouse(&self) -> Mouse<'_> {
        Mouse {
            session: &self.session,
        }
    }

    /// Raw key input that can hold keys across calls, sharing this page's
    /// held-input coordinator.
    pub fn keyboard(&self) -> Keyboard<'_> {
        Keyboard {
            session: &self.session,
        }
    }

    /// Release every held key and mouse button.
    ///
    /// This is the async cleanup path for interrupted drag/key operations.
    /// Call it before closing a tab or browser; Rust `Drop` cannot reliably
    /// send asynchronous CDP releases. If this future is cancelled, unhandled
    /// inputs remain recorded so a later call can retry their releases.
    pub async fn release_all_inputs(&self) -> Result<()> {
        let mut state = self.session.held_input().lock().await;
        // Inputs are removed only after their release command completes. A
        // cancelled cleanup therefore retains the remaining inputs for retry.
        release_held(&self.session, &mut state, Sink::Direct, true).await?;
        self.session
            .action_state()
            .cleanup_failed
            .store(false, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Type text into the focused editable element; to focus a target first,
    /// use [`Locator::type_text`](crate::Locator::type_text). Awaiting proves
    /// dispatch only; see [`ActionCall`].
    pub fn type_text(&self, text: impl Into<String>) -> ActionCall {
        ActionCall::new(self, crate::Action::insert_text(text))
    }

    /// Get a Human helper for human-like interactions.
    ///
    /// Its pointer actions share this Page's held-input coordinator.
    pub fn human(&self) -> Human<'_> {
        Human::new(&self.session)
    }

    /// Press a key with optional modifiers (e.g., "Enter", "Ctrl+A",
    /// "Cmd+Shift+S"). `ControlOrMeta` is Cmd on macOS and Ctrl elsewhere, so
    /// `ControlOrMeta+A` selects all, `+C` copies and `+V` pastes on any platform.
    ///
    /// Printable keys retain their case and carry text on key-down, so Chrome
    /// generates native editing events unless the page cancels the default action.
    /// Shift uses US-keyboard ASCII mappings; other single Unicode characters are
    /// sent literally. Control, Alt and Meta suppress text. An unknown key name
    /// (`"Entr"`) fails with `invalid_argument` before anything is sent. For
    /// complete strings or composed text, use [`Page::type_text`] rather than a
    /// key combination. Like every action it is refused while input is held;
    /// to press a key with modifiers held by [`Keyboard::down`], use
    /// [`Keyboard::press`]. Awaiting proves dispatch only; see [`ActionCall`].
    pub fn press_key(&self, key: impl Into<String>) -> ActionCall {
        ActionCall::new(self, crate::Action::press_key(key))
    }
}
