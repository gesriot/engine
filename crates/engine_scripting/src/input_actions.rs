use engine_core::{ActionMap, InputState, Key};
use mlua::{Lua, Table};

use crate::api::{ScriptContext, with_context};

pub(crate) fn install_action_api(lua: &Lua, input: &Table) -> mlua::Result<()> {
    input.set(
        "action_pressed",
        lua.create_function(|lua, name: mlua::String| {
            read_action(lua, name, ActionMap::action_pressed)
        })?,
    )?;
    input.set(
        "action_just_pressed",
        lua.create_function(|lua, name: mlua::String| {
            read_action(lua, name, ActionMap::action_just_pressed)
        })?,
    )?;
    input.set(
        "action_just_released",
        lua.create_function(|lua, name: mlua::String| {
            read_action(lua, name, ActionMap::action_just_released)
        })?,
    )?;
    input.set(
        "axis",
        lua.create_function(|lua, name: mlua::String| read_action(lua, name, ActionMap::axis))?,
    )?;
    Ok(())
}

fn read_action<T: Default>(
    lua: &Lua,
    name: mlua::String,
    query: impl FnOnce(&ActionMap, &InputState<Key>, &str) -> Option<T>,
) -> mlua::Result<T> {
    let name = name.to_str()?;
    with_context(lua, |ctx: &mut ScriptContext| {
        if let Some(value) = query(&ctx.actions, ctx.script_input(), &name) {
            return Ok(value);
        }
        if !ctx.warned_actions.contains(&*name) {
            ctx.warned_actions.insert(name.to_owned());
            tracing::warn!(script = ?ctx.current_script, action = %name, "unknown input action or wrong kind");
        }
        Ok(T::default())
    })
}

#[cfg(test)]
mod tests {
    use engine_core::logging::LogBuffer;
    use engine_scene::Scene;
    use glam::Vec2;
    use tracing_subscriber::prelude::*;

    use super::*;

    #[test]
    fn actions_read_bindings_and_warn_once_per_unknown_name() -> anyhow::Result<()> {
        let lua = Lua::new();
        crate::api::install_api(&lua)?;
        let mut context = ScriptContext::new(Scene::new());
        context.input.press(Key::W);
        context.input.press(Key::Space);
        context.input.add_mouse_delta(Vec2::new(100.0, -50.0));
        lua.set_app_data(Some(context));
        let logs = LogBuffer::new(16);
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || {
            lua.load(
                r#"
                assert(Input.action_pressed("jump"))
                assert(Input.action_just_pressed("jump"))
                assert(Input.is_key_down("Space"))
                assert(Input.axis("move_y") == 1)
                assert(math.abs(Input.axis("look_x") - 0.2) < 0.000001)
                assert(math.abs(Input.axis("look_y") + 0.1) < 0.000001)
                assert(not Input.action_pressed("missing"))
                assert(not Input.action_just_pressed("missing"))
                assert(Input.axis("missing") == 0)
                assert(Input.axis("another_missing") == 0)
            "#,
            )
            .exec()
        })?;
        let entries = logs.snapshot();
        let warnings = entries
            .iter()
            .filter(|entry| {
                entry.level == tracing::Level::WARN
                    && entry.message.contains("unknown input action")
            })
            .count();
        assert_eq!(warnings, 2);

        // Resetting on capture loss applies equally to legacy and named input.
        with_context(&lua, |ctx| {
            ctx.input.reset();
            Ok(())
        })?;
        lua.load(
            r#"
            assert(not Input.is_key_down("Space"))
            assert(not Input.action_pressed("jump"))
            assert(not Input.action_just_pressed("jump"))
            assert(Input.axis("move_y") == 0)
        "#,
        )
        .exec()?;
        Ok(())
    }
}
