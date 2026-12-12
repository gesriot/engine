use std::collections::BTreeMap;

use engine_gameplay::{Fact, JournalContent, JournalEntry, JournalStatus};
use engine_localization::{LocArgs, LocValue, Localization};
use mlua::{Lua, Table, Value};

use crate::api::{read_context, with_context};

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let journal = lua.create_table()?;
    journal.raw_set(
        "add",
        lua.create_function(|lua, (group, key, args): (String, String, Option<Table>)| {
            let args = parse_args(args)?;
            with_context(lua, |context| {
                context
                    .game
                    .journal
                    .add(&context.game.catalog, &group, &key, args)
                    .map(|id| id.to_string())
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    journal.raw_set(
        "set_status",
        lua.create_function(|lua, (group, status): (String, String)| {
            let status = JournalStatus::parse(&status).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown journal status {status:?}"))
            })?;
            with_context(lua, |context| {
                context
                    .game
                    .journal
                    .set_status(&context.game.catalog, &group, status)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    journal.raw_set(
        "add_note",
        lua.create_function(|lua, (group, text): (Option<String>, String)| {
            with_context(lua, |context| {
                context
                    .game
                    .journal
                    .add_note(&context.game.catalog, group.as_deref(), text)
                    .map(|id| id.to_string())
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    journal.raw_set(
        "edit",
        lua.create_function(|lua, (id, text): (String, String)| {
            let id = parse_id(&id)?;
            with_context(lua, |context| {
                context
                    .game
                    .journal
                    .edit(id, text)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    journal.raw_set(
        "revert",
        lua.create_function(|lua, id: String| {
            let id = parse_id(&id)?;
            with_context(lua, |context| {
                let journal = &mut context.game.journal;
                journal.revert(id).map_err(mlua::Error::external)?;
                let game = journal
                    .all_entries()
                    .iter()
                    .find(|entry| entry.id == id)
                    .and_then(|entry| match &entry.content {
                        JournalContent::Game { key, args, .. } => Some((key, args)),
                        JournalContent::Note(_) => None,
                    });
                Ok(game.map(|(key, args)| {
                    translate(&mut context.presentation.localization, key, args)
                }))
            })
        })?,
    )?;
    journal.raw_set(
        "remove",
        lua.create_function(|lua, id: String| {
            let id = parse_id(&id)?;
            with_context(lua, |context| {
                context
                    .game
                    .journal
                    .remove(id)
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    journal.raw_set(
        "groups",
        lua.create_function(|lua, ()| {
            with_context(lua, |context| {
                let result = lua.create_table()?;
                for (index, (id, status)) in context.game.journal.groups().enumerate() {
                    let row = lua.create_table_with_capacity(0, 3)?;
                    row.raw_set("id", id)?;
                    let key = context
                        .game
                        .catalog
                        .journal
                        .get(id)
                        .map_or(id, |group| group.title.as_str());
                    let title = translate(
                        &mut context.presentation.localization,
                        key,
                        &BTreeMap::new(),
                    );
                    row.raw_set("title", title)?;
                    row.raw_set("status", status.as_str())?;
                    result.raw_set(index + 1, row)?;
                }
                Ok(result)
            })
        })?,
    )?;
    journal.raw_set(
        "entries",
        lua.create_function(|lua, group: Option<String>| {
            with_context(lua, |context| {
                let result = lua.create_table()?;
                let entries = context.game.journal.entries(group.as_deref());
                for (index, entry) in entries.enumerate() {
                    result.raw_set(
                        index + 1,
                        entry_table(lua, &mut context.presentation.localization, entry)?,
                    )?;
                }
                Ok(result)
            })
        })?,
    )?;
    journal.raw_set(
        "unread",
        lua.create_function(|lua, ()| {
            read_context(lua, |context| Ok(context.game.journal.unread()))
        })?,
    )?;
    journal.raw_set(
        "mark_read",
        lua.create_function(|lua, ()| {
            with_context(lua, |context| {
                context.game.journal.mark_read();
                Ok(())
            })
        })?,
    )?;
    journal.set_readonly(true);
    lua.globals().raw_set("Journal", journal)
}

fn parse_id(id: &str) -> mlua::Result<u64> {
    id.parse()
        .map_err(|_| mlua::Error::runtime("expected a journal entry ID"))
}

fn parse_args(table: Option<Table>) -> mlua::Result<BTreeMap<String, Fact>> {
    let mut args = BTreeMap::new();
    if let Some(table) = table {
        for pair in table.pairs::<String, Value>() {
            let (name, value) = pair?;
            let value = match value {
                Value::Boolean(value) => Fact::Bool(value),
                Value::Number(value) if value.is_finite() => Fact::Number(value),
                Value::Integer(value) => Fact::Number(value as f64),
                Value::String(value) => Fact::String(value.to_str()?.to_owned()),
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "journal argument {name:?} must be a boolean, a finite number, or text"
                    )));
                }
            };
            args.insert(name, value);
        }
    }
    Ok(args)
}

fn entry_table(
    lua: &Lua,
    localization: &mut Option<Localization>,
    entry: &JournalEntry,
) -> mlua::Result<Table> {
    let result = lua.create_table_with_capacity(0, 5)?;
    result.raw_set("id", entry.id.to_string())?;
    match &entry.content {
        JournalContent::Game { key, args, edited } => {
            let original = translate(localization, key, args);
            result.raw_set("own", false)?;
            result.raw_set("edited", edited.is_some())?;
            if let Some(edited) = edited {
                result.raw_set("text", edited.as_str())?;
                result.raw_set("original", original)?;
            } else {
                result.raw_set("text", original)?;
            }
        }
        JournalContent::Note(text) => {
            result.raw_set("own", true)?;
            result.raw_set("edited", false)?;
            result.raw_set("text", text.as_str())?;
        }
    }
    Ok(result)
}

fn translate(
    localization: &mut Option<Localization>,
    key: &str,
    args: &BTreeMap<String, Fact>,
) -> String {
    let Some(catalog) = localization.as_mut() else {
        return format!("⟦{key}⟧");
    };
    let args: LocArgs = args
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Fact::Bool(value) => LocValue::Text(value.to_string()),
                Fact::Number(value) => LocValue::Number(*value),
                Fact::String(value) => LocValue::Text(value.clone()),
            };
            (name.clone(), value)
        })
        .collect();
    catalog.translate(key, &args)
}
