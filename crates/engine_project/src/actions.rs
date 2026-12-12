use std::{collections::BTreeMap, fmt, marker::PhantomData};

use engine_core::{ActionMap, AxisBinding, ButtonBinding, Key, MouseAxis, MouseButton};
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::ProjectError;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManifestActions {
    #[serde(default, deserialize_with = "unique_entries")]
    pub(crate) buttons: BTreeMap<String, Vec<Button>>,
    #[serde(default, deserialize_with = "unique_entries")]
    pub(crate) axes: BTreeMap<String, Axis>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Button {
    Key(String),
    Mouse(Mouse),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Mouse {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Axis {
    Keys { negative: String, positive: String },
    MouseDelta { axis: MotionAxis, sensitivity: f32 },
    MouseWheel { sensitivity: f32 },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) enum MotionAxis {
    X,
    Y,
}

impl Default for ManifestActions {
    fn default() -> Self {
        Self {
            buttons: BTreeMap::from([
                ("jump".into(), vec![Button::Key("Space".into())]),
                ("interact".into(), vec![Button::Key("E".into())]),
                ("menu".into(), vec![Button::Key("Escape".into())]),
            ]),
            axes: BTreeMap::from([
                (
                    "move_x".into(),
                    Axis::Keys {
                        negative: "A".into(),
                        positive: "D".into(),
                    },
                ),
                (
                    "move_y".into(),
                    Axis::Keys {
                        negative: "S".into(),
                        positive: "W".into(),
                    },
                ),
                (
                    "look_x".into(),
                    Axis::MouseDelta {
                        axis: MotionAxis::X,
                        sensitivity: 0.002,
                    },
                ),
                (
                    "look_y".into(),
                    Axis::MouseDelta {
                        axis: MotionAxis::Y,
                        sensitivity: 0.002,
                    },
                ),
                ("zoom".into(), Axis::MouseWheel { sensitivity: 0.5 }),
            ]),
        }
    }
}

impl ManifestActions {
    /// Unlike a project manifest, player overrides start with no entries.
    pub(crate) fn empty() -> Self {
        Self {
            buttons: BTreeMap::new(),
            axes: BTreeMap::new(),
        }
    }

    pub(crate) fn compile(self) -> Result<ActionMap, ProjectError> {
        let buttons = self
            .buttons
            .into_iter()
            .map(|(name, bindings)| {
                let bindings = bindings
                    .into_iter()
                    .map(|binding| {
                        Ok(match binding {
                            Button::Key(key) => ButtonBinding::Key(parse_key(&name, key)?),
                            Button::Mouse(button) => ButtonBinding::Mouse(button.into()),
                        })
                    })
                    .collect::<Result<Vec<_>, ProjectError>>()?;
                Ok((name, bindings))
            })
            .collect::<Result<_, ProjectError>>()?;
        let axes = self
            .axes
            .into_iter()
            .map(|(name, source)| {
                let axis = match source {
                    Axis::Keys { negative, positive } => AxisBinding::Keys {
                        negative: parse_key(&name, negative)?,
                        positive: parse_key(&name, positive)?,
                    },
                    Axis::MouseWheel { sensitivity } => AxisBinding::MouseWheel { sensitivity },
                    Axis::MouseDelta { axis, sensitivity } => AxisBinding::MouseDelta {
                        axis: match axis {
                            MotionAxis::X => MouseAxis::X,
                            MotionAxis::Y => MouseAxis::Y,
                        },
                        sensitivity,
                    },
                };
                Ok((name, axis))
            })
            .collect::<Result<_, ProjectError>>()?;
        Ok(ActionMap::new(buttons, axes)?)
    }
}

impl From<Mouse> for MouseButton {
    fn from(button: Mouse) -> Self {
        match button {
            Mouse::Left => Self::Left,
            Mouse::Right => Self::Right,
            Mouse::Middle => Self::Middle,
            Mouse::Back => Self::Back,
            Mouse::Forward => Self::Forward,
            Mouse::Other(number) => Self::Other(number),
        }
    }
}

impl From<ButtonBinding> for Button {
    fn from(binding: ButtonBinding) -> Self {
        match binding {
            ButtonBinding::Key(key) => Self::Key(key.name().into()),
            ButtonBinding::Mouse(button) => Self::Mouse(match button {
                MouseButton::Left => Mouse::Left,
                MouseButton::Right => Mouse::Right,
                MouseButton::Middle => Mouse::Middle,
                MouseButton::Back => Mouse::Back,
                MouseButton::Forward => Mouse::Forward,
                MouseButton::Other(number) => Mouse::Other(number),
            }),
        }
    }
}

impl From<AxisBinding> for Axis {
    fn from(binding: AxisBinding) -> Self {
        match binding {
            AxisBinding::Keys { negative, positive } => Self::Keys {
                negative: negative.name().into(),
                positive: positive.name().into(),
            },
            AxisBinding::MouseDelta { axis, sensitivity } => Self::MouseDelta {
                axis: match axis {
                    MouseAxis::X => MotionAxis::X,
                    MouseAxis::Y => MotionAxis::Y,
                },
                sensitivity,
            },
            AxisBinding::MouseWheel { sensitivity } => Self::MouseWheel { sensitivity },
        }
    }
}

fn parse_key(action: &str, name: String) -> Result<Key, ProjectError> {
    Key::from_name(&name).ok_or_else(|| ProjectError::ActionKey {
        action: action.to_owned(),
        key: name,
    })
}

/// RON's normal map deserialization accepts the last occurrence of a key.
/// A configuration typo should not silently replace an earlier binding.
fn unique_entries<'de, D, Value>(de: D) -> Result<BTreeMap<String, Value>, D::Error>
where
    D: Deserializer<'de>,
    Value: Deserialize<'de>,
{
    struct Entries<Value>(PhantomData<Value>);
    impl<'de, Value: Deserialize<'de>> de::Visitor<'de> for Entries<Value> {
        type Value = BTreeMap<String, Value>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map without duplicate action names")
        }

        fn visit_map<Access: de::MapAccess<'de>>(
            self,
            mut map: Access,
        ) -> Result<Self::Value, Access::Error> {
            let mut result = BTreeMap::new();
            while let Some((name, value)) = map.next_entry::<String, Value>()? {
                match result.entry(name) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(value);
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        return Err(de::Error::custom(format!(
                            "duplicate input action {:?}",
                            entry.key()
                        )));
                    }
                }
            }
            Ok(result)
        }
    }
    de.deserialize_map(Entries(PhantomData))
}
