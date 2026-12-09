use std::{collections::HashSet, hash::Hash};

/// Platform-independent held keys and transitions since the last frame.
#[derive(Debug)]
pub struct InputState<K> {
    held: HashSet<K>,
    pressed: HashSet<K>,
    released: HashSet<K>,
}

impl<K> Default for InputState<K> {
    fn default() -> Self {
        Self {
            held: HashSet::new(),
            pressed: HashSet::new(),
            released: HashSet::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> InputState<K> {
    pub fn press(&mut self, key: K) {
        // Repeated OS key events are not new edges.
        if self.held.insert(key) {
            self.pressed.insert(key);
        }
    }

    pub fn release(&mut self, key: K) {
        if self.held.remove(&key) {
            self.released.insert(key);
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

    /// Discard per-frame transitions after the frame consumes them.
    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.released.clear();
    }

    /// Prevent stuck keys when a window loses focus before the key-up events.
    pub fn release_all(&mut self) {
        self.released.extend(self.held.drain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        input.release_all();
        assert!(!input.is_down(1) && !input.is_down(2));
        assert!(input.just_released(1) && input.just_released(2));
    }
}
