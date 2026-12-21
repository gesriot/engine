use std::{cmp::Ordering, collections::HashSet, ffi::c_void};

use engine_gameplay::StateValue;
use mlua::{Lua, LuaSerdeExt, Table, Value};

use crate::{EntityHandle, ScriptingError};

// Bound recursion at the Lua boundary as well as at the RON reader.
const MAX_DEPTH: usize = 64;

pub(crate) fn capture_value(
    lua: &Lua,
    value: Value,
    owner: &str,
    path: &str,
) -> Result<StateValue, ScriptingError> {
    Capture {
        lua,
        owner,
        ancestors: HashSet::new(),
    }
    .value(value, path, 0)
}

struct Capture<'a> {
    lua: &'a Lua,
    owner: &'a str,
    ancestors: HashSet<*const c_void>,
}

impl Capture<'_> {
    fn value(
        &mut self,
        value: Value,
        path: &str,
        depth: usize,
    ) -> Result<StateValue, ScriptingError> {
        match value {
            Value::Table(table) => self.table(table, path, depth),
            Value::UserData(userdata) => {
                let handle = userdata.borrow::<EntityHandle>().map_err(|_| {
                    invalid(self.owner, path, "only EntityHandle userdata can be saved")
                })?;
                Ok(StateValue::Entity(handle.0))
            }
            value => portable_scalar(self.lua, value, self.owner, path),
        }
    }

    fn table(
        &mut self,
        table: Table,
        path: &str,
        depth: usize,
    ) -> Result<StateValue, ScriptingError> {
        if depth >= MAX_DEPTH {
            return Err(invalid(
                self.owner,
                path,
                "state tables are nested too deeply",
            ));
        }
        if table.metatable().is_some() {
            return Err(invalid(
                self.owner,
                path,
                "tables with metatables cannot be saved",
            ));
        }
        let pointer = table.to_pointer();
        if !self.ancestors.insert(pointer) {
            return Err(invalid(self.owner, path, "cyclic table"));
        }
        let mut entries = Vec::new();
        for entry in table.pairs::<Value, Value>() {
            let (key, value) = entry?;
            let child_path = match &key {
                Value::String(key) => {
                    let key = key
                        .to_str()
                        .map_err(|_| invalid(self.owner, path, "table key is not UTF-8"))?;
                    format!("{path}[{key:?}]")
                }
                Value::Boolean(value) => format!("{path}[{value}]"),
                Value::Integer(value) => format!("{path}[{value}]"),
                Value::Number(value) => format!("{path}[{value}]"),
                _ => {
                    return Err(invalid(
                        self.owner,
                        path,
                        "table keys must be booleans, numbers, or strings",
                    ));
                }
            };
            let key = portable_scalar(self.lua, key, self.owner, &child_path)?;
            let value = self.value(value, &child_path, depth + 1)?;
            entries.push((key, value));
        }
        self.ancestors.remove(&pointer);
        entries.sort_unstable_by(|(left, _), (right, _)| compare_keys(left, right));
        Ok(StateValue::Table(entries))
    }
}

fn portable_scalar(
    lua: &Lua,
    value: Value,
    owner: &str,
    path: &str,
) -> Result<StateValue, ScriptingError> {
    // Use mlua's serde bridge for ordinary Lua data. Tables and userdata
    // need an explicit walk for per-key errors and EntityHandle UUIDs.
    let result = match value {
        Value::Nil => return Ok(StateValue::Nil),
        Value::Boolean(_) => lua.from_value(value).map(StateValue::Bool),
        Value::Number(value) if !value.is_finite() => {
            return Err(invalid(owner, path, "number must be finite"));
        }
        Value::Integer(_) | Value::Number(_) => lua.from_value(value).map(StateValue::Number),
        Value::String(_) => lua.from_value(value).map(StateValue::String),
        Value::Vector(value) => {
            let value = [value.x(), value.y(), value.z()];
            if !value.iter().all(|part| part.is_finite()) {
                return Err(invalid(owner, path, "vector must be finite"));
            }
            return Ok(StateValue::Vector(value));
        }
        _ => {
            return Err(invalid(
                owner,
                path,
                format_args!("{} cannot be saved", value.type_name()),
            ));
        }
    };
    result.map_err(|error| invalid(owner, path, error))
}

fn compare_keys(left: &StateValue, right: &StateValue) -> Ordering {
    use StateValue::{Bool, Number, String};
    match (left, right) {
        (Bool(left), Bool(right)) => left.cmp(right),
        (Number(left), Number(right)) => left.total_cmp(right),
        (String(left), String(right)) => left.cmp(right),
        (Bool(_), _) | (Number(_), String(_)) => Ordering::Less,
        _ => Ordering::Greater,
    }
}

pub(crate) fn restore_value(lua: &Lua, value: &StateValue) -> mlua::Result<Value> {
    restore(lua, value, 0)
}

fn restore(lua: &Lua, value: &StateValue, depth: usize) -> mlua::Result<Value> {
    Ok(match value {
        StateValue::Nil => Value::Nil,
        StateValue::Bool(value) => lua.to_value(value)?,
        StateValue::Number(value) if value.is_finite() => lua.to_value(value)?,
        StateValue::Number(_) => return Err(mlua::Error::runtime("saved number is not finite")),
        StateValue::String(value) => lua.to_value(value)?,
        StateValue::Entity(uuid) => Value::UserData(lua.create_userdata(EntityHandle(*uuid))?),
        StateValue::Vector([x, y, z]) => Value::Vector(mlua::Vector::new(*x, *y, *z)),
        StateValue::Table(entries) => {
            if depth >= MAX_DEPTH {
                return Err(mlua::Error::runtime("saved tables are nested too deeply"));
            }
            let table = lua.create_table()?;
            for (key, value) in entries {
                if !matches!(
                    key,
                    StateValue::Bool(_) | StateValue::Number(_) | StateValue::String(_)
                ) {
                    return Err(mlua::Error::runtime("invalid saved table key"));
                }
                let key = restore(lua, key, depth + 1)?;
                if !matches!(table.raw_get::<Value>(key.clone())?, Value::Nil) {
                    return Err(mlua::Error::runtime("duplicate saved table key"));
                }
                let value = restore(lua, value, depth + 1)?;
                if matches!(value, Value::Nil) {
                    return Err(mlua::Error::runtime(
                        "a saved table entry cannot have a nil value",
                    ));
                }
                table.raw_set(key, value)?;
            }
            Value::Table(table)
        }
    })
}

fn invalid(owner: &str, path: &str, problem: impl std::fmt::Display) -> ScriptingError {
    ScriptingError::State {
        owner: owner.into(),
        key: path.into(),
        problem: problem.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vector_survives_saving_and_loading() -> anyhow::Result<()> {
        let lua = Lua::new();
        let value: Value = lua
            .load("{ home = vector.create(1.5, -2, 3), name = 'inn' }")
            .eval()?;
        let saved = capture_value(&lua, value, "test", "state")?;
        let text = ron::to_string(&saved)?;
        let restored: Value = restore_value(&lua, &ron::from_str(&text)?)?;
        lua.globals().set("restored", restored)?;
        let same: bool = lua
            .load("restored.home == vector.create(1.5, -2, 3) and restored.name == 'inn'")
            .eval()?;
        assert!(same, "{text}");
        let infinite: Value = lua.load("vector.create(math.huge, 0, 0)").eval()?;
        assert!(capture_value(&lua, infinite, "test", "state").is_err());
        Ok(())
    }
}
