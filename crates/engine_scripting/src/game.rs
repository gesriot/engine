use std::collections::BTreeMap;

use engine_assets::AssetPath;
use engine_gameplay::{
    Clock, Fact, Facts, FactsCatalog, ItemCatalog, Journal, SlotStore, new_game_equipment,
    new_game_inventories, validate_slot,
};
use engine_scene::{EquipmentSlots, Inventory};
use mlua::{Lua, Table, Value};

use crate::api::{read_context, with_context};

/// Game operations that can only be applied at the end of a simulation tick.
#[derive(Debug, PartialEq, Eq)]
pub enum GameCommand {
    Save { slot: String, label: Option<String> },
    Load { slot: String },
    ChangeScene { path: AssetPath, spawn: String },
    NewGame,
}

/// Host-owned gameplay state lent to the VM together with the script phase.
pub struct GameApi {
    pub facts: Facts,
    pub clock: Clock,
    pub catalog: FactsCatalog,
    pub journal: Journal,
    pub commands: Vec<GameCommand>,
    pub store: Option<SlotStore>,
    pub items: ItemCatalog,
    pub inventories: BTreeMap<String, Inventory>,
    pub equipment: BTreeMap<String, EquipmentSlots>,
    pub equipment_slots: Vec<String>,
    pub(crate) equipment_changes: Vec<crate::equipment::EquipmentChange>,
}

impl Default for GameApi {
    fn default() -> Self {
        Self {
            facts: Facts::default(),
            clock: Clock::default(),
            catalog: FactsCatalog::default(),
            journal: Journal::default(),
            commands: Vec::new(),
            store: None,
            items: ItemCatalog::default(),
            inventories: new_game_inventories(),
            equipment: new_game_equipment(),
            equipment_slots: Vec::new(),
            equipment_changes: Vec::new(),
        }
    }
}

impl GameApi {
    pub fn pending_equipment_changes(&self) -> bool {
        !self.equipment_changes.is_empty()
    }
}

pub(crate) fn install_game_api(lua: &Lua) -> mlua::Result<Table> {
    let state = lua.create_table()?;
    state.raw_set(
        "get",
        lua.create_function(|lua, key: Value| {
            let key = string_argument(key, "fact key")?;
            let key = key.to_str()?;
            read_context(lua, |ctx| {
                if let Some(value) = ctx.game.clock.fact(&key) {
                    return Ok(Value::Number(value));
                }
                let fact = ctx
                    .game
                    .catalog
                    .get_fact(&ctx.game.facts, &key)
                    .map_err(mlua::Error::external)?;
                Ok(match fact {
                    None => Value::Nil,
                    Some(Fact::Bool(value)) => Value::Boolean(*value),
                    Some(Fact::Number(value)) => Value::Number(*value),
                    Some(Fact::String(value)) => Value::String(lua.create_string(value)?),
                })
            })
        })?,
    )?;
    state.raw_set(
        "set",
        lua.create_function(|lua, (key, value): (Value, Value)| {
            let key = string_argument(key, "fact key")?;
            let key = key.to_str()?;
            let value = match value {
                Value::Boolean(value) => Fact::Bool(value),
                Value::Integer(value) => Fact::Number(value as f64),
                Value::Number(value) => Fact::Number(value),
                Value::String(value) => Fact::String(value.to_str()?.to_owned()),
                _ => {
                    return Err(mlua::Error::runtime(
                        "State.set accepts only booleans, numbers, and strings",
                    ));
                }
            };
            with_context(lua, |ctx| {
                ctx.game
                    .catalog
                    .set_fact(&mut ctx.game.facts, &key, value)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    state.raw_set(
        "add",
        lua.create_function(|lua, (key, delta): (Value, Value)| {
            let key = string_argument(key, "fact key")?;
            let key = key.to_str()?;
            let delta = match delta {
                Value::Integer(value) => value as f64,
                Value::Number(value) => value,
                _ => return Err(mlua::Error::runtime("State.add requires a numeric delta")),
            };
            with_context(lua, |ctx| {
                ctx.game
                    .catalog
                    .add_fact(&mut ctx.game.facts, &key, delta)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    state.set_readonly(true);

    let game_state = lua.create_table()?;
    let game = lua.create_table()?;
    game.raw_set("state", &game_state)?;
    game.raw_set(
        "save",
        lua.create_function(|lua, (slot, label): (Value, Option<Value>)| {
            let slot = string_argument(slot, "save slot")?;
            let slot = slot.to_str()?;
            validate_slot(&slot).map_err(mlua::Error::external)?;
            let label = label
                .map(|label| {
                    let label = string_argument(label, "save label")?;
                    label.to_str().map(|label| label.to_owned())
                })
                .transpose()?;
            queue(
                lua,
                GameCommand::Save {
                    slot: slot.to_owned(),
                    label,
                },
            )
        })?,
    )?;
    game.raw_set(
        "load",
        lua.create_function(|lua, slot: Value| {
            let slot = string_argument(slot, "save slot")?;
            let slot = slot.to_str()?;
            validate_slot(&slot).map_err(mlua::Error::external)?;
            queue(
                lua,
                GameCommand::Load {
                    slot: slot.to_owned(),
                },
            )
        })?,
    )?;
    game.raw_set(
        "change_scene",
        lua.create_function(|lua, (path, spawn): (Value, Value)| {
            let path = string_argument(path, "scene path")?;
            let spawn = string_argument(spawn, "spawn name")?;
            let source = path.to_str()?;
            let path = source.parse::<AssetPath>().map_err(mlua::Error::external)?;
            if path.is_builtin() || source.contains('#') || !source.ends_with(".ron") {
                return Err(mlua::Error::runtime(format!(
                    "Game.change_scene needs an asset-relative .ron scene path, got {source:?}",
                )));
            }
            queue(
                lua,
                GameCommand::ChangeScene {
                    path,
                    spawn: spawn.to_str()?.to_owned(),
                },
            )
        })?,
    )?;
    game.raw_set(
        "new_game",
        lua.create_function(|lua, ()| queue(lua, GameCommand::NewGame))?,
    )?;
    game.raw_set(
        "list_saves",
        lua.create_function(|lua, ()| {
            read_context(lua, |ctx| {
                let saves = save_store(&ctx.game)?
                    .list()
                    .map_err(mlua::Error::external)?;
                let list = lua.create_table_with_capacity(saves.len(), 0)?;
                for (index, save) in saves.into_iter().enumerate() {
                    let row = lua.create_table_with_capacity(0, 4)?;
                    row.raw_set("slot", save.slot)?;
                    row.raw_set("label", save.label)?;
                    row.raw_set("saved_at", save.saved_at)?;
                    row.raw_set("scene", save.scene)?;
                    list.raw_set(index + 1, row)?;
                }
                Ok(list)
            })
        })?,
    )?;
    game.raw_set(
        "delete_save",
        lua.create_function(|lua, slot: Value| {
            let slot = string_argument(slot, "save slot")?;
            let slot = slot.to_str()?;
            read_context(lua, |ctx| {
                save_store(&ctx.game)?
                    .delete(&slot)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    crate::presentation::install_game_presentation(lua, &game)?;
    game.set_readonly(true);

    crate::clock::install_clock(lua)?;
    lua.globals().raw_set("State", state)?;
    lua.globals().raw_set("Game", game)?;
    Ok(game_state)
}

fn string_argument(value: Value, name: &str) -> mlua::Result<mlua::String> {
    match value {
        Value::String(value) => Ok(value),
        _ => Err(mlua::Error::runtime(format!("{name} must be a string"))),
    }
}

fn queue(lua: &Lua, command: GameCommand) -> mlua::Result<()> {
    with_context(lua, |ctx| {
        ctx.game.commands.push(command);
        Ok(())
    })
}

fn save_store(game: &GameApi) -> mlua::Result<&SlotStore> {
    game.store
        .as_ref()
        .ok_or_else(|| mlua::Error::runtime("this game has no project save directory"))
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use engine_gameplay::{GameSnapshot, SceneSnapshot, StateValue};
    use engine_scene::{Scene, SceneFile};

    use crate::ScriptContext;

    use super::*;

    #[test]
    fn lua_lists_metadata_and_deletes_a_project_slot() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = SlotStore::new(directory.path().join("saves"), "test".into());
        let scene = "scenes/test.ron";
        let snapshot = GameSnapshot {
            music: None,
            dialogue: Default::default(),
            journal: Journal::default(),
            clock: None,
            active_scene: scene.into(),
            scenes: [(
                scene.into(),
                SceneSnapshot {
                    scene: SceneFile {
                        version: 1,
                        entities: Vec::new(),
                    },
                    scripts: Default::default(),
                    velocities: Default::default(),
                    characters: Default::default(),
                    residents: Default::default(),
                    camera: None,
                    accumulator_seconds: 0.0,
                },
            )]
            .into(),
            facts: Facts::default(),
            game_state: StateValue::Table(Vec::new()),
            inventories: new_game_inventories(),
            equipment: new_game_equipment(),
        };
        store.save("quick", Some("Деревня"), &snapshot)?;

        let lua = Lua::new();
        install_game_api(&lua)?;
        let mut context = ScriptContext::new(Scene::new());
        context.game.store = Some(store.clone());
        lua.set_app_data(Some(context));
        lua.load(
            r#"
            local saves = Game.list_saves()
            assert(#saves == 1)
            assert(saves[1].slot == "quick" and saves[1].label == "Деревня")
            assert(saves[1].scene == "scenes/test.ron" and saves[1].saved_at > 0)
            Game.delete_save("quick")
            assert(#Game.list_saves() == 0)
        "#,
        )
        .exec()?;
        assert!(store.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn lua_clock_changes_time_and_scale_but_state_cannot_write_clock_facts() -> Result<()> {
        let lua = Lua::new();
        install_game_api(&lua)?;
        lua.set_app_data(Some(ScriptContext::new(Scene::new())));
        lua.load(
            r#"
            local start = Clock.time()
            assert(start.day == 1 and start.hour == 8 and start.minute == 0)
            assert(Clock.scale() == 30)
            Clock.set_scale(1.25)
            assert(Clock.scale() == 1.25)
            assert(not pcall(Clock.set_scale, -1))
            assert(not pcall(Clock.set_scale, "10"))
            assert(not pcall(Clock.advance, -0.5))
            assert(not pcall(Clock.advance, math.huge))
            Clock.advance(42.25)
            local now = Clock.time()
            assert(now.day == 3 and now.hour == 2 and now.minute == 15)
            assert(State.get("time.day") == now.day)
            assert(State.get("time.hour") == now.hour)
            assert(State.get("time.minute") == now.minute)
            assert(State.get("time.missing") == nil)
            for _, key in ipairs({ "time.day", "time.hour", "time.minute", "time.missing" }) do
                local ok, err = pcall(State.set, key, 100)
                assert(not ok and string.find(tostring(err), "read-only", 1, true))
                assert(not pcall(State.add, key, 2))
            end
            assert(Clock.time().hour == 2)
        "#,
        )
        .exec()?;
        let context = lua
            .remove_app_data::<Option<ScriptContext>>()
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("missing fixture context"))?;
        assert_eq!(
            context.game.facts.iter().count(),
            0,
            "derived facts aren't persisted"
        );
        Ok(())
    }

    #[test]
    fn facts_validate_and_game_commands_are_deferred() -> Result<()> {
        let lua = Lua::new();
        let game_state = install_game_api(&lua)?;
        lua.set_app_data(Some(ScriptContext::new(Scene::new())));
        lua.load(
            r#"
            assert(State.get("unknown") == nil)
            assert(State.add("counter", 3) == 3)
            assert(State.add("counter", -2) == 1)
            State.set("flag", true)
            State.set("label", "Деревня")
            assert(State.get("flag") and State.get("label") == "Деревня")
            assert(not pcall(State.add, "flag", 1))
            assert(not pcall(State.add, "counter", "1"))
            assert(not pcall(State.set, "bad", math.huge))
            assert(not pcall(State.set, "", 10))
            assert(not pcall(State.set, 10, true))
            assert(not pcall(State.set, "bad", {}))
            assert(not pcall(Game.save, "../outside"))
            assert(not pcall(Game.save, 10))
            assert(not pcall(Game.change_scene, "../outside.ron", "Start"))
            assert(not pcall(Game.change_scene, "scenes/home.ron#x", "Start"))
            Game.save("quick", "Деревня")
            Game.load("quick")
            Game.change_scene("scenes/home.ron", "Start")
            Game.new_game()
            Game.state.hook_finished = true
        "#,
        )
        .exec()?;
        let ctx = lua
            .remove_app_data::<Option<ScriptContext>>()
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("missing fixture context"))?;
        assert_eq!(ctx.game.facts.get("counter")?, Some(&Fact::Number(1.0)));
        assert_eq!(
            ctx.game.commands,
            [
                GameCommand::Save {
                    slot: "quick".into(),
                    label: Some("Деревня".into())
                },
                GameCommand::Load {
                    slot: "quick".into()
                },
                GameCommand::ChangeScene {
                    path: "scenes/home.ron".parse()?,
                    spawn: "Start".into()
                },
                GameCommand::NewGame,
            ]
        );
        assert!(game_state.raw_get::<bool>("hook_finished")?);
        Ok(())
    }
}
