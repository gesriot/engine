use std::{collections::BTreeMap, io, path::Path};

use engine_assets::AssetPath;
use engine_scene::{ScriptPropValue, Uuid};
use mlua::{Function, Lua, Table, Value};

use crate::{
    EntityHandle, ScriptingError,
    source::{parse_script_path, read_source},
};

/// The named defaults in the optional .props.ron beside an attached script.
pub type ScriptPropSchema = BTreeMap<String, ScriptPropValue>;

/// Read editor metadata without executing script code or starting a watcher.
pub fn read_script_props(
    assets_root: &Path,
    script_path: &str,
) -> Result<ScriptPropSchema, ScriptingError> {
    let path = sidecar_path(&parse_script_path(script_path)?);
    parse_schema(&path, read_source(assets_root, &path))
}

pub(crate) fn sidecar_path(script: &AssetPath) -> AssetPath {
    let path = script.to_string();
    let (stem, _) = path
        .rsplit_once('.')
        .expect("an attached script path has its .luau extension");
    format!("{stem}.props.ron")
        .parse()
        .expect("a sidecar of a valid script has a valid asset path")
}

pub(crate) fn parse_schema(
    path: &AssetPath,
    bytes: io::Result<Vec<u8>>,
) -> Result<ScriptPropSchema, ScriptingError> {
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(ScriptingError::PropsRead {
                path: path.clone(),
                source,
            });
        }
    };
    let schema: ScriptPropSchema =
        ron::de::from_bytes(&bytes).map_err(|source| ScriptingError::PropsParse {
            path: path.clone(),
            source: Box::new(source),
        })?;
    for (name, value) in &schema {
        if name.is_empty() || name.chars().any(char::is_control) || !value.is_valid() {
            return Err(ScriptingError::InvalidProp {
                path: path.clone(),
                name: name.clone(),
            });
        }
    }
    Ok(schema)
}

pub(crate) fn readonly_error() -> mlua::Error {
    mlua::Error::runtime("self.props is read-only")
}

/// Create the shared rejection and forwarding callbacks once per VM.
pub(crate) fn make_writers(lua: &Lua) -> mlua::Result<(Function, Function)> {
    let reject_props = lua.create_function(|_, ()| Err::<(), _>(readonly_error()))?;
    let write_self = lua.create_function(|_, (proxy, key, value): (Table, Value, Value)| {
        if matches!(&key, Value::String(name) if name.as_bytes().as_ref() == b"props") {
            return Err(readonly_error());
        }
        proxy
            .metatable()
            .expect("a script self proxy is always created with a metatable")
            .raw_get::<Table>("__index")?
            .raw_set(key, value)
    })?;
    Ok((reject_props, write_self))
}

pub(crate) struct ScriptSelf {
    pub(crate) public: Table,
    pub(crate) values: Table,
    props_values: Table,
}

impl ScriptSelf {
    pub(crate) fn new(
        lua: &Lua,
        uuid: Uuid,
        reject_props: &Function,
        write_self: &Function,
    ) -> mlua::Result<Self> {
        let values = lua.create_table()?;
        let props_values = lua.create_table()?;
        values.raw_set("entity", lua.create_userdata(EntityHandle(uuid))?)?;
        values.raw_set("state", lua.create_table()?)?;
        values.raw_set("props", proxy(lua, &props_values, reject_props)?)?;
        Ok(Self {
            public: proxy(lua, &values, write_self)?,
            values,
            props_values,
        })
    }

    pub(crate) fn update_props(
        &self,
        lua: &Lua,
        uuid: Uuid,
        script_path: &str,
        schema: &ScriptPropSchema,
        overrides: &BTreeMap<String, ScriptPropValue>,
    ) -> mlua::Result<()> {
        self.props_values.clear()?;
        for (name, default) in schema {
            let value = overrides
                .get(name)
                .filter(|value| value.matches_default(default))
                .unwrap_or(default);
            let value = match value {
                ScriptPropValue::Bool(value) => Value::Boolean(*value),
                ScriptPropValue::Number(value) => Value::Number(*value),
                ScriptPropValue::String(value) => Value::String(lua.create_string(value)?),
                ScriptPropValue::Entity(Some(value)) => {
                    Value::UserData(lua.create_userdata(EntityHandle(*value))?)
                }
                ScriptPropValue::Entity(None) => Value::Nil,
                ScriptPropValue::Asset(value) => match value.parse::<AssetPath>() {
                    Ok(path) => Value::String(lua.create_string(path.to_string())?),
                    Err(_) => unreachable!("the selected asset value was validated before use"),
                },
            };
            self.props_values.raw_set(name.as_str(), value)?;
        }
        for (name, value) in overrides {
            let problem = match schema.get(name) {
                Some(default) if value.matches_default(default) => continue,
                Some(_) => "override has the wrong type or an invalid value",
                None => "no such property in the current schema",
            };
            tracing::warn!(entity = %uuid, path = %script_path, key = %name, %problem,
                "Unused script property override preserved");
        }
        Ok(())
    }
}

fn proxy(lua: &Lua, values: &Table, writer: &Function) -> mlua::Result<Table> {
    // Empty frozen proxy: ordinary assignments go through __newindex and get
    // the explicit error; rawset/table operations cannot bypass the freeze.
    let table = lua.create_table()?;
    let metatable = lua.create_table()?;
    metatable.raw_set("__index", values)?;
    metatable.raw_set("__newindex", writer)?;
    metatable.raw_set("__metatable", false)?;
    metatable.set_readonly(true);
    table.set_metatable(Some(metatable))?;
    table.set_readonly(true);
    Ok(table)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn absent_schema_is_empty_and_invalid_defaults_are_rejected() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let schema = root.path().join("guard.props.ron");
        assert!(read_script_props(root.path(), "guard.luau")?.is_empty());
        for invalid in [
            r#"{"invalid": Asset("../outside.ron")}"#,
            r#"{"invalid": Number(inf)}"#,
            r#"{"": Bool(false)}"#,
        ] {
            fs::write(&schema, invalid)?;
            assert!(matches!(
                read_script_props(root.path(), "guard.luau"),
                Err(ScriptingError::InvalidProp { .. })
            ));
        }
        fs::write(&schema, "broken syntax")?;
        assert!(matches!(
            read_script_props(root.path(), "guard.luau"),
            Err(ScriptingError::PropsParse { .. })
        ));
        assert!(read_script_props(root.path(), "../guard.luau").is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn schema_cannot_escape_the_asset_root_via_a_symlink() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::NamedTempFile::new()?;
        std::os::unix::fs::symlink(outside.path(), root.path().join("guard.props.ron"))?;
        let result = read_script_props(root.path(), "guard.luau");
        assert!(matches!(
            result,
            Err(ScriptingError::PropsRead { source, .. })
                if source.kind() == io::ErrorKind::PermissionDenied
        ));
        Ok(())
    }
}
