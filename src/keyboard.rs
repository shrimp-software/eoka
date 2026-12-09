//! Keyboard key parsing
//!
//! Combo parsing and key-to-code lookup used by `Action::PressKey`.

/// The CDP modifier bit a modifier key name stands for (case-insensitive).
pub(crate) fn modifier_bit(name: &str) -> Option<i32> {
    use crate::cdp::types::modifiers;
    // Cmd on macOS, Ctrl elsewhere: the platform's shortcut modifier.
    let shortcut = if cfg!(target_os = "macos") {
        modifiers::META
    } else {
        modifiers::CTRL
    };
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(modifiers::CTRL),
        "alt" | "option" => Some(modifiers::ALT),
        "shift" => Some(modifiers::SHIFT),
        "cmd" | "meta" | "command" => Some(modifiers::META),
        "controlormeta" => Some(shortcut),
        _ => None,
    }
}

/// Refuse a key combination that names an unknown key, or more than one
/// non-modifier key, before anything is dispatched. A key is a modifier, a
/// named key such as `Enter` or `F5`, or one Unicode character.
pub(crate) fn validate_key_combo(combo: &str) -> crate::Result<()> {
    let invalid = |why: String| {
        Err(crate::Error::invalid_argument(format!(
            "invalid key {combo:?}: {why}"
        )))
    };
    if combo.is_empty() {
        return invalid("empty".into());
    }
    let keys: Vec<&str> = combo
        .split('+')
        .filter(|part| !part.is_empty() && modifier_bit(part).is_none())
        .collect();
    if keys.len() > 1 {
        return invalid(format!("combines {} non-modifier keys", keys.len()));
    }
    let (_, key) = parse_key_combo(combo);
    if modifier_bit(key).is_some() || key.chars().count() == 1 || named_key(key).is_some() {
        return Ok(());
    }
    invalid(format!(
        "{key:?} is not a key name; use a single character or a name such as \
         Enter, Tab, Escape, Backspace, Delete, ArrowUp, Home, PageDown, F1-F12"
    ))
}

pub(crate) fn parse_key_combo(combo: &str) -> (i32, &str) {
    let mut mods = 0;
    let mut key = combo;
    for part in combo.split('+') {
        match modifier_bit(part) {
            Some(bit) => mods |= bit,
            None => key = part,
        }
    }
    if key.is_empty() {
        key = "+";
    }
    (mods, key)
}

const PRINTABLE_KEYS: &[(&str, &str, &str, i32)] = &[
    ("0", ")", "Digit0", 48),
    ("1", "!", "Digit1", 49),
    ("2", "@", "Digit2", 50),
    ("3", "#", "Digit3", 51),
    ("4", "$", "Digit4", 52),
    ("5", "%", "Digit5", 53),
    ("6", "^", "Digit6", 54),
    ("7", "&", "Digit7", 55),
    ("8", "*", "Digit8", 56),
    ("9", "(", "Digit9", 57),
    (";", ":", "Semicolon", 186),
    ("=", "+", "Equal", 187),
    (",", "<", "Comma", 188),
    ("-", "_", "Minus", 189),
    (".", ">", "Period", 190),
    ("/", "?", "Slash", 191),
    ("`", "~", "Backquote", 192),
    ("[", "{", "BracketLeft", 219),
    ("\\", "|", "Backslash", 220),
    ("]", "}", "BracketRight", 221),
    ("'", "\"", "Quote", 222),
    (" ", " ", "Space", 32),
];

pub(crate) fn key_for_modifiers(key: &str, modifiers: i32) -> String {
    if modifiers & crate::cdp::modifiers::SHIFT == 0 {
        return key.to_owned();
    }
    if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() {
        return key.to_ascii_uppercase();
    }
    PRINTABLE_KEYS
        .iter()
        .find(|(base, _, _, _)| *base == key)
        .map_or(key, |(_, shifted, _, _)| *shifted)
        .to_owned()
}

/// US-layout `code`, virtual key and Shift state for typing one character.
/// Characters without a US key get an empty code and key 0; Chrome still
/// inserts their text.
pub(crate) fn char_key(ch: char) -> (String, i32, bool) {
    let mut buffer = [0; 4];
    let key = if ch == '\n' {
        "Enter"
    } else {
        ch.encode_utf8(&mut buffer)
    };
    let (_, code, virtual_key) = key_to_codes(key);
    let shift = ch.is_ascii_uppercase()
        || PRINTABLE_KEYS
            .iter()
            .any(|(base, shifted, _, _)| *shifted == key && base != shifted);
    (code.to_owned(), virtual_key.unwrap_or(0), shift)
}

pub(crate) fn key_text(key: &str) -> Option<&str> {
    if key == "Enter" {
        return Some("\r");
    }
    let mut chars = key.chars();
    let ch = chars.next()?;
    (!ch.is_control() && chars.next().is_none()).then_some(key)
}

/// The DOM key, code and virtual key code of a named key (case-insensitive).
fn named_key(key: &str) -> Option<(&'static str, &'static str, i32)> {
    let lower = key.to_lowercase();
    let lower = match lower.as_str() {
        "controlormeta" if cfg!(target_os = "macos") => "meta",
        "controlormeta" => "control",
        other => other,
    };
    KEYS.iter()
        .find(|(name, _, _, _)| *name == lower)
        .map(|(_, key, code, vk)| (*key, *code, *vk))
}

pub(crate) fn key_to_codes(key: &str) -> (&str, &str, Option<i32>) {
    if let Some((_, _, code, vk)) = PRINTABLE_KEYS
        .iter()
        .find(|(base, shifted, _, _)| *base == key || *shifted == key)
    {
        return (key, code, Some(*vk));
    }
    named_key(key).map_or(
        (key, if key.chars().count() == 1 { "" } else { key }, None),
        |(k, c, vk)| (if key.chars().count() == 1 { key } else { k }, c, Some(vk)),
    )
}

static KEYS: &[(&str, &str, &str, i32)] = &[
    ("insert", "Insert", "Insert", 45),
    ("capslock", "CapsLock", "CapsLock", 20),
    ("contextmenu", "ContextMenu", "ContextMenu", 93),
    ("pause", "Pause", "Pause", 19),
    ("numlock", "NumLock", "NumLock", 144),
    ("scrolllock", "ScrollLock", "ScrollLock", 145),
    ("printscreen", "PrintScreen", "PrintScreen", 44),
    ("ctrl", "Control", "ControlLeft", 17),
    ("control", "Control", "ControlLeft", 17),
    ("alt", "Alt", "AltLeft", 18),
    ("option", "Alt", "AltLeft", 18),
    ("shift", "Shift", "ShiftLeft", 16),
    ("cmd", "Meta", "MetaLeft", 91),
    ("meta", "Meta", "MetaLeft", 91),
    ("command", "Meta", "MetaLeft", 91),
    ("enter", "Enter", "Enter", 13),
    ("return", "Enter", "Enter", 13),
    ("tab", "Tab", "Tab", 9),
    ("escape", "Escape", "Escape", 27),
    ("esc", "Escape", "Escape", 27),
    ("backspace", "Backspace", "Backspace", 8),
    ("delete", "Delete", "Delete", 46),
    ("arrowup", "ArrowUp", "ArrowUp", 38),
    ("up", "ArrowUp", "ArrowUp", 38),
    ("arrowdown", "ArrowDown", "ArrowDown", 40),
    ("down", "ArrowDown", "ArrowDown", 40),
    ("arrowleft", "ArrowLeft", "ArrowLeft", 37),
    ("left", "ArrowLeft", "ArrowLeft", 37),
    ("arrowright", "ArrowRight", "ArrowRight", 39),
    ("right", "ArrowRight", "ArrowRight", 39),
    ("home", "Home", "Home", 36),
    ("end", "End", "End", 35),
    ("pageup", "PageUp", "PageUp", 33),
    ("pagedown", "PageDown", "PageDown", 34),
    ("space", " ", "Space", 32),
    ("a", "a", "KeyA", 65),
    ("b", "b", "KeyB", 66),
    ("c", "c", "KeyC", 67),
    ("d", "d", "KeyD", 68),
    ("e", "e", "KeyE", 69),
    ("f", "f", "KeyF", 70),
    ("g", "g", "KeyG", 71),
    ("h", "h", "KeyH", 72),
    ("i", "i", "KeyI", 73),
    ("j", "j", "KeyJ", 74),
    ("k", "k", "KeyK", 75),
    ("l", "l", "KeyL", 76),
    ("m", "m", "KeyM", 77),
    ("n", "n", "KeyN", 78),
    ("o", "o", "KeyO", 79),
    ("p", "p", "KeyP", 80),
    ("q", "q", "KeyQ", 81),
    ("r", "r", "KeyR", 82),
    ("s", "s", "KeyS", 83),
    ("t", "t", "KeyT", 84),
    ("u", "u", "KeyU", 85),
    ("v", "v", "KeyV", 86),
    ("w", "w", "KeyW", 87),
    ("x", "x", "KeyX", 88),
    ("y", "y", "KeyY", 89),
    ("z", "z", "KeyZ", 90),
    ("f1", "F1", "F1", 112),
    ("f2", "F2", "F2", 113),
    ("f3", "F3", "F3", 114),
    ("f4", "F4", "F4", 115),
    ("f5", "F5", "F5", 116),
    ("f6", "F6", "F6", 117),
    ("f7", "F7", "F7", 118),
    ("f8", "F8", "F8", 119),
    ("f9", "F9", "F9", 120),
    ("f10", "F10", "F10", 121),
    ("f11", "F11", "F11", 122),
    ("f12", "F12", "F12", 123),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_key_combo_simple() {
        let (mods, key) = parse_key_combo("Enter");
        assert_eq!(mods, 0);
        assert_eq!(key, "Enter");
    }

    #[test]
    fn test_parse_key_combo_ctrl() {
        use crate::cdp::types::modifiers;
        let (mods, key) = parse_key_combo("Ctrl+A");
        assert_eq!(mods, modifiers::CTRL);
        assert_eq!(key, "A");
    }

    #[test]
    fn test_parse_key_combo_cmd_shift() {
        use crate::cdp::types::modifiers;
        let (mods, key) = parse_key_combo("Cmd+Shift+S");
        assert_eq!(mods, modifiers::META | modifiers::SHIFT);
        assert_eq!(key, "S");
    }

    #[test]
    fn test_parse_key_combo_all_modifiers() {
        use crate::cdp::types::modifiers;
        let (mods, key) = parse_key_combo("Ctrl+Alt+Shift+Cmd+X");
        assert_eq!(
            mods,
            modifiers::CTRL | modifiers::ALT | modifiers::SHIFT | modifiers::META
        );
        assert_eq!(key, "X");
    }

    #[test]
    fn test_parse_key_combo_case_insensitive() {
        use crate::cdp::types::modifiers;
        let (mods, key) = parse_key_combo("ctrl+a");
        assert_eq!(mods, modifiers::CTRL);
        assert_eq!(key, "a");
    }

    #[test]
    fn test_key_to_codes_enter() {
        let (key, code, vk) = key_to_codes("Enter");
        assert_eq!(key, "Enter");
        assert_eq!(code, "Enter");
        assert_eq!(vk, Some(13));
    }

    #[test]
    fn test_key_to_codes_tab() {
        let (key, code, vk) = key_to_codes("Tab");
        assert_eq!(key, "Tab");
        assert_eq!(code, "Tab");
        assert_eq!(vk, Some(9));
    }

    #[test]
    fn test_key_to_codes_letter() {
        let (key, code, vk) = key_to_codes("a");
        assert_eq!(key, "a");
        assert_eq!(code, "KeyA");
        assert_eq!(vk, Some(65));
    }

    #[test]
    fn test_key_to_codes_arrow() {
        let (key, code, vk) = key_to_codes("ArrowDown");
        assert_eq!(key, "ArrowDown");
        assert_eq!(code, "ArrowDown");
        assert_eq!(vk, Some(40));
    }

    #[test]
    fn test_key_to_codes_case_insensitive() {
        let (key, code, vk) = key_to_codes("ESCAPE");
        assert_eq!(key, "Escape");
        assert_eq!(code, "Escape");
        assert_eq!(vk, Some(27));
    }

    #[test]
    fn test_key_to_codes_alias() {
        // "esc" should work as alias for "Escape"
        let (key, code, vk) = key_to_codes("esc");
        assert_eq!(key, "Escape");
        assert_eq!(code, "Escape");
        assert_eq!(vk, Some(27));

        // "up" should work as alias for "ArrowUp"
        let (key, code, vk) = key_to_codes("up");
        assert_eq!(key, "ArrowUp");
        assert_eq!(code, "ArrowUp");
        assert_eq!(vk, Some(38));
    }

    #[test]
    fn printable_layout_preserves_literals_and_maps_shift() {
        use crate::cdp::modifiers::SHIFT;
        for &(base, shifted, code, vk) in PRINTABLE_KEYS {
            assert_eq!(key_to_codes(base), (base, code, Some(vk)));
            assert_eq!(key_to_codes(shifted), (shifted, code, Some(vk)));
            assert_eq!(key_for_modifiers(base, SHIFT), shifted);
            assert_eq!(key_for_modifiers(shifted, SHIFT), shifted);
        }
        assert_eq!(key_to_codes("O"), ("O", "KeyO", Some(79)));
        assert_eq!(key_to_codes("Shift"), ("Shift", "ShiftLeft", Some(16)));
        assert_eq!(key_to_codes("Ctrl"), ("Control", "ControlLeft", Some(17)));
        for key in ["é", "😀"] {
            assert_eq!(key_to_codes(key), (key, "", None));
            assert_eq!(key_text(key), Some(key));
            assert_eq!(key_for_modifiers(key, SHIFT), key);
        }
        assert_eq!(key_text("some text"), None);
        assert_eq!(key_text("\u{0001}"), None);
    }

    #[test]
    fn char_key_maps_us_layout_characters() {
        assert_eq!(char_key('a'), ("KeyA".into(), 65, false));
        assert_eq!(char_key('A'), ("KeyA".into(), 65, true));
        assert_eq!(char_key('7'), ("Digit7".into(), 55, false));
        assert_eq!(char_key('@'), ("Digit2".into(), 50, true));
        assert_eq!(char_key(' '), ("Space".into(), 32, false));
        assert_eq!(char_key('?'), ("Slash".into(), 191, true));
        assert_eq!(char_key('\n'), ("Enter".into(), 13, false));
        assert_eq!(char_key('é'), (String::new(), 0, false));
    }

    #[test]
    fn key_combinations_are_validated_before_dispatch() {
        for valid in [
            "Enter",
            "enter",
            "Ctrl+A",
            "Cmd+Shift+S",
            "ControlOrMeta+V",
            "a",
            "+",
            "Shift++",
            "é",
            "F5",
            "Ctrl",
            "PageDown",
            "Esc",
        ] {
            assert!(validate_key_combo(valid).is_ok(), "{valid}");
        }
        for invalid in ["Entr", "Ctrl+Entr", "Ctrl+A+B", "", "SomeWeirdKey", "F13"] {
            let error = validate_key_combo(invalid).unwrap_err();
            assert_eq!(error.code(), crate::ErrorCode::InvalidArgument, "{invalid}");
        }
        let (mods, _) = parse_key_combo("ControlOrMeta+A");
        assert_ne!(mods, 0);
    }

    #[test]
    fn test_key_to_codes_unknown() {
        // Unknown keys should pass through
        let (key, code, vk) = key_to_codes("SomeWeirdKey");
        assert_eq!(key, "SomeWeirdKey");
        assert_eq!(code, "SomeWeirdKey");
        assert_eq!(vk, None);
    }

    #[test]
    fn test_parse_key_combo_literal_plus() {
        // A lone "+" is a literal key, not a separator artifact.
        let (mods, key) = parse_key_combo("+");
        assert_eq!(mods, 0);
        assert_eq!(key, "+");
    }

    #[test]
    fn test_parse_key_combo_shift_plus() {
        // "Shift++" is SHIFT modifier plus the literal "+" key.
        use crate::cdp::types::modifiers;
        let (mods, key) = parse_key_combo("Shift++");
        assert_eq!(mods, modifiers::SHIFT);
        assert_eq!(key, "+");
    }
}
