use crate::{Entity, Equipment, Inventory, ItemPickup, Scene, SceneError};

impl Scene {
    pub fn set_inventory(
        &mut self,
        entity: Entity,
        mut inventory: Inventory,
    ) -> Result<(), SceneError> {
        inventory.canonicalize()?;
        self.set_component(entity, inventory)
    }

    pub fn set_item_pickup(
        &mut self,
        entity: Entity,
        mut pickup: ItemPickup,
    ) -> Result<(), SceneError> {
        pickup.0.canonicalize()?;
        self.set_component(entity, pickup)
    }

    pub fn remove_item_pickup(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.remove_component::<ItemPickup>(entity)
    }

    pub fn set_equipment(
        &mut self,
        entity: Entity,
        mut equipment: Equipment,
    ) -> Result<(), SceneError> {
        equipment.canonicalize()?;
        self.set_component(entity, equipment)
    }

    pub fn visit_equipment(&self, mut visit: impl FnMut(Entity, &Equipment)) {
        for (entity, equipment) in self.world.query::<(Entity, &Equipment)>().iter() {
            visit(entity, equipment);
        }
    }

    pub fn visit_inventories(&self, mut visit: impl FnMut(Entity, &Inventory)) {
        for (entity, inventory) in self.world.query::<(Entity, &Inventory)>().iter() {
            visit(entity, inventory);
        }
    }

    pub fn visit_item_pickups(&self, mut visit: impl FnMut(Entity, &ItemPickup)) {
        for (entity, pickup) in self.world.query::<(Entity, &ItemPickup)>().iter() {
            visit(entity, pickup);
        }
    }
}
