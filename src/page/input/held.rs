//! Held key and mouse-button state shared by every input path on a target.

use std::collections::HashMap;

use super::MouseButton;
use crate::keyboard::{key_to_codes, modifier_bit, parse_key_combo};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct HeldKeyId {
    modifiers: i32,
    key: String,
}

#[derive(Debug, Clone)]
pub(super) struct HeldKey {
    pub(super) combo_modifiers: i32,
    pub(super) key: String,
    pub(super) code: String,
    pub(super) virtual_key_code: Option<i32>,
    pub(super) modifier_bit: i32,
}

#[derive(Default)]
pub(crate) struct HeldInputState {
    pub(super) mouse_buttons: HashMap<MouseButton, (f64, f64)>,
    pub(super) keys: HashMap<HeldKeyId, HeldKey>,
    /// Where the last mouse event was dispatched, so human paths start at the
    /// real pointer position instead of jumping in from nowhere.
    pub(super) pointer: Option<(f64, f64)>,
    /// Where an HTML drag started whose source has not been seen to end it.
    /// Until Chrome tells the source page, it ignores the mouse.
    pub(super) html_drag: Option<(f64, f64)>,
    /// Whether moves name the held left button, once the first one has asked.
    pub(super) left_named: Option<bool>,
    /// Pixels per wheel notch for the platform this target claims.
    wheel_notch: Option<f64>,
}

impl HeldInputState {
    /// Last dispatched pointer position, if any mouse event was sent.
    pub(crate) fn pointer(&self) -> Option<(f64, f64)> {
        self.pointer
    }

    /// Pixels per wheel notch: the claimed platform's, or the host's.
    pub(crate) fn wheel_notch(&self) -> f64 {
        self.wheel_notch.unwrap_or_else(|| {
            crate::stealth::human::profile::wheel_notch(
                crate::stealth::fingerprint::native_platform(),
            )
        })
    }

    /// Scroll like the platform this target's identity claims.
    pub(crate) fn claim_platform(&mut self, platform: crate::stealth::fingerprint::Platform) {
        self.wheel_notch = Some(crate::stealth::human::profile::wheel_notch(platform));
    }
}

pub(super) fn held_key_from_combo(combo: &str) -> (HeldKeyId, HeldKey) {
    let (modifiers, key_name) = parse_key_combo(combo);
    let (key, code, virtual_key_code) = key_to_codes(key_name);
    let id = HeldKeyId {
        modifiers,
        key: key_name.to_ascii_lowercase(),
    };
    let held_key = HeldKey {
        combo_modifiers: modifiers,
        key: key.to_string(),
        code: code.to_string(),
        virtual_key_code,
        modifier_bit: modifier_bit(key_name).unwrap_or(0),
    };
    (id, held_key)
}

/// The held-key record of a typed character, so a cancelled keystroke is
/// released by cleanup like any held key.
pub(super) fn typed_key(down: &crate::cdp::InputDispatchKeyEventFull) -> (HeldKeyId, HeldKey) {
    let key = down.key.clone().unwrap_or_default();
    let id = HeldKeyId {
        modifiers: 0,
        key: format!("typed:{key}"),
    };
    let held_key = HeldKey {
        combo_modifiers: 0,
        key,
        code: down.code.clone().unwrap_or_default(),
        virtual_key_code: down.windows_virtual_key_code,
        modifier_bit: 0,
    };
    (id, held_key)
}

impl HeldInputState {
    pub(super) fn mouse_button_mask(&self) -> i32 {
        self.mouse_buttons
            .keys()
            .fold(0, |mask, button| mask | button.bit())
    }

    pub(super) fn active_key_modifiers(&self) -> i32 {
        self.keys
            .values()
            .fold(0, |modifiers, key| modifiers | key.modifier_bit)
    }

    pub(super) fn reserve_mouse_down(
        &mut self,
        button: MouseButton,
        position: (f64, f64),
    ) -> std::result::Result<i32, &'static str> {
        if self.mouse_buttons.contains_key(&button) {
            return Err("mouse button is already held");
        }
        // Retain this reservation before dispatch. If the future is cancelled
        // while CDP is in flight, release_all_inputs can still send its up.
        self.mouse_buttons.insert(button, position);
        if button == MouseButton::Left {
            self.left_named = None;
        }
        Ok(self.mouse_button_mask())
    }

    pub(super) fn mouse_up_mask(
        &self,
        button: MouseButton,
    ) -> std::result::Result<i32, &'static str> {
        if !self.mouse_buttons.contains_key(&button) {
            return Err("mouse button is not held");
        }
        Ok(self.mouse_button_mask() & !button.bit())
    }

    pub(super) fn forget_mouse_button(&mut self, button: MouseButton) {
        self.mouse_buttons.remove(&button);
    }

    pub(super) fn reserve_key_down(
        &mut self,
        id: HeldKeyId,
        key: HeldKey,
    ) -> std::result::Result<i32, &'static str> {
        if self.keys.contains_key(&id) {
            return Err("key is already held");
        }
        // As with mouse reservations, retain the key across cancellation so
        // the explicit async cleanup path can release it.
        self.keys.insert(id, key);
        Ok(self.active_key_modifiers())
    }

    pub(super) fn key_up_event(
        &self,
        id: &HeldKeyId,
    ) -> std::result::Result<(HeldKey, i32), &'static str> {
        let held_key = self.keys.get(id).cloned().ok_or("key is not held")?;
        // Read modifiers from the current held state rather than preserving
        // the key-down snapshot. The key being released contributes to its
        // own key-up event; subsequent releases observe its removal.
        let modifiers = self.active_key_modifiers() | held_key.combo_modifiers;
        Ok((held_key, modifiers))
    }

    pub(super) fn forget_key(&mut self, id: &HeldKeyId) {
        self.keys.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_reservation_is_included_in_its_dispatched_mask() {
        let mut state = HeldInputState::default();
        assert_eq!(
            state
                .reserve_mouse_down(MouseButton::Left, (10.0, 20.0))
                .unwrap(),
            1
        );
        // A concurrent transition observes Left before it is dispatched.
        assert_eq!(
            state
                .reserve_mouse_down(MouseButton::Right, (10.0, 20.0))
                .unwrap(),
            3
        );
        assert_eq!(state.mouse_up_mask(MouseButton::Right).unwrap(), 1);
        state.forget_mouse_button(MouseButton::Right);
        assert_eq!(state.mouse_button_mask(), 1);
        assert!(state
            .reserve_mouse_down(MouseButton::Left, (0.0, 0.0))
            .is_err());
    }

    #[test]
    fn failed_mouse_down_is_removed_after_dispatch_error() {
        let mut state = HeldInputState::default();
        state
            .reserve_mouse_down(MouseButton::Right, (0.0, 0.0))
            .unwrap();
        state.forget_mouse_button(MouseButton::Right);
        assert_eq!(state.mouse_button_mask(), 0);
        assert!(state.mouse_up_mask(MouseButton::Right).is_err());
    }

    #[test]
    fn held_modifier_is_applied_to_later_key_downs_and_removed_for_later_key_up() {
        let mut state = HeldInputState::default();
        let (ctrl_id, ctrl) = held_key_from_combo("Ctrl");
        assert_eq!(
            state.reserve_key_down(ctrl_id.clone(), ctrl).unwrap(),
            crate::cdp::modifiers::CTRL
        );

        let (a_id, a) = held_key_from_combo("A");
        assert_eq!(
            state.reserve_key_down(a_id.clone(), a).unwrap(),
            crate::cdp::modifiers::CTRL
        );
        assert_eq!(
            state.key_up_event(&ctrl_id).unwrap().1,
            crate::cdp::modifiers::CTRL
        );
        state.forget_key(&ctrl_id);
        assert_eq!(state.key_up_event(&a_id).unwrap().1, 0);
    }

    #[test]
    fn a_typed_character_is_held_apart_from_the_same_named_key() {
        let (down, _) = super::super::coordinated::char_key_events('a', 0);
        let (typed_id, typed) = typed_key(&down);
        let (named_id, named) = held_key_from_combo("a");
        assert_ne!(typed_id, named_id);
        let mut state = HeldInputState::default();
        state.reserve_key_down(typed_id.clone(), typed).unwrap();
        state.reserve_key_down(named_id, named).unwrap();
        let (released, modifiers) = state.key_up_event(&typed_id).unwrap();
        assert_eq!((released.code.as_str(), modifiers), ("KeyA", 0));
    }

    #[test]
    fn key_identity_is_case_insensitive_but_keeps_combo_modifiers() {
        let (lower, _) = held_key_from_combo("ctrl+a");
        let (upper, _) = held_key_from_combo("Ctrl+A");
        let (without_modifier, _) = held_key_from_combo("A");
        assert_eq!(lower, upper);
        assert_ne!(lower, without_modifier);
    }
}
