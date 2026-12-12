use engine_scene::Entity;
use mlua::{AnyUserData, UserDataMethods};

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
            let Some(playback) = context
                .scene
                .entity_by_uuid(handle.0)
                .and_then(|entity| context.scene.animation(entity))
            else {
                return Ok(None);
            };
            let table = lua.create_table_with_capacity(0, 4)?;
            table.set("name", playback.name.as_str())?;
            table.set("time", playback.time)?;
            table.set("speed", playback.speed)?;
            table.set("loop", playback.looping)?;
            Ok(Some(table))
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

fn live(context: &ScriptContext, handle: EntityHandle) -> mlua::Result<Entity> {
    context
        .scene
        .entity_by_uuid(handle.0)
        .ok_or_else(|| mlua::Error::runtime(format!("animation: no live entity {}", handle.0)))
}
