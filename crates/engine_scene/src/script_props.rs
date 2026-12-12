use std::collections::BTreeMap;

use engine_assets::AssetPath;
use serde::{Deserialize, Serialize};

use crate::Uuid;

/// A value declared in a script schema or authored as an instance override.
/// Invalid overrides are kept in scenes for round-tripping; the VM only uses
/// them when their type and value match the current declaration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ScriptPropValue {
    Bool(bool),
    Number(f64),
    String(String),
    Entity(Option<Uuid>),
    Asset(String),
}

impl PartialEq for ScriptPropValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) | (Self::Asset(a), Self::Asset(b)) => a == b,
            (Self::Entity(a), Self::Entity(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ScriptPropValue {}

impl ScriptPropValue {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Number(value) => value.is_finite(),
            Self::Asset(path) => path.parse::<AssetPath>().is_ok(),
            _ => true,
        }
    }

    pub fn matches_default(&self, expected: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(expected) && self.is_valid()
    }
}

/// An authored path relative to the asset root. Keep it verbatim so even a
/// malformed path can be shown, fixed and round-tripped while its VM faults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptComponent {
    pub path: String,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "scene_values"
    )]
    pub props: BTreeMap<String, ScriptPropValue>,
}

impl ScriptComponent {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            props: BTreeMap::new(),
        }
    }
}

mod scene_values {
    use serde::{Deserializer, Serializer};

    use super::*;

    // Components are stored through ron::Value, which erases RON enum names.
    // Keep an explicit discriminant in the scene wire format: strings vs paths
    // and the two shapes of Entity must survive saves, Undo and prefab edits.
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", deny_unknown_fields)]
    enum StoredValue {
        Bool { value: bool },
        Number { value: f64 },
        String { value: String },
        Entity { value: Option<Uuid> },
        Asset { value: String },
    }

    impl From<ScriptPropValue> for StoredValue {
        fn from(value: ScriptPropValue) -> Self {
            match value {
                ScriptPropValue::Bool(value) => Self::Bool { value },
                ScriptPropValue::Number(value) => Self::Number { value },
                ScriptPropValue::String(value) => Self::String { value },
                ScriptPropValue::Entity(value) => Self::Entity { value },
                ScriptPropValue::Asset(value) => Self::Asset { value },
            }
        }
    }

    impl From<StoredValue> for ScriptPropValue {
        fn from(value: StoredValue) -> Self {
            match value {
                StoredValue::Bool { value } => Self::Bool(value),
                StoredValue::Number { value } => Self::Number(value),
                StoredValue::String { value } => Self::String(value),
                StoredValue::Entity { value } => Self::Entity(value),
                StoredValue::Asset { value } => Self::Asset(value),
            }
        }
    }

    pub(super) fn serialize<S: Serializer>(
        props: &BTreeMap<String, ScriptPropValue>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            props
                .iter()
                .map(|(key, value)| (key, StoredValue::from(value.clone()))),
        )
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, ScriptPropValue>, D::Error> {
        Ok(BTreeMap::<String, StoredValue>::deserialize(deserializer)?
            .into_iter()
            .map(|(key, value)| (key, value.into()))
            .collect())
    }
}
