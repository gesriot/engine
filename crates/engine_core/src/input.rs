use std::{collections::HashSet, hash::Hash};

use glam::Vec2;

/// Physical game controls, independent of the active keyboard layout or OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Space,
    Shift,
    Ctrl,
    Escape,
    Enter,
    F5,
    F9,
}

impl Key {
    /// Parses an ASCII case-insensitive game key name. The arrow names may
    /// omit "Arrow"; "Control" and "Esc" alias "Ctrl" and "Escape".
    pub fn from_name(name: &str) -> Option<Self> {
        use Key::*;

        const LETTERS: [Key; 26] = [
            A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
        ];
        const DIGITS: [Key; 10] = [
            Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
        ];
        const NAMES: &[(&str, Key)] = &[
            ("Up", ArrowUp),
            ("ArrowUp", ArrowUp),
            ("Down", ArrowDown),
            ("ArrowDown", ArrowDown),
            ("Left", ArrowLeft),
            ("ArrowLeft", ArrowLeft),
            ("Right", ArrowRight),
            ("ArrowRight", ArrowRight),
            ("Space", Space),
            ("Shift", Shift),
            ("Ctrl", Ctrl),
            ("Control", Ctrl),
            ("Escape", Escape),
            ("Esc", Escape),
            ("Enter", Enter),
            ("F5", F5),
            ("F9", F9),
        ];
        match name.as_bytes() {
            [letter] if letter.is_ascii_alphabetic() => {
                Some(LETTERS[(letter.to_ascii_uppercase() - b'A') as usize])
            }
            [digit] if digit.is_ascii_digit() => Some(DIGITS[(digit - b'0') as usize]),
            _ => NAMES
                .iter()
                .find_map(|&(candidate, key)| name.eq_ignore_ascii_case(candidate).then_some(key)),
        }
    }
}

/// Physical mouse buttons, independent of the windowing backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

#[derive(Clone, Copy, Debug)]
enum Button<K> {
    Key(K),
    Mouse(MouseButton),
}

/// Platform-independent held buttons, transitions and motion since the last frame.
#[derive(Debug)]
pub struct InputState<K> {
    held: HashSet<K>,
    pressed: HashSet<K>,
    released: HashSet<K>,
    mouse_held: HashSet<MouseButton>,
    button_changes: Vec<(Button<K>, bool)>,
    mouse_delta: Vec2,
}

impl<K> Default for InputState<K> {
    fn default() -> Self {
        Self {
            held: HashSet::new(),
            pressed: HashSet::new(),
            released: HashSet::new(),
            mouse_held: HashSet::new(),
            button_changes: Vec::new(),
            mouse_delta: Vec2::ZERO,
        }
    }
}

impl<K> InputState<K> {
    /// Accumulates relative (not absolute) mouse motion for this frame.
    pub fn add_mouse_delta(&mut self, delta: Vec2) {
        self.mouse_delta += delta;
    }

    pub fn mouse_delta(&self) -> Vec2 {
        self.mouse_delta
    }
}

impl<K: Copy + Eq + Hash> InputState<K> {
    pub fn press(&mut self, key: K) {
        // Repeated OS key events are not new edges.
        if self.held.insert(key) {
            self.pressed.insert(key);
            self.button_changes.push((Button::Key(key), true));
        }
    }

    pub fn release(&mut self, key: K) {
        if self.held.remove(&key) {
            self.released.insert(key);
            self.button_changes.push((Button::Key(key), false));
        }
    }

    pub fn is_down(&self, key: K) -> bool {
        self.held.contains(&key)
    }

    pub fn just_pressed(&self, key: K) -> bool {
        self.pressed.contains(&key)
    }

    pub fn just_released(&self, key: K) -> bool {
        self.released.contains(&key)
    }

    /// Discard per-frame transitions and pointer motion once consumed.
    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.released.clear();
        self.button_changes.clear();
        self.mouse_delta = Vec2::ZERO;
    }

    /// Prevent stuck keys and stale mouse motion when a window loses focus.
    pub fn release_all(&mut self) {
        for button in self.held.drain() {
            self.released.insert(button);
            self.button_changes.push((Button::Key(button), false));
        }
        self.button_changes.extend(
            self.mouse_held
                .drain()
                .map(|button| (Button::Mouse(button), false)),
        );
        self.mouse_delta = Vec2::ZERO;
    }

    /// Reset both devices without publishing synthetic button edges when input
    /// capture changes. A held hardware key must report a new genuine press.
    pub fn reset(&mut self) {
        self.held.clear();
        self.mouse_held.clear();
        self.end_frame();
    }
}

impl InputState<Key> {
    pub fn press_mouse(&mut self, button: MouseButton) {
        if self.mouse_held.insert(button) {
            self.button_changes.push((Button::Mouse(button), true));
        }
    }

    pub fn release_mouse(&mut self, button: MouseButton) {
        if self.mouse_held.remove(&button) {
            self.button_changes.push((Button::Mouse(button), false));
        }
    }

    pub(crate) fn binding_down(&self, binding: crate::ButtonBinding) -> bool {
        match binding {
            crate::ButtonBinding::Key(key) => self.is_down(key),
            crate::ButtonBinding::Mouse(button) => self.mouse_held.contains(&button),
        }
    }

    pub(crate) fn action_edge(&self, bindings: &[crate::ButtonBinding]) -> bool {
        // Walk backwards from the true held count. Undoing a press that
        // takes the count to zero means that press raised the whole action,
        // not merely a second binding while another one stayed held.
        let mut held = bindings
            .iter()
            .filter(|&&key| self.binding_down(key))
            .count();
        for &(binding, pressed) in self.button_changes.iter().rev() {
            let binding = match binding {
                Button::Key(key) => crate::ButtonBinding::Key(key),
                Button::Mouse(button) => crate::ButtonBinding::Mouse(button),
            };
            if bindings.contains(&binding) {
                if pressed {
                    held -= 1;
                    if held == 0 {
                        return true;
                    }
                } else {
                    held += 1;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_case_insensitive_and_unknown_keys_are_rejected() {
        for (name, key) in [
            ("A", Key::A),
            ("w", Key::W),
            ("z", Key::Z),
            ("0", Key::Digit0),
            ("9", Key::Digit9),
            ("aRrOwUp", Key::ArrowUp),
            ("down", Key::ArrowDown),
            ("LEFT", Key::ArrowLeft),
            ("right", Key::ArrowRight),
            ("sPaCe", Key::Space),
            ("SHIFT", Key::Shift),
            ("Ctrl", Key::Ctrl),
            ("control", Key::Ctrl),
            ("Esc", Key::Escape),
            ("escape", Key::Escape),
            ("enter", Key::Enter),
        ] {
            assert_eq!(Key::from_name(name), Some(key));
        }
        for unknown in ["", "F12", "Any", "Привет", "7a", "Enter "] {
            assert_eq!(Key::from_name(unknown), None);
        }
    }

    #[test]
    fn frame_consumes_accumulated_motion_and_both_key_edges_but_not_held_keys() {
        let mut input = InputState::default();
        assert_eq!(input.mouse_delta(), Vec2::ZERO);
        input.press(Key::A);
        input.press(Key::Space);
        input.release(Key::Space);
        input.add_mouse_delta(Vec2::new(4.0, -3.0));
        input.add_mouse_delta(Vec2::new(1.0, 1.5));
        assert_eq!(input.mouse_delta(), Vec2::new(5.0, -1.5));
        assert!(input.just_pressed(Key::Space) && input.just_released(Key::Space));
        input.end_frame();
        assert_eq!(input.mouse_delta(), Vec2::ZERO);
        assert!(input.is_down(Key::A));
        assert!(!input.just_pressed(Key::A));
        assert!(!input.just_pressed(Key::Space) && !input.just_released(Key::Space));
    }

    #[test]
    fn tracks_press_hold_and_release_across_frames_without_repeat_edges() {
        let mut input = InputState::default();
        assert!(!input.is_down('W'));
        input.press('W');
        assert!(input.is_down('W'));
        assert!(input.just_pressed('W'));
        input.end_frame();
        input.press('W');
        assert!(input.is_down('W'));
        assert!(!input.just_pressed('W'));
        input.release('W');
        assert!(!input.is_down('W'));
        assert!(input.just_released('W'));
        input.end_frame();
        assert!(!input.just_released('W'));
    }

    #[test]
    fn retains_both_edges_for_a_tap_in_one_frame() {
        let mut input = InputState::default();
        input.press('A');
        input.release('A');
        assert!(input.just_pressed('A') && input.just_released('A'));
        assert!(!input.is_down('A'));
    }

    #[test]
    fn focus_loss_clears_all_held_keys() {
        let mut input = InputState::default();
        input.press(1);
        input.press(2);
        input.end_frame();
        input.add_mouse_delta(Vec2::ONE);
        input.release_all();
        assert_eq!(input.mouse_delta(), Vec2::ZERO);
        assert!(!input.is_down(1) && !input.is_down(2));
        assert!(input.just_released(1) && input.just_released(2));
    }
}
