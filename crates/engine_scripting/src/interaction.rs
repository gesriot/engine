use engine_scene::{Interactable, Interactor, Uuid};
use mlua::{Lua, Table};

use crate::api::{EntityHandle, read_context};

/// IDs selected by the simulation. No references into the ECS survive a hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InteractionTarget {
    pub actor: Uuid,
    pub target: Uuid,
}

pub(crate) fn install_interaction_api(lua: &Lua) -> mlua::Result<()> {
    let interaction = lua.create_table()?;
    interaction.set("current", lua.create_function(current)?)?;
    interaction.set_readonly(true);
    lua.globals().set("Interaction", interaction)
}

fn current(lua: &Lua, (): ()) -> mlua::Result<Option<Table>> {
    read_context(lua, |ctx| {
        let Some(selected) = ctx.interaction else {
            return Ok(None);
        };
        if ctx
            .scene
            .entity_by_uuid(selected.actor)
            .and_then(|entity| ctx.scene.component::<Interactor>(entity))
            .is_none()
        {
            return Ok(None);
        }
        let Some(target) = ctx
            .scene
            .entity_by_uuid(selected.target)
            .and_then(|entity| ctx.scene.component::<Interactable>(entity))
        else {
            return Ok(None);
        };
        let result = lua.create_table()?;
        result.set("target", EntityHandle(selected.target))?;
        result.set("verb", target.verb.as_str())?;
        result.set("hint", target.hint.as_str())?;
        Ok(Some(result))
    })
}
