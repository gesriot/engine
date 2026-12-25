use mlua::{Lua, Value};

use crate::api::{read_context, with_context};

pub(crate) fn install_clock(lua: &Lua) -> mlua::Result<()> {
    let clock = lua.create_table_with_capacity(0, 4)?;
    clock.raw_set(
        "time",
        lua.create_function(|lua, ()| {
            let time = read_context(lua, |ctx| Ok(ctx.game.clock.time()))?;
            let result = lua.create_table_with_capacity(0, 3)?;
            result.raw_set("day", time.day)?;
            result.raw_set("hour", time.hour)?;
            result.raw_set("minute", time.minute)?;
            Ok(result)
        })?,
    )?;
    clock.raw_set(
        "scale",
        lua.create_function(|lua, ()| read_context(lua, |ctx| Ok(ctx.game.clock.scale())))?,
    )?;
    clock.raw_set(
        "set_scale",
        lua.create_function(|lua, value: Value| {
            let scale = numeric_arg(value, "Clock.set_scale")?;
            with_context(lua, |ctx| {
                ctx.game
                    .clock
                    .set_scale(scale)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    clock.raw_set(
        "advance",
        lua.create_function(|lua, value: Value| {
            let hours = numeric_arg(value, "Clock.advance")?;
            with_context(lua, |ctx| {
                ctx.game.clock.advance(hours).map_err(mlua::Error::external)
            })
        })?,
    )?;
    clock.set_readonly(true);
    lua.globals().raw_set("Clock", clock)
}

fn numeric_arg(value: Value, method: &'static str) -> mlua::Result<f64> {
    match value {
        Value::Integer(value) => Ok(value as f64),
        Value::Number(value) => Ok(value),
        _ => Err(mlua::Error::runtime(format!("{method} requires a number"))),
    }
}
