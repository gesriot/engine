use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    InventoryError, StateValue,
    inventory::{scene_state, sort_state, validate_instance_state},
    valid_inventory_name, valid_item_id,
};

/// One equipped instance, irrespective of the item's inventory stack limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquippedItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "scene_state")]
    pub state: Option<StateValue>,
}

impl EquippedItem {
    pub fn validate(&self) -> Result<(), InventoryError> {
        if !valid_item_id(&self.id) {
            return Err(InventoryError::ItemId(self.id.clone()));
        }
        validate_instance_state(self.state.as_ref())
    }
}

pub type EquipmentSlots = BTreeMap<String, EquippedItem>;

/// Authored equipment, or a reference to equipment carried between scenes.
/// Attachment entities are derived separately from this component.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Equipment {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    // Keep an explicit empty map: with no fields RON coerces this to unit
    // through ron::Value, which cannot restore an empty slot set via Undo.
    pub slots: EquipmentSlots,
}

impl Equipment {
    pub fn validate_slots(slots: &EquipmentSlots) -> Result<(), EquipmentError> {
        for (slot, item) in slots {
            if !valid_inventory_name(slot) {
                return Err(EquipmentError::Slot(slot.clone()));
            }
            item.validate().map_err(|source| EquipmentError::Item {
                slot: slot.clone(),
                source,
            })?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), EquipmentError> {
        if let Some(game) = &self.game {
            if !valid_inventory_name(game) {
                return Err(EquipmentError::GameName(game.clone()));
            }
            if !self.slots.is_empty() {
                return Err(EquipmentError::MixedStorage);
            }
        }
        Self::validate_slots(&self.slots)
    }

    pub(crate) fn canonicalize(&mut self) -> Result<(), EquipmentError> {
        self.validate()?;
        for item in self.slots.values_mut() {
            if let Some(state) = &mut item.state {
                sort_state(state);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum EquipmentError {
    #[error(
        "invalid equipment slot {0:?}; expected 1–64 ASCII letters, digits, underscores or hyphens"
    )]
    Slot(String),
    #[error(
        "invalid game equipment name {0:?}; expected 1–64 ASCII letters, digits, underscores or hyphens"
    )]
    GameName(String),
    #[error("game-bound Equipment cannot also define local slots")]
    MixedStorage,
    #[error("invalid item in equipment slot {slot:?}: {source}")]
    Item {
        slot: String,
        #[source]
        source: InventoryError,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ComponentRegistry, DeserializeContext, Scene, SceneError, SceneFile, SerializeContext,
    };

    #[test]
    fn authored_and_game_bound_equipment_round_trip_through_scene_ron() -> anyhow::Result<()> {
        let assets_root = tempfile::tempdir()?;
        let mut assets = engine_assets::AssetServer::with_root(assets_root.path())?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let player = scene.spawn()?;
        let owner = scene.spawn()?;
        let player_id = scene.uuid(player).expect("spawned player UUID");
        let owner_id = scene.uuid(owner).expect("spawned owner UUID");
        let binding = Equipment {
            game: Some("player".into()),
            ..Equipment::default()
        };
        let equipment = Equipment {
            game: None,
            slots: EquipmentSlots::from([(
                "head".into(),
                EquippedItem {
                    id: "straw_hat".into(),
                    state: Some(StateValue::Table(vec![(
                        StateValue::String("owner".into()),
                        StateValue::Entity(owner_id),
                    )])),
                },
            )]),
        };
        scene.set_equipment(player, binding.clone())?;
        scene.set_equipment(owner, equipment.clone())?;
        assert!(matches!(
            scene.set_equipment(
                player,
                Equipment {
                    game: binding.game.clone(),
                    ..equipment.clone()
                }
            ),
            Err(SceneError::Equipment(EquipmentError::MixedStorage))
        ));
        let file = SceneFile::from_scene_flattened(
            &scene,
            &SerializeContext { assets: &assets },
            &registry,
        )?;
        let text = file.to_ron()?;
        let loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let player = loaded
            .entity_by_uuid(player_id)
            .expect("player UUID survives");
        let owner = loaded
            .entity_by_uuid(owner_id)
            .expect("owner UUID survives");
        assert_eq!(
            loaded.component::<Equipment>(player).as_deref(),
            Some(&binding)
        );
        assert_eq!(
            loaded.component::<Equipment>(owner).as_deref(),
            Some(&equipment)
        );
        assert_eq!(
            SceneFile::from_scene_flattened(
                &loaded,
                &SerializeContext { assets: &assets },
                &registry
            )?
            .to_ron()?,
            text
        );
        Ok(())
    }
}
