use engine_scene::{ColorGrading, Fog, PostProcess};
use mlua::{Lua, Table, UserDataMethods, Value};

use crate::api::{EntityHandle, read_context, with_context};

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("post_process", |lua, handle, ()| {
        read_context(lua, |context| {
            context
                .scene
                .entity_by_uuid(handle.0)
                .and_then(|entity| context.scene.post_process(entity))
                .map(|config| to_lua(lua, config))
                .transpose()
        })
    });
    methods.add_method("set_post_process", |lua, handle, patch: Value| {
        with_context(lua, |context| {
            let entity = context
                .scene
                .entity_by_uuid(handle.0)
                .ok_or_else(|| mlua::Error::runtime("post_process: entity is not live"))?;
            if matches!(patch, Value::Nil) {
                return context
                    .scene
                    .remove_post_process(entity)
                    .map_err(mlua::Error::external);
            }
            let Value::Table(patch) = patch else {
                return Err(mlua::Error::runtime("post_process must be a table or nil"));
            };
            let mut config = context.scene.post_process(entity).unwrap_or_default();
            named_fields(patch, "post_process", |key, value| match key {
                "bloom" => patch_section(
                    &mut config.bloom,
                    value,
                    "post_process.bloom",
                    |bloom, key, value| {
                        let field = match key {
                            "threshold" => &mut bloom.threshold,
                            "knee" => &mut bloom.knee,
                            "intensity" => &mut bloom.intensity,
                            "radius" => &mut bloom.radius,
                            _ => return Err(unknown("post_process.bloom", key)),
                        };
                        *field = number(value, "post_process.bloom", key)?;
                        Ok(())
                    },
                ),
                "fog" => patch_section(&mut config.fog, value, "post_process.fog", patch_fog),
                "grading" => patch_section(
                    &mut config.grading,
                    value,
                    "post_process.grading",
                    patch_grading,
                ),
                _ => Err(unknown("post_process", key)),
            })?;
            // Commit only after every field has been accepted.
            context
                .scene
                .set_post_process(entity, config)
                .map_err(mlua::Error::external)
        })
    });
}

fn to_lua(lua: &Lua, config: PostProcess) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, 3)?;
    if let Some(bloom) = config.bloom {
        table.set(
            "bloom",
            lua.create_table_from([
                ("threshold", bloom.threshold),
                ("knee", bloom.knee),
                ("intensity", bloom.intensity),
                ("radius", bloom.radius),
            ])?,
        )?;
    }
    if let Some(fog) = config.fog {
        let section = lua.create_table_from([("density", fog.density), ("start", fog.start)])?;
        section.set("color", lua.create_sequence_from(fog.color)?)?;
        table.set("fog", section)?;
    }
    if let Some(grading) = config.grading {
        table.set(
            "grading",
            lua.create_table_from([
                ("temperature", grading.temperature),
                ("tint", grading.tint),
                ("saturation", grading.saturation),
                ("contrast", grading.contrast),
            ])?,
        )?;
    }
    Ok(table)
}

fn patch_section<T: Default>(
    section: &mut Option<T>,
    value: Value,
    path: &str,
    mut patch: impl FnMut(&mut T, &str, Value) -> mlua::Result<()>,
) -> mlua::Result<()> {
    match value {
        Value::Boolean(false) => {
            *section = None;
            Ok(())
        }
        Value::Table(entries) => {
            let section = section.get_or_insert_with(T::default);
            named_fields(entries, path, |key, value| patch(section, key, value))
        }
        _ => Err(mlua::Error::runtime(format!(
            "{path} must be a table or false"
        ))),
    }
}

fn patch_fog(fog: &mut Fog, key: &str, value: Value) -> mlua::Result<()> {
    const PATH: &str = "post_process.fog";
    match key {
        "color" => {
            let Value::Table(color) = value else {
                return Err(mlua::Error::runtime(
                    "post_process.fog.color must be a table with indices 1, 2, 3",
                ));
            };
            for pair in color.pairs::<Value, Value>() {
                let (index, value) = pair?;
                let (index, channel) = match index {
                    Value::Integer(1) => (0, "color[1]"),
                    Value::Integer(2) => (1, "color[2]"),
                    Value::Integer(3) => (2, "color[3]"),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "post_process.fog.color accepts only indices 1, 2, 3",
                        ));
                    }
                };
                fog.color[index] = number(value, PATH, channel)?;
            }
        }
        "density" => fog.density = number(value, PATH, key)?,
        "start" => fog.start = number(value, PATH, key)?,
        _ => return Err(unknown(PATH, key)),
    }
    Ok(())
}

fn patch_grading(grading: &mut ColorGrading, key: &str, value: Value) -> mlua::Result<()> {
    const PATH: &str = "post_process.grading";
    let field = match key {
        "temperature" => &mut grading.temperature,
        "tint" => &mut grading.tint,
        "saturation" => &mut grading.saturation,
        "contrast" => &mut grading.contrast,
        _ => return Err(unknown(PATH, key)),
    };
    *field = number(value, PATH, key)?;
    Ok(())
}

fn named_fields(
    table: Table,
    path: &str,
    mut f: impl FnMut(&str, Value) -> mlua::Result<()>,
) -> mlua::Result<()> {
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::String(key) = key else {
            return Err(mlua::Error::runtime(format!(
                "{path} field names must be strings"
            )));
        };
        let key = key
            .to_str()
            .map_err(|_| mlua::Error::runtime(format!("{path} field names must be valid UTF-8")))?;
        f(&key, value)?;
    }
    Ok(())
}

fn number(value: Value, path: &str, key: &str) -> mlua::Result<f32> {
    match value {
        Value::Integer(value) => Ok(value as f32),
        Value::Number(value) => Ok(value as f32),
        _ => Err(mlua::Error::runtime(format!(
            "{path}.{key} must be a number"
        ))),
    }
}

fn unknown(path: &str, key: &str) -> mlua::Error {
    mlua::Error::runtime(format!("unknown field {path}.{key}"))
}
