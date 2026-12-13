use std::collections::BTreeMap;

use engine_scene::{
    CharacterMotion, Equipment, EquipmentSlots, Inventory, SceneFile, StateValue, Uuid,
    valid_inventory_name,
};
use serde::{Deserialize, Serialize};

use crate::{Clock, ClockSnapshot, DialogueSave, Facts, GameplayError, Journal};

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

/// Portable resident intent. Paths, collision avoidance and retry timers
/// are derived in the receiving scene, never carried in a save slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentSave {
    pub scheduled: bool,
    pub point: Option<String>,
    pub entry: Option<usize>,
    pub arrived: bool,
}

impl Default for ResidentSave {
    fn default() -> Self {
        Self {
            scheduled: true,
            point: None,
            entry: None,
            arrived: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSnapshot {
    pub scene: SceneFile,
    pub scripts: BTreeMap<Uuid, ScriptState>,
    pub velocities: BTreeMap<Uuid, BodyVelocity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub characters: BTreeMap<Uuid, CharacterMotion>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub residents: BTreeMap<Uuid, ResidentSave>,
    pub camera: Option<Uuid>,
    pub accumulator_seconds: f64,
}

/// The named inventory shared by both active and inactive scenes.
pub const PLAYER_INVENTORY: &str = "player";

pub fn new_game_inventories() -> BTreeMap<String, Inventory> {
    BTreeMap::from([(PLAYER_INVENTORY.to_owned(), Inventory::default())])
}

/// Shared equipment carried by the player across scene changes.
pub const PLAYER_EQUIPMENT: &str = "player";

pub fn new_game_equipment() -> BTreeMap<String, EquipmentSlots> {
    BTreeMap::from([(PLAYER_EQUIPMENT.to_owned(), EquipmentSlots::default())])
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameSnapshot {
    pub active_scene: String,
    pub scenes: BTreeMap<String, SceneSnapshot>,
    pub facts: Facts,
    pub game_state: StateValue,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inventories: BTreeMap<String, Inventory>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub equipment: BTreeMap<String, EquipmentSlots>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<String>,
    #[serde(default, skip_serializing_if = "DialogueSave::is_empty")]
    pub dialogue: DialogueSave,
    #[serde(default, skip_serializing_if = "Journal::is_empty")]
    pub journal: Journal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<ClockSnapshot>,
}

impl GameSnapshot {
    pub(crate) fn validate(&self) -> Result<(), GameplayError> {
        if !self.scenes.contains_key(&self.active_scene) {
            return Err(GameplayError::MissingActiveScene(self.active_scene.clone()));
        }

        for (name, inventory) in &self.inventories {
            if !valid_inventory_name(name) {
                return Err(GameplayError::InvalidInventoryName(name.clone()));
            }
            inventory
                .validate()
                .map_err(|source| GameplayError::InvalidInventory {
                    name: name.clone(),
                    source,
                })?;
        }
        for (name, slots) in &self.equipment {
            if !valid_inventory_name(name) {
                return Err(GameplayError::InvalidEquipmentName(name.clone()));
            }
            Equipment::validate_slots(slots).map_err(|source| GameplayError::InvalidEquipment {
                name: name.clone(),
                source,
            })?;
        }
        self.dialogue.validate()?;
        self.journal.validate()?;
        if let Some(clock) = self.clock {
            Clock::from_snapshot(clock)
                .map_err(|error| GameplayError::InvalidClock(error.to_string()))?;
        }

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
