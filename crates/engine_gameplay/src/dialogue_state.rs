use std::collections::{BTreeMap, BTreeSet};

use engine_scene::Uuid;
use serde::{Deserialize, Serialize};

use crate::{Fact, GameplayError};

/// Persistent knowledge for one speaker. Keys under visits/closed are
/// canonical asset paths, not scene-local entity indices.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DialogueMemory {
    pub values: BTreeMap<String, Fact>,
    pub visits: BTreeMap<String, BTreeMap<String, u64>>,
    pub closed: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueCheck {
    pub name: String,
    pub difficulty: f64,
    pub success: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueActive {
    pub path: String,
    pub speaker: Uuid,
    pub node: String,
    pub check: Option<DialogueCheck>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DialogueSave {
    pub active: Option<DialogueActive>,
    pub memories: BTreeMap<Uuid, DialogueMemory>,
}

impl DialogueSave {
    pub(crate) fn validate(&self) -> Result<(), GameplayError> {
        if let Some(active) = &self.active
            && active
                .check
                .as_ref()
                .is_some_and(|check| !check.difficulty.is_finite())
        {
            return Err(GameplayError::InvalidDialogueSnapshot {
                speaker: active.speaker,
                problem: "the check difficulty is not finite",
            });
        }
        for (&speaker, memory) in &self.memories {
            if memory
                .values
                .values()
                .any(|value| matches!(value, Fact::Number(value) if !value.is_finite()))
            {
                return Err(GameplayError::InvalidDialogueSnapshot {
                    speaker,
                    problem: "a remembered number is not finite",
                });
            }
        }
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_none() && self.memories.is_empty()
    }
}
