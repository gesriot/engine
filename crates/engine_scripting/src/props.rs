use std::{collections::BTreeMap, io, path::Path};

use engine_assets::AssetPath;
use engine_scene::{Scene, SceneError, SceneFile, ScriptComponent, ScriptPropValue, Uuid};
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

/// Freeze only an inherited entity reference that would change when a
/// prefab is expanded to regular scene entities. The caller may serialize the
/// result into a game snapshot or apply it to the unpacked document. The live
/// scene and the author's other property overrides are not modified.
pub fn materialize_prefab_entity_defaults(
    scene: &Scene,
    owner: Uuid,
    script: &ScriptComponent,
    assets_root: &Path,
) -> Result<Option<ScriptComponent>, ScriptingError> {
    if scene
        .entity_by_uuid(owner)
        .and_then(|entity| scene.prefab_node(entity))
        .is_none()
        || parse_script_path(&script.path).is_err()
    {
        return Ok(None);
    }
    let schema = read_script_props(assets_root, &script.path)?;
    Ok(materialized_defaults(scene, owner, script, &schema))
}

/// Preserve effective template-local defaults in a flattened snapshot without
/// changing the corresponding live components. A broken sidecar is a content
/// warning, not a reason to reject a save of an otherwise playable world.
pub fn materialize_flattened_prefab_defaults(
    scene: &Scene,
    file: &mut SceneFile,
    assets_root: &Path,
) -> Result<(), SceneError> {
    let mut schemas = BTreeMap::new();
    for record in &mut file.entities {
        let Some(value) = record.components.get_mut("ScriptComponent") else {
            continue;
        };
        let Some(entity) = scene.entity_by_uuid(record.uuid) else {
            continue;
        };
        if scene.prefab_node(entity).is_none() {
            continue;
        }
        let Some(script) = scene.component::<ScriptComponent>(entity) else {
            continue;
        };
        if !schemas.contains_key(&script.path) {
            let loaded = read_script_props(assets_root, &script.path).unwrap_or_else(|error| {
                tracing::warn!(path = %script.path, %error,
                    "Could not materialize inherited script properties in save");
                BTreeMap::new()
            });
            schemas.insert(script.path.clone(), loaded);
        }
        if let Some(script) =
            materialized_defaults(scene, record.uuid, &script, &schemas[&script.path])
        {
            let encoded = ron::to_string(&script)?;
            *value = ron::from_str(&encoded)?;
        }
    }
    Ok(())
}

fn materialized_defaults(
    scene: &Scene,
    owner: Uuid,
    script: &ScriptComponent,
    schema: &ScriptPropSchema,
) -> Option<ScriptComponent> {
    let mut materialized = None;
    for (name, default) in schema {
        let ScriptPropValue::Entity(Some(source)) = default else {
            continue;
        };
        let resolved = scene.resolve_prefab_reference(owner, *source);
        if *source != resolved && !script.props.contains_key(name) {
            materialized
                .get_or_insert_with(|| script.clone())
                .props
                .insert(name.clone(), ScriptPropValue::Entity(Some(resolved)));
        }
    }
    materialized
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
        scene: &Scene,
        uuid: Uuid,
        script_path: &str,
        schema: &ScriptPropSchema,
        overrides: &BTreeMap<String, ScriptPropValue>,
    ) -> mlua::Result<()> {
        self.props_values.clear()?;
        for (name, default) in schema {
            let overridden = overrides
                .get(name)
                .filter(|value| value.matches_default(default));
            let value = match overridden.unwrap_or(default) {
                ScriptPropValue::Bool(value) => Value::Boolean(*value),
                ScriptPropValue::Number(value) => Value::Number(*value),
                ScriptPropValue::String(value) => Value::String(lua.create_string(value)?),
                ScriptPropValue::Entity(Some(value)) => {
                    let resolved = if overridden.is_some() {
                        *value // Projected overrides already use live UUIDs.
                    } else {
                        scene.resolve_prefab_reference(uuid, *value)
                    };
                    Value::UserData(lua.create_userdata(EntityHandle(resolved))?)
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
