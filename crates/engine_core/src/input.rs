use std::{collections::HashSet, hash::Hash};

use glam::Vec2;

// Keep the enum, stable names and lookup table in sync when adding a key.
macro_rules! physical_keys {
    ($($key:ident => $name:literal),+ $(,)?) => {
        /// Physical game controls, independent of the active keyboard layout or OS.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Key {
            $($key),+
        }

        impl Key {
            const NAMES: &[(&str, Self)] = &[$(($name, Self::$key)),+];

            /// Canonical key name used by project manifests and user settings.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$key => $name),+
                }
            }
        }
    };
}

physical_keys! {
    A => "A",
    B => "B",
    C => "C",
    D => "D",
    E => "E",
    F => "F",
    G => "G",
    H => "H",
    I => "I",
    J => "J",
    K => "K",
    L => "L",
    M => "M",
    N => "N",
    O => "O",
    P => "P",
    Q => "Q",
    R => "R",
    S => "S",
    T => "T",
    U => "U",
    V => "V",
    W => "W",
    X => "X",
    Y => "Y",
    Z => "Z",
    Digit0 => "0",
    Digit1 => "1",
    Digit2 => "2",
    Digit3 => "3",
    Digit4 => "4",
    Digit5 => "5",
    Digit6 => "6",
    Digit7 => "7",
    Digit8 => "8",
    Digit9 => "9",
    ArrowUp => "ArrowUp",
    ArrowDown => "ArrowDown",
    ArrowLeft => "ArrowLeft",
    ArrowRight => "ArrowRight",
    Space => "Space",
    Tab => "Tab",
    Shift => "Shift",
    Ctrl => "Ctrl",
    Alt => "Alt",
    Escape => "Escape",
    Enter => "Enter",
    Backspace => "Backspace",
    Delete => "Delete",
    Insert => "Insert",
    Home => "Home",
    End => "End",
    PageUp => "PageUp",
    PageDown => "PageDown",
    F1 => "F1",
    F2 => "F2",
    F3 => "F3",
    F4 => "F4",
    F5 => "F5",
    F6 => "F6",
    F7 => "F7",
    F8 => "F8",
    F9 => "F9",
    F10 => "F10",
    F11 => "F11",
    F12 => "F12",
    Minus => "Minus",
    Equal => "Equal",
    BracketLeft => "BracketLeft",
    BracketRight => "BracketRight",
    Semicolon => "Semicolon",
    Quote => "Quote",
    Comma => "Comma",
    Period => "Period",
    Slash => "Slash",
    Backslash => "Backslash",
    Backquote => "Backquote",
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
        const ALIASES: &[(&str, Key)] = &[
            ("Up", ArrowUp),
            ("Down", ArrowDown),
            ("Left", ArrowLeft),
            ("Right", ArrowRight),
            ("Control", Ctrl),
            ("Esc", Escape),
        ];
        match name.as_bytes() {
            [letter] if letter.is_ascii_alphabetic() => {
                Some(LETTERS[(letter.to_ascii_uppercase() - b'A') as usize])
            }
            [digit] if digit.is_ascii_digit() => Some(DIGITS[(digit - b'0') as usize]),
            _ => Self::NAMES
                .iter()
                .chain(ALIASES)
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
    mouse_wheel: f32,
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
            mouse_wheel: 0.0,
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

    /// Accumulates vertical scroll in wheel lines; positive values scroll up.
    pub fn add_mouse_wheel(&mut self, lines: f32) {
        self.mouse_wheel += lines;
    }

    pub fn mouse_wheel(&self) -> f32 {
        self.mouse_wheel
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
        self.mouse_wheel = 0.0;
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
        self.mouse_wheel = 0.0;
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
    fn canonical_key_names_round_trip() {
        for &(name, key) in Key::NAMES {
            assert_eq!(Key::from_name(name), Some(key));
            assert_eq!(Key::from_name(&name.to_ascii_lowercase()), Some(key));
            assert_eq!(key.name(), name);
        }
    }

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
        for unknown in ["", "F13", "Any", "Привет", "7a", "Enter "] {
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
