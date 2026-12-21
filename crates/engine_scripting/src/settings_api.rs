use engine_core::{AxisBinding, MouseAxis};
use mlua::Lua;

use crate::api::{read_context, with_context};

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let api = lua.create_table()?;
    api.raw_set(
        "binding",
        lua.create_function(|lua, action: String| {
            read_context(lua, |ctx| {
                Ok(ctx
                    .presentation
                    .settings
                    .as_ref()
                    .and_then(|settings| settings.binding_label(&action)))
            })
        })?,
    )?;
    api.raw_set(
        "bindings",
        lua.create_function(|lua, action: String| {
            read_context(lua, |ctx| {
                let labels = ctx
                    .presentation
                    .settings
                    .as_ref()
                    .and_then(|settings| settings.bindings(&action))
                    .into_iter()
                    .flatten()
                    .copied()
                    .map(engine_project::binding_label);
                lua.create_sequence_from(labels)
            })
        })?,
    )?;
    api.raw_set(
        "axis_binding",
        lua.create_function(|lua, axis: String| {
            read_context(lua, |ctx| {
                let Some(binding) = ctx.actions.axes().get(&axis) else {
                    return Ok(None);
                };
                let details = lua.create_table()?;
                match *binding {
                    AxisBinding::Keys { negative, positive } => {
                        details.raw_set("kind", "keys")?;
                        details.raw_set("negative", negative.name())?;
                        details.raw_set("positive", positive.name())?;
                    }
                    AxisBinding::MouseDelta { axis, sensitivity } => {
                        details.raw_set("kind", "mouse_delta")?;
                        details.raw_set(
                            "axis",
                            match axis {
                                MouseAxis::X => "x",
                                MouseAxis::Y => "y",
                            },
                        )?;
                        details.raw_set("sensitivity", sensitivity)?;
                    }
                    AxisBinding::MouseWheel { sensitivity } => {
                        details.raw_set("kind", "mouse_wheel")?;
                        details.raw_set("sensitivity", sensitivity)?;
                    }
                }
                Ok(Some(details))
            })
        })?,
    )?;
    api.raw_set(
        "rebind",
        lua.create_function(|lua, action: String| {
            with_context(lua, |ctx| {
                if ctx.presentation.mode != crate::GameUiMode::Menu {
                    return Err(mlua::Error::runtime("Settings.rebind requires menu mode"));
                }
                if !ctx.actions.buttons().contains_key(&action) {
                    return Err(mlua::Error::runtime(format!(
                        "unknown button action {action:?}"
                    )));
                }
                ctx.presentation.rebind = Some(action);
                Ok(())
            })
        })?,
    )?;
    api.raw_set(
        "rebinding",
        lua.create_function(|lua, ()| {
            read_context(lua, |ctx| Ok(ctx.presentation.rebind.clone()))
        })?,
    )?;
    api.raw_set(
        "ui_scale",
        lua.create_function(|lua, ()| read_context(lua, |ctx| Ok(ctx.presentation.ui_scale())))?,
    )?;
    api.raw_set(
        "set_ui_scale",
        lua.create_function(|lua, scale: f32| {
            with_context(lua, |ctx| {
                settings(&mut ctx.presentation)?
                    .set_ui_scale(scale)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    api.raw_set(
        "axis_sensitivity",
        lua.create_function(|lua, axis: String| {
            with_context(lua, |ctx| {
                Ok(settings(&mut ctx.presentation)?.axis_sensitivity(&axis))
            })
        })?,
    )?;
    api.raw_set(
        "set_axis_sensitivity",
        lua.create_function(|lua, (axis, sensitivity): (String, f32)| {
            with_context(lua, |ctx| {
                let settings = settings(&mut ctx.presentation)?;
                settings
                    .set_axis_sensitivity(&axis, sensitivity)
                    .map_err(mlua::Error::external)?;
                ctx.actions = settings.actions().clone();
                Ok(())
            })
        })?,
    )?;
    api.raw_set(
        "reset",
        lua.create_function(|lua, ()| {
            with_context(lua, |ctx| {
                let settings = settings(&mut ctx.presentation)?;
                settings.reset().map_err(mlua::Error::external)?;
                ctx.actions = settings.actions().clone();
                ctx.presentation.apply_settings_language();
                ctx.presentation.cancel_rebind();
                Ok(())
            })
        })?,
    )?;
    api.set_readonly(true);
    lua.globals().raw_set("Settings", api)
}

fn settings(
    presentation: &mut crate::GamePresentation,
) -> mlua::Result<&mut engine_project::PlayerSettings> {
    presentation
        .settings
        .as_mut()
        .ok_or_else(|| mlua::Error::runtime("Settings needs a project"))
}
