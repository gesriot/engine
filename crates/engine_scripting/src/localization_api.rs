use engine_localization::{LocArgs, LocValue};
use mlua::{Lua, Table, Value};

use crate::api::{read_context, with_context};

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let loc = lua.create_table()?;
    loc.raw_set(
        "t",
        lua.create_function(|lua, (key, args): (String, Option<Table>)| {
            let mut values = LocArgs::new();
            if let Some(args) = args {
                for pair in args.pairs::<String, Value>() {
                    let (name, value) = pair?;
                    let value = match value {
                        Value::Integer(n) => LocValue::Number(n as f64),
                        Value::Number(n) if n.is_finite() => LocValue::Number(n),
                        Value::String(s) => LocValue::Text(s.to_str()?.to_owned()),
                        // Fluent has no separate Boolean kind. String
                        // selectors [true]/[false] still work as expected.
                        Value::Boolean(value) => LocValue::Text(value.to_string()),
                        _ => {
                            return Err(mlua::Error::runtime(format!(
                                "Loc.t argument {name:?} must be text, a boolean, or a finite number"
                            )));
                        }
                    };
                    values.insert(name, value);
                }
            }
            with_context(lua, |ctx| {
                Ok(ctx.presentation.localization.as_mut().map_or_else(
                    || format!("⟦{key}⟧"),
                    |catalog| catalog.translate(&key, &values),
                ))
            })
        })?,
    )?;
    loc.raw_set(
        "language",
        lua.create_function(|lua, ()| {
            read_context(lua, |ctx| {
                Ok(ctx
                    .presentation
                    .localization
                    .as_ref()
                    .map(|catalog| catalog.current_language().to_string()))
            })
        })?,
    )?;
    loc.raw_set(
        "set_language",
        lua.create_function(|lua, language: String| {
            with_context(lua, |ctx| {
                let catalog = ctx
                    .presentation
                    .localization
                    .as_mut()
                    .ok_or_else(|| mlua::Error::runtime("Loc.set_language needs a project"))?;
                if let Some(settings) = &mut ctx.presentation.settings {
                    settings
                        .set_language(&language)
                        .map_err(mlua::Error::external)?;
                }
                catalog
                    .set_language(&language)
                    .map_err(mlua::Error::external)?;
                ctx.presentation.refresh_title();
                Ok(())
            })
        })?,
    )?;
    loc.set_readonly(true);
    lua.globals().raw_set("Loc", loc)
}
