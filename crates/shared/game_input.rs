//! Translate winit's physical keyboard positions into engine game controls.

use engine_core::{InputState, Key, MouseButton};
use winit::{
    event,
    keyboard::KeyCode,
    window::{CursorGrabMode, Window},
};

pub(crate) fn map_mouse(button: event::MouseButton) -> MouseButton {
    match button {
        event::MouseButton::Left => MouseButton::Left,
        event::MouseButton::Right => MouseButton::Right,
        event::MouseButton::Middle => MouseButton::Middle,
        event::MouseButton::Back => MouseButton::Back,
        event::MouseButton::Forward => MouseButton::Forward,
        event::MouseButton::Other(index) => MouseButton::Other(index),
    }
}

/// Normalize wheel notches and trackpad pixel deltas to vertical wheel lines.
pub(crate) fn wheel_lines(delta: event::MouseScrollDelta, scale_factor: f64) -> f32 {
    match delta {
        event::MouseScrollDelta::LineDelta(_, lines) => lines,
        event::MouseScrollDelta::PixelDelta(position) => {
            // Match the editor camera's smooth-scroll conversion.
            (position.y / scale_factor / 40.0) as f32
        }
    }
}

#[derive(Default)]
pub(crate) struct GameCursor {
    captured: bool,
    grabbed: bool,
    warned: bool,
}

impl GameCursor {
    pub(crate) fn captured(&self) -> bool {
        self.captured
    }

    pub(crate) fn set(
        &mut self,
        window: &Window,
        capture: bool,
        keys: &mut InputState<KeyCode>,
        input: &mut InputState<Key>,
    ) {
        if !self.transition(capture, keys, input) {
            return;
        }
        if capture {
            match window.set_cursor_grab(CursorGrabMode::Locked) {
                Ok(()) => self.grabbed = true,
                Err(locked) => match window.set_cursor_grab(CursorGrabMode::Confined) {
                    Ok(()) => self.grabbed = true,
                    Err(confined) if !self.warned => {
                        self.warned = true;
                        tracing::warn!(%locked, %confined, "Game cursor grab not supported; using relative input while focused");
                    }
                    Err(_) => {}
                },
            }
        } else if std::mem::take(&mut self.grabbed)
            && let Err(error) = window.set_cursor_grab(CursorGrabMode::None)
        {
            tracing::warn!(%error, "Could not release the game cursor grab");
        }
        window.set_cursor_visible(!capture);
    }

    fn transition(
        &mut self,
        capture: bool,
        keys: &mut InputState<KeyCode>,
        input: &mut InputState<Key>,
    ) -> bool {
        if self.captured == capture {
            return false;
        }
        self.captured = capture;
        keys.reset();
        input.reset();
        true
    }
}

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
    (KeyCode::AltLeft, KeyCode::AltRight, Key::Alt),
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
        KeyCode::Tab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Insert => Key::Insert,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::F1 => Key::F1,
        KeyCode::F2 => Key::F2,
        KeyCode::F3 => Key::F3,
        KeyCode::F4 => Key::F4,
        KeyCode::F5 => Key::F5,
        KeyCode::F6 => Key::F6,
        KeyCode::F7 => Key::F7,
        KeyCode::F8 => Key::F8,
        KeyCode::F9 => Key::F9,
        KeyCode::F10 => Key::F10,
        KeyCode::F11 => Key::F11,
        KeyCode::F12 => Key::F12,
        KeyCode::Minus => Key::Minus,
        KeyCode::Equal => Key::Equal,
        KeyCode::BracketLeft => Key::BracketLeft,
        KeyCode::BracketRight => Key::BracketRight,
        KeyCode::Semicolon => Key::Semicolon,
        KeyCode::Quote => Key::Quote,
        KeyCode::Comma => Key::Comma,
        KeyCode::Period => Key::Period,
        KeyCode::Slash => Key::Slash,
        KeyCode::Backslash => Key::Backslash,
        KeyCode::Backquote => Key::Backquote,
        _ => return alias(code).map(|(_, key)| key),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_transitions_clear_button_edges_holds_and_mouse_motion() {
        let mut cursor = GameCursor::default();
        let mut keys = InputState::default();
        let mut input = InputState::default();
        for next in [true, false, true] {
            keys.press(KeyCode::KeyW);
            input.press(Key::W);
            input.press_mouse(MouseButton::Left);
            input.add_mouse_delta(glam::Vec2::ONE);
            assert!(cursor.transition(next, &mut keys, &mut input));
            assert_eq!(cursor.captured(), next);
            assert!(!keys.is_down(KeyCode::KeyW));
            assert!(!input.is_down(Key::W) && !input.just_pressed(Key::W));
            assert!(!input.just_released(Key::W));
            assert_eq!(input.mouse_delta(), glam::Vec2::ZERO);
            let actions = engine_core::ActionMap::default();
            assert_eq!(actions.axis(&input, "move_y"), Some(0.0));
        }
    }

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
            (KeyCode::AltLeft, Key::Alt),
            (KeyCode::AltRight, Key::Alt),
            (KeyCode::ControlLeft, Key::Ctrl),
            (KeyCode::ControlRight, Key::Ctrl),
            (KeyCode::Escape, Key::Escape),
            (KeyCode::Tab, Key::Tab),
            (KeyCode::Backspace, Key::Backspace),
            (KeyCode::Delete, Key::Delete),
            (KeyCode::Insert, Key::Insert),
            (KeyCode::Home, Key::Home),
            (KeyCode::End, Key::End),
            (KeyCode::PageUp, Key::PageUp),
            (KeyCode::PageDown, Key::PageDown),
            (KeyCode::F1, Key::F1),
            (KeyCode::F2, Key::F2),
            (KeyCode::F3, Key::F3),
            (KeyCode::F4, Key::F4),
            (KeyCode::F5, Key::F5),
            (KeyCode::F6, Key::F6),
            (KeyCode::F7, Key::F7),
            (KeyCode::F8, Key::F8),
            (KeyCode::F9, Key::F9),
            (KeyCode::F10, Key::F10),
            (KeyCode::F11, Key::F11),
            (KeyCode::F12, Key::F12),
            (KeyCode::Minus, Key::Minus),
            (KeyCode::Equal, Key::Equal),
            (KeyCode::BracketLeft, Key::BracketLeft),
            (KeyCode::BracketRight, Key::BracketRight),
            (KeyCode::Semicolon, Key::Semicolon),
            (KeyCode::Quote, Key::Quote),
            (KeyCode::Comma, Key::Comma),
            (KeyCode::Period, Key::Period),
            (KeyCode::Slash, Key::Slash),
            (KeyCode::Backslash, Key::Backslash),
            (KeyCode::Backquote, Key::Backquote),
            (KeyCode::Enter, Key::Enter),
            (KeyCode::NumpadEnter, Key::Enter),
        ] {
            assert_eq!(map_key(physical), Some(game));
        }
        assert_eq!(map_key(KeyCode::Fn), None);
    }

    #[test]
    fn wheel_lines_are_relative_to_logical_pixels_not_dpi() {
        use event::MouseScrollDelta::{LineDelta, PixelDelta};
        use winit::dpi::PhysicalPosition;

        assert_eq!(wheel_lines(LineDelta(99.0, -1.0), 2.0), -1.0);
        assert_eq!(
            wheel_lines(PixelDelta(PhysicalPosition::new(8.0, 60.0)), 2.0),
            0.75
        );
        assert_eq!(
            wheel_lines(PixelDelta(PhysicalPosition::new(0.0, 30.0)), 1.0),
            0.75
        );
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
