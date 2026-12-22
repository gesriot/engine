//! Messages between the scripts of one scene. They live with its context: a
//! scene change or a loaded slot drops the ones still on the way.

use engine_gameplay::StateValue;
use engine_scene::Uuid;
use mlua::{UserDataMethods, Value};

use crate::{
    EntityHandle,
    api::{read_context, with_context},
    state_value::capture_value,
};

pub(crate) struct Message {
    pub(crate) to: Uuid,
    pub(crate) sender: Option<Uuid>,
    pub(crate) name: String,
    pub(crate) data: StateValue,
}

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("send", |lua, handle, (name, data): (String, Value)| {
        if name.is_empty() {
            return Err(mlua::Error::runtime("a message needs a name"));
        }
        let (sender, delivered) = read_context(lua, |ctx| {
            let known = ctx.scene.entity_by_uuid(handle.0).is_some();
            Ok((
                ctx.current_script,
                known || ctx.commands.is_reserved(handle.0),
            ))
        })?;
        // The receiver may have just been removed by somebody else.
        if !delivered {
            return Ok(());
        }
        // Data is copied now: later changes to a sent table stay local.
        let data = capture_value(lua, data, &format!("message {name:?}"), "data")
            .map_err(mlua::Error::external)?;
        with_context(lua, |ctx| {
            ctx.messages.push(Message {
                to: handle.0,
                sender,
                name,
                data,
            });
            Ok(())
        })
    });
}
