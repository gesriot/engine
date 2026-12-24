use std::{collections::BTreeMap, sync::Arc};

use crate::{InputState, Key, MouseButton};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonBinding {
    Key(Key),
    Mouse(MouseButton),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseAxis {
    X,
    Y,
}

/// An unclamped one-dimensional axis: two opposing keys, scaled motion, or scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AxisBinding {
    Keys { negative: Key, positive: Key },
    MouseDelta { axis: MouseAxis, sensitivity: f32 },
    MouseWheel { sensitivity: f32 },
}

#[derive(Debug, thiserror::Error)]
pub enum ActionMapError {
    #[error(
        "invalid input action name {0:?}: expected 1–64 lowercase ASCII letters, digits or underscores"
    )]
    Name(String),
    #[error("input action {0:?} is defined as both a button and an axis")]
    MixedKind(String),
    #[error("button action {0:?} has no bindings")]
    EmptyButton(String),
    #[error("button action {0:?} repeats a binding")]
    DuplicateBinding(String),
    #[error("axis {0:?} assigns both directions to the same key")]
    SameAxisKey(String),
    #[error("axis {0:?} needs a finite mouse sensitivity")]
    InvalidSensitivity(String),
}

#[derive(Debug, PartialEq)]
struct Definitions {
    buttons: BTreeMap<String, Vec<ButtonBinding>>,
    axes: BTreeMap<String, AxisBinding>,
}

/// Validated immutable bindings, shared cheaply between the window and simulation.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionMap(Arc<Definitions>);

impl ActionMap {
    pub fn new(
        buttons: BTreeMap<String, Vec<ButtonBinding>>,
        axes: BTreeMap<String, AxisBinding>,
    ) -> Result<Self, ActionMapError> {
        for name in buttons.keys().chain(axes.keys()) {
            if name.is_empty()
                || name.len() > 64
                || name
                    .bytes()
                    .any(|ch| !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_'))
            {
                return Err(ActionMapError::Name(name.clone()));
            }
        }
        for (name, bindings) in &buttons {
            if axes.contains_key(name) {
                return Err(ActionMapError::MixedKind(name.clone()));
            }
            if bindings.is_empty() {
                return Err(ActionMapError::EmptyButton(name.clone()));
            }
            if bindings
                .iter()
                .enumerate()
                .any(|(i, key)| bindings[..i].contains(key))
            {
                return Err(ActionMapError::DuplicateBinding(name.clone()));
            }
        }
        for (name, source) in &axes {
            match *source {
                AxisBinding::Keys { negative, positive } if negative == positive => {
                    return Err(ActionMapError::SameAxisKey(name.clone()));
                }
                AxisBinding::MouseDelta { sensitivity, .. }
                | AxisBinding::MouseWheel { sensitivity }
                    if !sensitivity.is_finite() =>
                {
                    return Err(ActionMapError::InvalidSensitivity(name.clone()));
                }
                _ => {}
            }
        }
        Ok(Self(Arc::new(Definitions { buttons, axes })))
    }

    pub fn buttons(&self) -> &BTreeMap<String, Vec<ButtonBinding>> {
        &self.0.buttons
    }

    pub fn axes(&self) -> &BTreeMap<String, AxisBinding> {
        &self.0.axes
    }

    pub fn matches_button(&self, name: &str, binding: ButtonBinding) -> bool {
        self.0
            .buttons
            .get(name)
            .is_some_and(|bindings| bindings.contains(&binding))
    }

    pub fn action_pressed(&self, input: &InputState<Key>, name: &str) -> Option<bool> {
        let bindings = self.0.buttons.get(name)?;
        Some(bindings.iter().any(|&binding| input.binding_down(binding)))
    }

    pub fn action_just_pressed(&self, input: &InputState<Key>, name: &str) -> Option<bool> {
        Some(input.action_edges(self.0.buttons.get(name)?).0)
    }

    /// The player let go of the last held binding. A window that lost its
    /// focus, a menu or a pause only makes the action no longer pressed.
    pub fn action_just_released(&self, input: &InputState<Key>, name: &str) -> Option<bool> {
        Some(input.action_edges(self.0.buttons.get(name)?).1)
    }

    pub fn axis(&self, input: &InputState<Key>, name: &str) -> Option<f32> {
        Some(match *self.0.axes.get(name)? {
            AxisBinding::Keys { negative, positive } => {
                (i8::from(input.is_down(positive)) - i8::from(input.is_down(negative))) as f32
            }
            AxisBinding::MouseWheel { sensitivity } => input.mouse_wheel() * sensitivity,
            AxisBinding::MouseDelta { axis, sensitivity } => {
                let delta = input.mouse_delta();
                match axis {
                    MouseAxis::X => delta.x * sensitivity,
                    MouseAxis::Y => delta.y * sensitivity,
                }
            }
        })
    }
}

impl Default for ActionMap {
    fn default() -> Self {
        Self::new(
            BTreeMap::from([
                ("jump".into(), vec![ButtonBinding::Key(Key::Space)]),
                ("interact".into(), vec![ButtonBinding::Key(Key::E)]),
                ("menu".into(), vec![ButtonBinding::Key(Key::Escape)]),
            ]),
            BTreeMap::from([
                (
                    "move_x".into(),
                    AxisBinding::Keys {
                        negative: Key::A,
                        positive: Key::D,
                    },
                ),
                (
                    "move_y".into(),
                    AxisBinding::Keys {
                        negative: Key::S,
                        positive: Key::W,
                    },
                ),
                (
                    "look_x".into(),
                    AxisBinding::MouseDelta {
                        axis: MouseAxis::X,
                        sensitivity: 0.002,
                    },
                ),
                (
                    "look_y".into(),
                    AxisBinding::MouseDelta {
                        axis: MouseAxis::Y,
                        sensitivity: 0.002,
                    },
                ),
                ("zoom".into(), AxisBinding::MouseWheel { sensitivity: 0.5 }),
            ]),
        )
        .expect("the engine's standard input actions have distinct valid names and bindings")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    #[test]
    fn alternative_bindings_share_one_action_edge_and_preserve_taps() {
        let map = ActionMap::new(
            BTreeMap::from([(
                "interact".into(),
                vec![
                    ButtonBinding::Key(Key::E),
                    ButtonBinding::Mouse(MouseButton::Left),
                ],
            )]),
            BTreeMap::new(),
        )
        .expect("the test action has distinct bindings");
        let mut input = InputState::default();
        input.press(Key::E);
        assert_eq!(map.action_just_pressed(&input, "interact"), Some(true));
        assert_eq!(map.action_just_released(&input, "interact"), Some(false));
        input.end_frame();

        input.press_mouse(MouseButton::Left);
        input.release(Key::E);
        assert_eq!(map.action_pressed(&input, "interact"), Some(true));
        assert_eq!(
            map.action_just_pressed(&input, "interact"),
            Some(false),
            "the action never went up"
        );
        assert_eq!(map.action_just_released(&input, "interact"), Some(false));
        input.end_frame();

        input.release_mouse(MouseButton::Left);
        input.press(Key::E);
        input.release(Key::E);
        assert_eq!(map.action_pressed(&input, "interact"), Some(false));
        assert_eq!(
            map.action_just_pressed(&input, "interact"),
            Some(true),
            "the tap is preserved"
        );
        assert_eq!(map.action_just_released(&input, "interact"), Some(true));
        input.end_frame();
        assert_eq!(map.action_just_released(&input, "interact"), Some(false));
    }

    #[test]
    fn an_input_capture_reset_clears_legacy_and_named_controls() {
        let map = ActionMap::default();
        let mut input = InputState::default();
        input.press(Key::Space);
        input.press(Key::W);
        input.press_mouse(MouseButton::Left);
        input.release(Key::W);
        input.add_mouse_delta(Vec2::new(120.0, -10.0));
        assert_eq!(map.axis(&input, "look_y"), Some(-10.0 * 0.002));
        assert!(input.binding_down(ButtonBinding::Mouse(MouseButton::Left)));
        input.reset();
        assert!(!input.binding_down(ButtonBinding::Mouse(MouseButton::Left)));
        assert_eq!(map.action_pressed(&input, "jump"), Some(false));
        assert_eq!(map.action_just_pressed(&input, "jump"), Some(false));
        assert_eq!(map.action_just_released(&input, "jump"), Some(false));
        input.release(Key::Space);
        assert_eq!(map.action_just_released(&input, "jump"), Some(false));
        assert_eq!(map.axis(&input, "look_y"), Some(0.0));
        assert!(!input.is_down(Key::Space));
        assert!(!input.just_pressed(Key::Space));
        assert!(!input.just_released(Key::W));
    }

    #[test]
    fn wheel_axis_accumulates_for_one_frame_and_is_cleared_on_reset() {
        let map = ActionMap::default();
        let mut input = InputState::default();
        input.add_mouse_wheel(2.5);
        input.add_mouse_wheel(-0.5);
        assert_eq!(map.axis(&input, "zoom"), Some(1.0));
        input.end_frame();
        assert_eq!(map.axis(&input, "zoom"), Some(0.0));
        input.add_mouse_wheel(-2.0);
        assert_eq!(map.axis(&input, "zoom"), Some(-1.0));
        input.reset();
        assert_eq!(map.axis(&input, "zoom"), Some(0.0));
    }

    #[test]
    fn opposite_keys_cancel_and_missing_actions_are_reported_to_callers() {
        let map = ActionMap::default();
        let mut input = InputState::default();
        input.press(Key::W);
        assert_eq!(map.axis(&input, "move_y"), Some(1.0));
        input.press(Key::S);
        assert_eq!(map.axis(&input, "move_y"), Some(0.0));
        input.release(Key::W);
        assert_eq!(map.axis(&input, "move_y"), Some(-1.0));
        assert_eq!(map.axis(&input, "missing"), None);
        assert_eq!(map.action_pressed(&input, "missing"), None);
    }
}
