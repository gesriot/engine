use std::collections::{BTreeMap, HashMap};

use engine_assets::AssetServer;
use engine_gameplay::{ItemCatalog, ItemEquip};
use engine_scene::{DeserializeContext, Entity, EquipmentSlots, Scene, SceneError, Uuid};

/// Per-document cache of the visual projection of worn items. Only membership
/// or authored model/bone/offset changes cause a prefab load or ECS mutation.
#[derive(Default)]
pub struct EquipmentVisuals {
    by_owner: HashMap<Uuid, BTreeMap<String, Visual>>,
    pending: Vec<(Uuid, Entity, String, ItemEquip)>,
    frame: u64,
}

struct Visual {
    owner: Entity,
    entity: Option<Entity>,
    equip: ItemEquip,
    frame: u64,
}

impl EquipmentVisuals {
    pub fn refresh_edit(
        &mut self,
        scene: &mut Scene,
        assets: &mut AssetServer,
        items: &ItemCatalog,
    ) {
        self.refresh(scene, assets, items, None);
    }

    pub(crate) fn reset(&mut self) {
        self.by_owner.clear();
        self.pending.clear();
    }

    pub(crate) fn refresh(
        &mut self,
        scene: &mut Scene,
        assets: &mut AssetServer,
        items: &ItemCatalog,
        equipment: Option<&BTreeMap<String, EquipmentSlots>>,
    ) {
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        scene.visit_equipment(|owner, worn| {
            let Some(uuid) = scene.uuid(owner) else {
                return;
            };
            let slots = match worn.game.as_deref() {
                Some(name) => {
                    let Some(slots) = equipment.and_then(|eq| eq.get(name)) else {
                        return;
                    };
                    slots
                }
                None => &worn.slots,
            };
            for (slot, item) in slots {
                let Some(equip) = items.get(&item.id).and_then(|item| item.equip.as_ref()) else {
                    continue;
                };
                if &equip.slot != slot || !scene.has_animation_bone(owner, &equip.bone) {
                    continue;
                }
                match self
                    .by_owner
                    .get_mut(&uuid)
                    .and_then(|rows| rows.get_mut(slot))
                {
                    Some(visual)
                        if visual.owner == owner
                            && visual.equip == *equip
                            && visual.entity.is_none_or(|entity| {
                                scene.equipment_visual_owner(entity) == Some(uuid)
                            }) =>
                    {
                        visual.frame = frame;
                    }
                    _ => self
                        .pending
                        .push((uuid, owner, slot.clone(), equip.clone())),
                }
            }
        });
        self.by_owner.retain(|uuid, slots| {
            slots.retain(|_, visual| {
                if visual.frame == frame {
                    return true;
                }
                if let Some(entity) = visual.entity
                    && scene.equipment_visual_owner(entity) == Some(*uuid)
                    && let Err(error) = scene.despawn_recursive(entity)
                {
                    tracing::warn!(%error, "Cannot remove equipment prop");
                }
                false
            });
            !slots.is_empty()
        });
        for (uuid, owner, slot, equip) in self.pending.drain(..) {
            let result = equip
                .model
                .parse()
                .map_err(SceneError::from)
                .and_then(|path| {
                    scene.spawn_equipment_visual(
                        owner,
                        &path,
                        &equip.bone,
                        equip.offset,
                        &mut DeserializeContext::new(assets),
                    )
                });
            let entity = match result {
                Ok(entity) => Some(entity),
                Err(error) => {
                    tracing::warn!(%uuid, %slot, model = %equip.model, %error, "Cannot show equipment");
                    None
                }
            };
            self.by_owner.entry(uuid).or_default().insert(
                slot,
                Visual {
                    owner,
                    entity,
                    equip,
                    frame,
                },
            );
        }
    }
}
