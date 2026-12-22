use engine_scene::{AnimationOverlay, AnimationPlayback, Entity};
use mlua::{AnyUserData, FromLua, Lua, Table, UserDataMethods, Value};

use crate::api::{EntityHandle, ScriptContext, read_context, with_context};

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method(
        "play_animation",
        |lua, handle, (name, fade, speed, looping): (mlua::String, Option<f32>, Option<f32>, Option<bool>)| {
            let name = name.to_str()?;
            with_context(lua, |context| {
                let entity = live(context, *handle)?;
                context
                    .scene
                    .play_animation(entity, &name, fade.unwrap_or(0.0), speed, looping)
                    .map_err(mlua::Error::external)
            })
        },
    );
    methods.add_method("animation", |lua, handle, ()| {
        read_context(lua, |context| {
            let entity = context.scene.entity_by_uuid(handle.0);
            entity
                .and_then(|entity| context.scene.animation(entity))
                .map(|playback| playback_table(lua, &playback))
                .transpose()
        })
    });
    methods.add_method("set_animation_time", |lua, handle, seconds: f32| {
        with_context(lua, |context| {
            let entity = live(context, *handle)?;
            context
                .scene
                .set_animation_time(entity, seconds)
                .map_err(mlua::Error::external)
        })
    });
    methods.add_method(
        "play_overlay",
        |lua, handle, (name, options): (mlua::String, Option<Table>)| {
            let name = name.to_str()?;
            let mut bone = None;
            let mut overlay = AnimationOverlay::default();
            for pair in options.iter().flat_map(Table::pairs::<mlua::String, Value>) {
                let (key, value) = pair?;
                match &*key.to_str()? {
                    "bone" => bone = Some(mlua::String::from_lua(value, lua)?),
                    "fade_in" => overlay.fade_in = f32::from_lua(value, lua)?,
                    "fade_out" => overlay.fade_out = f32::from_lua(value, lua)?,
                    "speed" => overlay.speed = f32::from_lua(value, lua)?,
                    "loop" => overlay.looping = bool::from_lua(value, lua)?,
                    key => {
                        return Err(mlua::Error::runtime(format!(
                            "unknown overlay option {key:?}; expected bone, fade_in, fade_out, speed or loop"
                        )));
                    }
                }
            }
            let bone = bone.as_ref().map(mlua::String::to_str).transpose()?;
            overlay.bone = bone.as_deref();
            with_context(lua, |context| {
                let entity = live(context, *handle)?;
                context
                    .scene
                    .play_overlay(entity, &name, &overlay)
                    .map_err(mlua::Error::external)
            })
        },
    );
    methods.add_method("stop_overlay", |lua, handle, fade: Option<f32>| {
        with_context(lua, |context| {
            let entity = live(context, *handle)?;
            context
                .scene
                .stop_overlay(entity, fade)
                .map_err(mlua::Error::external)
        })
    });
    methods.add_method("overlay", |lua, handle, ()| {
        read_context(lua, |context| {
            let entity = context.scene.entity_by_uuid(handle.0);
            entity
                .and_then(|entity| context.scene.animation_overlay(entity))
                .map(|playback| playback_table(lua, &playback))
                .transpose()
        })
    });
    methods.add_method("set_animation_speed", |lua, handle, speed: f32| {
        with_context(lua, |context| {
            let entity = live(context, *handle)?;
            context
                .scene
                .set_animation_speed(entity, speed)
                .map_err(mlua::Error::external)
        })
    });
    methods.add_method(
        "attach_to",
        |lua, handle, (owner, bone): (AnyUserData, mlua::String)| {
            let owner = owner.borrow::<EntityHandle>()?.0;
            let bone = bone.to_str()?;
            with_context(lua, |context| {
                let entity = live(context, *handle)?;
                context
                    .scene
                    .attach_to_bone(entity, owner, &bone)
                    .map_err(mlua::Error::external)
            })
        },
    );
    methods.add_method("detach", |lua, handle, ()| {
        with_context(lua, |context| {
            let entity = live(context, *handle)?;
            context
                .scene
                .detach_from_bone(entity)
                .map_err(mlua::Error::external)
        })
    });
}

fn playback_table(lua: &Lua, playback: &AnimationPlayback) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 4)?;
    table.set("name", playback.name.as_str())?;
    table.set("time", playback.time)?;
    table.set("speed", playback.speed)?;
    table.set("loop", playback.looping)?;
    Ok(table)
}

fn live(context: &ScriptContext, handle: EntityHandle) -> mlua::Result<Entity> {
    context
        .scene
        .entity_by_uuid(handle.0)
        .ok_or_else(|| mlua::Error::runtime(format!("animation: no live entity {}", handle.0)))
}
