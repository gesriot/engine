use std::collections::BTreeMap;

use engine_scene::{CharacterMotion, SceneFile, Uuid};
use serde::{Deserialize, Serialize};

use crate::{DialogueSave, Facts, GameplayError, Journal};

/// The portable representation of Lua state, independent of a VM, scene
/// handles, or Lua table-key stringification. Entity IDs are stable UUIDs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum StateValue {
    #[default]
    Nil,
    Bool(bool),
    Number(f64),
    String(String),
    Entity(Uuid),
    Table(Vec<(StateValue, StateValue)>),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptState {
    pub started: bool,
    pub state: StateValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyVelocity {
    pub linear: [f32; 3],
    pub angular: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSnapshot {
    pub scene: SceneFile,
    pub scripts: BTreeMap<Uuid, ScriptState>,
    pub velocities: BTreeMap<Uuid, BodyVelocity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub characters: BTreeMap<Uuid, CharacterMotion>,
    pub camera: Option<Uuid>,
    pub accumulator_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameSnapshot {
    pub active_scene: String,
    pub scenes: BTreeMap<String, SceneSnapshot>,
    pub facts: Facts,
    pub game_state: StateValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<String>,
    #[serde(default, skip_serializing_if = "DialogueSave::is_empty")]
    pub dialogue: DialogueSave,
    #[serde(default, skip_serializing_if = "Journal::is_empty")]
    pub journal: Journal,
}

impl GameSnapshot {
    pub(crate) fn validate(&self) -> Result<(), GameplayError> {
        if !self.scenes.contains_key(&self.active_scene) {
            return Err(GameplayError::MissingActiveScene(self.active_scene.clone()));
        }

        self.dialogue.validate()?;
        self.journal.validate()?;

        for (scene, snapshot) in &self.scenes {
            snapshot
                .scene
                .validate_version()
                .map_err(|source| GameplayError::SceneVersion {
                    scene: scene.clone(),
                    source: Box::new(source),
                })?;
            if !snapshot.accumulator_seconds.is_finite() || snapshot.accumulator_seconds < 0.0 {
                return Err(GameplayError::InvalidAccumulator {
                    scene: scene.clone(),
                    seconds: snapshot.accumulator_seconds,
                });
            }
            for (&entity, &motion) in &snapshot.characters {
                if !motion.is_finite() {
                    return Err(GameplayError::NonFiniteVelocity {
                        scene: scene.clone(),
                        entity,
                    });
                }
            }
            for (&entity, velocity) in &snapshot.velocities {
                if !velocity
                    .linear
                    .iter()
                    .chain(&velocity.angular)
                    .all(|value| value.is_finite())
                {
                    return Err(GameplayError::NonFiniteVelocity {
                        scene: scene.clone(),
                        entity,
                    });
                }
            }
        }
        Ok(())
    }
}
