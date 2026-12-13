use std::collections::BTreeMap;

use engine_assets::AssetPath;
use engine_gameplay::ItemDefinition;
use engine_scene::{
    Inventory, InventoryError, ItemPickup, ItemStack, PrefabAsset, Scene, SceneError,
    ScriptPropValue, Uuid, valid_inventory_name,
};
use glam::Vec3;
use mlua::{AnyUserData, Lua, Table, UserData, UserDataMethods, Value};

use crate::{
    EntityHandle, GameApi, ScriptContext,
    api::{read_context, with_context},
    commands::Mutation,
    state_value::{capture_value, restore_value},
};

/// Names and stable entity IDs never keep a scene or a Lua VM alive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InventoryHandle {
    Game(String),
    Entity(Uuid),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ItemApiError {
    #[error("inventory no longer exists")]
    Stale,
    #[error("inventory stack changed before the drop was applied")]
    Changed,
    #[error("unknown item {0:?}")]
    Unknown(String),
    #[error("item count must be between 1 and {0} for a single pickup")]
    PickupCount(u32),
    #[error(transparent)]
    Inventory(#[from] InventoryError),
    #[error(transparent)]
    Scene(#[from] SceneError),
}

impl InventoryHandle {
    pub(crate) fn read<T>(
        &self,
        scene: &Scene,
        inventories: &BTreeMap<String, Inventory>,
        read: impl FnOnce(&Inventory) -> T,
    ) -> Result<T, ItemApiError> {
        match self {
            Self::Game(name) => inventories.get(name).map(read).ok_or(ItemApiError::Stale),
            Self::Entity(uuid) => {
                let entity = scene.entity_by_uuid(*uuid).ok_or(ItemApiError::Stale)?;
                let inventory = scene
                    .component::<Inventory>(entity)
                    .ok_or(ItemApiError::Stale)?;
                Ok(read(&inventory))
            }
        }
    }

    pub(crate) fn snapshot(&self, ctx: &ScriptContext) -> Result<Inventory, ItemApiError> {
        self.read(&ctx.scene, &ctx.game.inventories, Inventory::clone)
    }

    pub(crate) fn write(
        &self,
        scene: &mut Scene,
        inventories: &mut BTreeMap<String, Inventory>,
        replacement: Inventory,
    ) -> Result<(), ItemApiError> {
        match self {
            Self::Game(name) => {
                *inventories.get_mut(name).ok_or(ItemApiError::Stale)? = replacement;
            }
            Self::Entity(uuid) => {
                let entity = scene.entity_by_uuid(*uuid).ok_or(ItemApiError::Stale)?;
                scene.set_inventory(entity, replacement)?;
            }
        }
        Ok(())
    }

    fn replace(&self, ctx: &mut ScriptContext, inventory: Inventory) -> Result<(), ItemApiError> {
        self.write(&mut ctx.scene, &mut ctx.game.inventories, inventory)
    }
}

impl UserData for InventoryHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "add",
            |lua, handle, (id, n, state): (String, Value, Value)| {
                let n = count(n)?;
                let state = match state {
                    Value::Nil => None,
                    state @ Value::Table(_) => Some(
                        capture_value(lua, state, "inventory", "state")
                            .map_err(mlua::Error::external)?,
                    ),
                    _ => return Err(mlua::Error::runtime("item state must be a table or nil")),
                };
                with_context(lua, |ctx| {
                    let limit = stack_limit(&ctx.game, &id).map_err(mlua::Error::external)?;
                    let mut inventory = handle.snapshot(ctx).map_err(mlua::Error::external)?;
                    let added = inventory
                        .add(&id, n, state, limit)
                        .map_err(mlua::Error::external)?;
                    handle
                        .replace(ctx, inventory)
                        .map_err(mlua::Error::external)?;
                    Ok(added)
                })
            },
        );
        methods.add_method("remove", |lua, handle, (id, n): (String, Value)| {
            let n = count(n)?;
            with_context(lua, |ctx| {
                let mut inventory = handle.snapshot(ctx).map_err(mlua::Error::external)?;
                let removed = inventory.remove(&id, n);
                handle
                    .replace(ctx, inventory)
                    .map_err(mlua::Error::external)?;
                Ok(removed)
            })
        });
        methods.add_method("count", |lua, handle, id: String| {
            read_context(lua, |ctx| {
                handle
                    .read(&ctx.scene, &ctx.game.inventories, |inventory| {
                        inventory.count(&id)
                    })
                    .map_err(mlua::Error::external)
            })
        });
        methods.add_method("stacks", |lua, handle, ()| {
            let inventory = read_context(lua, |ctx| {
                handle.snapshot(ctx).map_err(mlua::Error::external)
            })?;
            let list = lua.create_table_with_capacity(inventory.stacks.len(), 0)?;
            for (index, stack) in inventory.stacks.iter().enumerate() {
                list.raw_set(index + 1, stack_table(lua, stack)?)?;
            }
            Ok(list)
        });
        methods.add_method(
            "move",
            |lua, handle, (index, target, n): (Value, AnyUserData, Value)| {
                let (index, n) = (stack_index(index)?, count(n)?);
                let target = target.borrow::<Self>()?.clone();
                with_context(lua, |ctx| {
                    // Both inventories must exist and the operation must be
                    // valid before either live inventory is touched.
                    let mut from = handle.snapshot(ctx).map_err(mlua::Error::external)?;
                    let mut to = target.snapshot(ctx).map_err(mlua::Error::external)?;
                    let row = from.stack_for(index, n).map_err(mlua::Error::external)?;
                    if handle == &target {
                        return Ok(0);
                    }
                    let limit = stack_limit(&ctx.game, &row.id).map_err(mlua::Error::external)?;
                    let moved = from
                        .move_to(index, &mut to, n, limit)
                        .map_err(mlua::Error::external)?;
                    target.replace(ctx, to).map_err(mlua::Error::external)?;
                    handle.replace(ctx, from).map_err(mlua::Error::external)?;
                    Ok(moved)
                })
            },
        );
    }
}

pub(crate) fn install_entity<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("inventory", |lua, entity, ()| {
        read_context(lua, |ctx| {
            Ok(ctx
                .scene
                .entity_by_uuid(entity.0)
                .filter(|entity| ctx.scene.component::<Inventory>(*entity).is_some())
                .map(|_| InventoryHandle::Entity(entity.0)))
        })
    });
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let inventory = lua.create_table()?;
    inventory.raw_set(
        "game",
        lua.create_function(|lua, name: String| {
            if !valid_inventory_name(&name) {
                return Err(mlua::Error::runtime(
                    "inventory name must be 1–64 ASCII letters, digits, underscores or hyphens",
                ));
            }
            with_context(lua, |ctx| {
                if !ctx.game.inventories.contains_key(&name) {
                    ctx.game
                        .inventories
                        .insert(name.clone(), Inventory::default());
                }
                Ok(InventoryHandle::Game(name))
            })
        })?,
    )?;
    inventory.set_readonly(true);
    let items = lua.create_table()?;
    items.raw_set(
        "get",
        lua.create_function(|lua, id: String| {
            read_context(lua, |ctx| {
                ctx.game
                    .items
                    .get(&id)
                    .map(|item| item_table(lua, &id, item))
                    .transpose()
            })
        })?,
    )?;
    items.raw_set(
        "list",
        lua.create_function(|lua, tag: Option<String>| {
            read_context(lua, |ctx| {
                let list = lua.create_table()?;
                let mut index = 1;
                for (id, item) in ctx.game.items.iter() {
                    if tag.as_ref().is_none_or(|tag| item.tags.contains(tag)) {
                        list.raw_set(index, item_table(lua, id, item)?)?;
                        index += 1;
                    }
                }
                Ok(list)
            })
        })?,
    )?;
    items.raw_set(
        "spawn",
        lua.create_function(|lua, (id, position, n): (String, Table, Value)| {
            let n = if matches!(n, Value::Nil) {
                1
            } else {
                count(n)?
            };
            let position = world_position(&position)?;
            with_context(lua, |ctx| {
                spawn(
                    ctx,
                    ItemStack {
                        id,
                        count: n,
                        state: None,
                    },
                    position,
                    None,
                )
            })
        })?,
    )?;
    items.raw_set(
        "drop",
        lua.create_function(
            |lua, (inventory, index, n, position): (AnyUserData, Value, Value, Table)| {
                let inventory = inventory.borrow::<InventoryHandle>()?.clone();
                let (index, n, position) =
                    (stack_index(index)?, count(n)?, world_position(&position)?);
                with_context(lua, |ctx| {
                    let item = inventory
                        .read(&ctx.scene, &ctx.game.inventories, |from| {
                            from.stack_for(index, n)
                        })
                        .map_err(mlua::Error::external)?
                        .map_err(mlua::Error::external)?;
                    spawn(ctx, item, position, Some((inventory, index)))
                })
            },
        )?,
    )?;
    items.raw_set(
        "pick_up",
        lua.create_function(|lua, (entity, inventory): (AnyUserData, AnyUserData)| {
            let entity = *entity.borrow::<EntityHandle>()?;
            let target = inventory.borrow::<InventoryHandle>()?.clone();
            with_context(lua, |ctx| {
                pickup(ctx, entity, &target).map_err(mlua::Error::external)
            })
        })?,
    )?;
    items.set_readonly(true);
    lua.globals().raw_set("Inventory", inventory)?;
    lua.globals().raw_set("Items", items)
}

fn pickup(
    ctx: &mut ScriptContext,
    source: EntityHandle,
    target: &InventoryHandle,
) -> Result<u32, ItemApiError> {
    let Some(entity) = ctx.scene.entity_by_uuid(source.0) else {
        return Ok(0);
    };
    let Some(item) = ctx
        .scene
        .component::<ItemPickup>(entity)
        .map(|pickup| pickup.0.clone())
    else {
        return Ok(0);
    };
    if let InventoryHandle::Entity(uuid) = target {
        let mut cursor = ctx.scene.entity_by_uuid(*uuid);
        while let Some(child) = cursor {
            if child == entity {
                return Ok(0);
            }
            cursor = ctx.scene.parent(child);
        }
    }
    let limit = stack_limit(&ctx.game, &item.id)?;
    if item.count == 0 || item.count > limit {
        return Err(ItemApiError::PickupCount(limit));
    }
    let mut updated = target.snapshot(ctx)?;
    updated.add_exact(&item, limit)?;
    target.replace(ctx, updated)?;
    // Mark it consumed immediately, so a second script cannot duplicate it.
    // The structural removal follows the ordinary end-of-hook command path.
    ctx.scene.remove_item_pickup(entity)?;
    ctx.commands.queue_or_apply(
        &mut ctx.scene,
        source.0,
        Some(entity),
        Mutation::Destroy,
        ctx.fixed_hook,
    )?;
    Ok(item.count)
}

fn spawn(
    ctx: &mut ScriptContext,
    stack: ItemStack,
    position: Vec3,
    drop: Option<(InventoryHandle, usize)>,
) -> mlua::Result<EntityHandle> {
    let definition = ctx
        .game
        .items
        .get(&stack.id)
        .ok_or_else(|| mlua::Error::external(ItemApiError::Unknown(stack.id.clone())))?;
    if stack.count == 0 || stack.count > definition.stack {
        return Err(mlua::Error::external(ItemApiError::PickupCount(
            definition.stack,
        )));
    }
    let root = ctx
        .prefab_root
        .as_deref()
        .ok_or_else(|| mlua::Error::runtime("world items require a project simulation"))?;
    let path = definition
        .world
        .parse::<AssetPath>()
        .map_err(mlua::Error::external)?;
    let prefab = PrefabAsset::load(&path, root).map_err(mlua::Error::external)?;
    let mut transform = prefab.root_transform().map_err(mlua::Error::external)?;
    transform.position = position;
    let world_item = WorldItem { stack, drop };
    Ok(EntityHandle(ctx.commands.reserve_world_item(
        &ctx.scene,
        path,
        prefab,
        transform,
        ctx.current_script,
        world_item,
    )))
}

pub(crate) struct WorldItem {
    pub(crate) stack: ItemStack,
    drop: Option<(InventoryHandle, usize)>,
}

impl WorldItem {
    /// Reserve the inventory mutation on a copy. Nothing is consumed if the
    /// prefab is invalid, a prior command has changed the source, or spawn fails.
    pub(crate) fn stage_drop(
        &self,
        scene: &Scene,
        game: &GameApi,
    ) -> Result<Option<(&InventoryHandle, Inventory)>, ItemApiError> {
        let Some((handle, index)) = &self.drop else {
            return Ok(None);
        };
        let mut inventory = handle.read(scene, &game.inventories, Inventory::clone)?;
        let candidate = inventory.stack_for(*index, self.stack.count)?;
        if candidate != self.stack {
            return Err(ItemApiError::Changed);
        }
        inventory.take_stack(*index, self.stack.count)?;
        Ok(Some((handle, inventory)))
    }
}

fn stack_limit(game: &GameApi, id: &str) -> Result<u32, ItemApiError> {
    game.items
        .get(id)
        .map(|item| item.stack)
        .ok_or_else(|| ItemApiError::Unknown(id.to_owned()))
}

fn count(value: Value) -> mlua::Result<u32> {
    let number = match value {
        Value::Integer(value) => value as f64,
        Value::Number(value) => value,
        _ => f64::NAN,
    };
    if !(0.0..=f64::from(u32::MAX)).contains(&number) || number.fract() != 0.0 {
        return Err(mlua::Error::runtime(
            "count must be a whole unsigned 32-bit number",
        ));
    }
    Ok(number as u32)
}

pub(crate) fn stack_index(value: Value) -> mlua::Result<usize> {
    count(value)?
        .checked_sub(1)
        .map(|index| index as usize)
        .ok_or_else(|| mlua::Error::runtime("inventory indices start at 1"))
}

fn world_position(table: &Table) -> mlua::Result<Vec3> {
    let coordinate = |name, index| -> mlua::Result<f32> {
        match table.raw_get::<Option<f32>>(name)? {
            Some(value) => Ok(value),
            None => table.raw_get(index),
        }
    };
    let position = Vec3::new(
        coordinate("x", 1)?,
        coordinate("y", 2)?,
        coordinate("z", 3)?,
    );
    if !position.is_finite() {
        return Err(mlua::Error::runtime("world item position must be finite"));
    }
    Ok(position)
}

pub(crate) fn stack_table(lua: &Lua, stack: &ItemStack) -> mlua::Result<Table> {
    let value = lua.create_table_with_capacity(0, 3)?;
    value.raw_set("id", stack.id.as_str())?;
    value.raw_set("count", stack.count)?;
    if let Some(state) = &stack.state {
        value.raw_set("state", restore_value(lua, state)?)?;
    }
    Ok(value)
}

fn item_table(lua: &Lua, id: &str, definition: &ItemDefinition) -> mlua::Result<Table> {
    let item = lua.create_table_with_capacity(0, 8)?;
    item.raw_set("id", id)?;
    item.raw_set("name", definition.name.as_str())?;
    item.raw_set("description", definition.description.as_str())?;
    item.raw_set("icon", definition.icon.as_str())?;
    item.raw_set("world", definition.world.as_str())?;
    item.raw_set("stack", definition.stack)?;
    item.raw_set(
        "tags",
        lua.create_sequence_from(definition.tags.iter().map(String::as_str))?,
    )?;
    let props = lua.create_table_with_capacity(0, definition.props.len())?;
    for (name, prop) in &definition.props {
        let value = match prop {
            ScriptPropValue::Bool(value) => Value::Boolean(*value),
            ScriptPropValue::Number(value) => Value::Number(*value),
            ScriptPropValue::String(value) | ScriptPropValue::Asset(value) => {
                Value::String(lua.create_string(value)?)
            }
            ScriptPropValue::Entity(Some(uuid)) => {
                Value::UserData(lua.create_userdata(EntityHandle(*uuid))?)
            }
            ScriptPropValue::Entity(None) => Value::Nil,
        };
        props.raw_set(name.as_str(), value)?;
    }
    item.raw_set("props", props)?;
    if let Some(equip) = &definition.equip {
        let worn = lua.create_table_with_capacity(0, 3)?;
        worn.raw_set("slot", equip.slot.as_str())?;
        worn.raw_set("model", equip.model.as_str())?;
        worn.raw_set("bone", equip.bone.as_str())?;
        item.raw_set("equip", worn)?;
    }
    Ok(item)
}
