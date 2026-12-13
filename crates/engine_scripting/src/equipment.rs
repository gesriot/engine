use std::collections::BTreeMap;

use engine_scene::{Entity, Equipment, EquipmentSlots, Uuid};
use mlua::{AnyUserData, UserDataMethods, Value};

use crate::{
    EntityHandle, ScriptContext,
    api::{read_context, with_context},
    inventory_api::{InventoryHandle, stack_index},
    state_value::restore_value,
};

pub(crate) struct EquipmentChange {
    pub(crate) owner: Uuid,
    pub(crate) slot: String,
    pub(crate) id: Option<String>,
}

fn equipment_owner(ctx: &ScriptContext, owner: EntityHandle) -> mlua::Result<Entity> {
    ctx.scene
        .entity_by_uuid(owner.0)
        .filter(|&entity| ctx.scene.component::<Equipment>(entity).is_some())
        .ok_or_else(|| mlua::Error::runtime("entity has no live Equipment component"))
}

pub(crate) fn with_slots<R>(
    ctx: &ScriptContext,
    owner: EntityHandle,
    f: impl FnOnce(&[String], &EquipmentSlots) -> R,
) -> mlua::Result<R> {
    static EMPTY: EquipmentSlots = BTreeMap::new();
    let entity = equipment_owner(ctx, owner)?;
    let equipment = ctx
        .scene
        .component::<Equipment>(entity)
        .expect("equipment_owner only returns entities with Equipment");
    let slots = match &equipment.game {
        Some(name) => ctx.game.equipment.get(name).unwrap_or(&EMPTY),
        None => &equipment.slots,
    };
    Ok(f(&ctx.game.equipment_slots, slots))
}

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("equipment", |lua, owner, ()| {
        read_context(lua, |ctx| {
            with_slots(ctx, *owner, |_, slots| {
                let result = lua.create_table_with_capacity(0, slots.len())?;
                for (slot, item) in slots {
                    let entry = lua.create_table_with_capacity(0, 2)?;
                    entry.raw_set("id", item.id.as_str())?;
                    if let Some(state) = &item.state {
                        entry.raw_set("state", restore_value(lua, state)?)?;
                    }
                    result.raw_set(slot.as_str(), entry)?;
                }
                Ok(result)
            })?
        })
    });
    methods.add_method(
        "equip",
        |lua, owner, (inventory, index): (AnyUserData, Value)| {
            let index = stack_index(index)?;
            let handle = inventory.borrow::<InventoryHandle>()?;
            with_context(lua, |ctx| {
                let entity = equipment_owner(ctx, *owner)?;
                let mut inventory = handle.snapshot(ctx).map_err(mlua::Error::external)?;
                let stack = inventory
                    .stacks
                    .get(index)
                    .ok_or_else(|| mlua::Error::runtime("inventory stack index is out of range"))?;
                let id = stack.id.clone();
                let Some(equip) = ctx.game.items.get(&id).and_then(|item| item.equip.as_ref())
                else {
                    return Ok(false);
                };
                if !ctx.game.equipment_slots.contains(&equip.slot)
                    || !ctx.scene.has_animation_bone(entity, &equip.bone)
                {
                    return Ok(false);
                }
                let mut slots = with_slots(ctx, *owner, |_, slots| slots.clone())?;
                let Some(slot) = ctx
                    .game
                    .items
                    .equip(&mut inventory, index, &mut slots)
                    .map_err(mlua::Error::external)?
                else {
                    return Ok(false);
                };
                // Both destinations are live and both staged values came from
                // canonical states. No gameplay or I/O runs between these writes.
                handle
                    .write(&mut ctx.scene, &mut ctx.game.inventories, inventory)
                    .map_err(mlua::Error::external)?;
                publish(ctx, *owner, entity, slots, slot, Some(id))
            })
        },
    );
    methods.add_method(
        "unequip",
        |lua, owner, (slot, inventory): (String, AnyUserData)| {
            let handle = inventory.borrow::<InventoryHandle>()?;
            with_context(lua, |ctx| {
                let entity = equipment_owner(ctx, *owner)?;
                let mut inventory = handle.snapshot(ctx).map_err(mlua::Error::external)?;
                let mut slots = with_slots(ctx, *owner, |_, slots| slots.clone())?;
                if !ctx
                    .game
                    .items
                    .unequip(&mut slots, &slot, &mut inventory)
                    .map_err(mlua::Error::external)?
                {
                    return Ok(false);
                }
                handle
                    .write(&mut ctx.scene, &mut ctx.game.inventories, inventory)
                    .map_err(mlua::Error::external)?;
                publish(ctx, *owner, entity, slots, slot, None)
            })
        },
    );
}

fn publish(
    ctx: &mut ScriptContext,
    owner: EntityHandle,
    entity: Entity,
    slots: EquipmentSlots,
    slot: String,
    id: Option<String>,
) -> mlua::Result<bool> {
    let binding = ctx
        .scene
        .component::<Equipment>(entity)
        .expect("equipment_owner only returns entities with Equipment")
        .game
        .clone();
    if let Some(name) = binding {
        ctx.game.equipment.insert(name, slots);
    } else {
        ctx.scene
            .set_equipment(entity, Equipment { game: None, slots })
            .map_err(mlua::Error::external)?;
    }
    ctx.game.equipment_changes.push(EquipmentChange {
        owner: owner.0,
        slot,
        id,
    });
    Ok(true)
}
