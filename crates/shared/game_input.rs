//! Translate winit's physical keyboard positions into engine game controls.

use engine_core::{InputState, Key};
use winit::keyboard::KeyCode;

// More than one physical position can represent the same engine key.
const ALIASES: &[(KeyCode, KeyCode, Key)] = &[
    (KeyCode::Digit0, KeyCode::Numpad0, Key::Digit0),
    (KeyCode::Digit1, KeyCode::Numpad1, Key::Digit1),
    (KeyCode::Digit2, KeyCode::Numpad2, Key::Digit2),
    (KeyCode::Digit3, KeyCode::Numpad3, Key::Digit3),
    (KeyCode::Digit4, KeyCode::Numpad4, Key::Digit4),
    (KeyCode::Digit5, KeyCode::Numpad5, Key::Digit5),
    (KeyCode::Digit6, KeyCode::Numpad6, Key::Digit6),
    (KeyCode::Digit7, KeyCode::Numpad7, Key::Digit7),
    (KeyCode::Digit8, KeyCode::Numpad8, Key::Digit8),
    (KeyCode::Digit9, KeyCode::Numpad9, Key::Digit9),
    (KeyCode::ShiftLeft, KeyCode::ShiftRight, Key::Shift),
    (KeyCode::ControlLeft, KeyCode::ControlRight, Key::Ctrl),
    (KeyCode::Enter, KeyCode::NumpadEnter, Key::Enter),
];

fn alias(code: KeyCode) -> Option<(KeyCode, Key)> {
    ALIASES.iter().find_map(|&(first, second, key)| {
        if code == first {
            Some((second, key))
        } else if code == second {
            Some((first, key))
        } else {
            None
        }
    })
}

/// Call after updating physical key state so releasing one side of a
/// collapsed modifier, digit, or Enter does not release the logical key
/// while its physical alias is still held.
pub(crate) fn alias_still_down(released: KeyCode, physical: &InputState<KeyCode>) -> bool {
    alias(released).is_some_and(|(other, _)| physical.is_down(other))
}

pub(crate) fn map_key(code: KeyCode) -> Option<Key> {
    Some(match code {
        KeyCode::KeyA => Key::A,
        KeyCode::KeyB => Key::B,
        KeyCode::KeyC => Key::C,
        KeyCode::KeyD => Key::D,
        KeyCode::KeyE => Key::E,
        KeyCode::KeyF => Key::F,
        KeyCode::KeyG => Key::G,
        KeyCode::KeyH => Key::H,
        KeyCode::KeyI => Key::I,
        KeyCode::KeyJ => Key::J,
        KeyCode::KeyK => Key::K,
        KeyCode::KeyL => Key::L,
        KeyCode::KeyM => Key::M,
        KeyCode::KeyN => Key::N,
        KeyCode::KeyO => Key::O,
        KeyCode::KeyP => Key::P,
        KeyCode::KeyQ => Key::Q,
        KeyCode::KeyR => Key::R,
        KeyCode::KeyS => Key::S,
        KeyCode::KeyT => Key::T,
        KeyCode::KeyU => Key::U,
        KeyCode::KeyV => Key::V,
        KeyCode::KeyW => Key::W,
        KeyCode::KeyX => Key::X,
        KeyCode::KeyY => Key::Y,
        KeyCode::KeyZ => Key::Z,
        KeyCode::ArrowUp => Key::ArrowUp,
        KeyCode::ArrowDown => Key::ArrowDown,
        KeyCode::ArrowLeft => Key::ArrowLeft,
        KeyCode::ArrowRight => Key::ArrowRight,
        KeyCode::Space => Key::Space,
        KeyCode::Escape => Key::Escape,
        KeyCode::F5 => Key::F5,
        KeyCode::F9 => Key::F9,
        _ => return alias(code).map(|(_, key)| key),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_keycodes_collapse_to_platform_neutral_controls() {
        for (physical, game) in [
            (KeyCode::KeyW, Key::W),
            (KeyCode::KeyZ, Key::Z),
            (KeyCode::Digit3, Key::Digit3),
            (KeyCode::Numpad3, Key::Digit3),
            (KeyCode::ArrowUp, Key::ArrowUp),
            (KeyCode::ArrowRight, Key::ArrowRight),
            (KeyCode::Space, Key::Space),
            (KeyCode::ShiftLeft, Key::Shift),
            (KeyCode::ShiftRight, Key::Shift),
            (KeyCode::ControlLeft, Key::Ctrl),
            (KeyCode::ControlRight, Key::Ctrl),
            (KeyCode::Escape, Key::Escape),
            (KeyCode::F5, Key::F5),
            (KeyCode::F9, Key::F9),
            (KeyCode::Enter, Key::Enter),
            (KeyCode::NumpadEnter, Key::Enter),
        ] {
            assert_eq!(map_key(physical), Some(game));
        }
        assert_eq!(map_key(KeyCode::Fn), None);
        assert_eq!(map_key(KeyCode::AltLeft), None);
    }

    #[test]
    fn a_logical_key_stays_held_until_both_physical_aliases_are_up() {
        let mut physical = InputState::default();
        for &(first, second, key) in ALIASES {
            assert_eq!(map_key(first), Some(key));
            assert_eq!(map_key(second), Some(key));
            for (released, other) in [(first, second), (second, first)] {
                physical.press(released);
                physical.press(other);
                physical.release(released);
                assert!(alias_still_down(released, &physical));
                assert!(!alias_still_down(KeyCode::KeyA, &physical));
                physical.release(other);
                assert!(!alias_still_down(other, &physical));
            }
        }
    }
}
