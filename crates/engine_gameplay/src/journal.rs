//! Portable journal state. Content decides what to record; the model neither
//! translates entries nor implements quest rules.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Fact, FactsCatalog};

const TEXT_LIMIT: usize = 64 * 1024;

/// Content-owned group status. Unseen groups may have a pending status, but are
/// not shown until the first entry arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalStatus {
    #[default]
    Active,
    Done,
    Failed,
}

impl JournalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "active" => Some(Self::Active),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum JournalContent {
    Game {
        key: String,
        args: BTreeMap<String, Fact>,
        edited: Option<String>,
    },
    Note(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalEntry {
    pub id: u64,
    pub group: Option<String>,
    pub content: JournalContent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Journal {
    next_id: u64,
    groups: Vec<String>,
    statuses: BTreeMap<String, JournalStatus>,
    entries: Vec<JournalEntry>,
    unread: usize,
}

impl Default for Journal {
    fn default() -> Self {
        Self {
            next_id: 1,
            groups: Vec::new(),
            statuses: BTreeMap::new(),
            entries: Vec::new(),
            unread: 0,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JournalError {
    #[error("unknown journal group {0:?}")]
    UnknownGroup(String),
    #[error("empty journal localization key or argument name")]
    EmptyName,
    #[error("journal argument {0:?} must have a finite numeric value")]
    NonFiniteArgument(String),
    #[error("journal text is {0} bytes; the limit is 65536")]
    TextTooLong(usize),
    #[error("no journal entry with ID {0}")]
    UnknownEntry(u64),
    #[error("cannot delete game journal entry {0}")]
    GameEntry(u64),
    #[error("journal note {0} does not have a game original")]
    NoOriginal(u64),
    #[error("journal entry IDs exhausted")]
    Exhausted,
    #[error("invalid journal snapshot: {0}")]
    InvalidSnapshot(&'static str),
}

impl Journal {
    /// Deduplicate the authored pair without changing its original arguments,
    /// its player's edit, its position, or the unread counter.
    pub fn add(
        &mut self,
        catalog: &FactsCatalog,
        group: &str,
        key: &str,
        args: BTreeMap<String, Fact>,
    ) -> Result<u64, JournalError> {
        check_group(catalog, group)?;
        check_name(key)?;
        check_args(&args)?;
        if let Some(id) = self.entries.iter().find_map(|entry| {
            (entry.group.as_deref() == Some(group)
                && matches!(&entry.content, JournalContent::Game { key: existing, .. } if existing == key))
                .then_some(entry.id)
        }) {
            return Ok(id);
        }
        let id = self.insert(
            Some(group),
            JournalContent::Game {
                key: key.to_owned(),
                args,
                edited: None,
            },
        )?;
        self.unread += 1;
        Ok(id)
    }

    pub fn add_note(
        &mut self,
        catalog: &FactsCatalog,
        group: Option<&str>,
        text: String,
    ) -> Result<u64, JournalError> {
        if let Some(group) = group {
            check_group(catalog, group)?;
        }
        check_text(&text)?;
        self.insert(group, JournalContent::Note(text))
    }

    fn insert(
        &mut self,
        group: Option<&str>,
        content: JournalContent,
    ) -> Result<u64, JournalError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(JournalError::Exhausted)?;
        if let Some(group) = group
            && !self.groups.iter().any(|name| name == group)
        {
            self.groups.push(group.to_owned());
        }
        self.entries.push(JournalEntry {
            id,
            group: group.map(str::to_owned),
            content,
        });
        Ok(id)
    }

    pub fn set_status(
        &mut self,
        catalog: &FactsCatalog,
        group: &str,
        status: JournalStatus,
    ) -> Result<(), JournalError> {
        check_group(catalog, group)?;
        if status == JournalStatus::Active {
            self.statuses.remove(group);
        } else {
            self.statuses.insert(group.to_owned(), status);
        }
        Ok(())
    }

    pub fn edit(&mut self, id: u64, text: String) -> Result<(), JournalError> {
        check_text(&text)?;
        match &mut self.entry_mut(id)?.content {
            JournalContent::Game { edited, .. } => *edited = Some(text),
            JournalContent::Note(note) => *note = text,
        }
        Ok(())
    }

    pub fn revert(&mut self, id: u64) -> Result<(), JournalError> {
        let JournalContent::Game { edited, .. } = &mut self.entry_mut(id)?.content else {
            return Err(JournalError::NoOriginal(id));
        };
        *edited = None;
        Ok(())
    }

    pub fn remove(&mut self, id: u64) -> Result<(), JournalError> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| JournalError::UnknownEntry(id))?;
        if !matches!(self.entries[index].content, JournalContent::Note(_)) {
            return Err(JournalError::GameEntry(id));
        }
        self.entries.remove(index);
        Ok(())
    }

    fn entry_mut(&mut self, id: u64) -> Result<&mut JournalEntry, JournalError> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| JournalError::UnknownEntry(id))?;
        Ok(&mut self.entries[index])
    }

    pub fn groups(&self) -> impl Iterator<Item = (&str, JournalStatus)> {
        self.groups.iter().map(|name| {
            (
                name.as_str(),
                self.statuses.get(name).copied().unwrap_or_default(),
            )
        })
    }

    /// The ungrouped section is requested with None, not all entries.
    pub fn entries<'a>(&'a self, group: Option<&'a str>) -> impl Iterator<Item = &'a JournalEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.group.as_deref() == group)
    }

    pub fn all_entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    pub fn unread(&self) -> usize {
        self.unread
    }

    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.next_id == 1
            && self.groups.is_empty()
            && self.statuses.is_empty()
            && self.entries.is_empty()
            && self.unread == 0
    }

    /// Validate stored values without requiring the original content catalog.
    /// A valid old save may still refer to groups removed by later content.
    pub fn validate(&self) -> Result<(), JournalError> {
        let mut groups = BTreeSet::new();
        for group in &self.groups {
            check_name(group)?;
            if !groups.insert(group.as_str()) {
                return Err(JournalError::InvalidSnapshot("duplicate group"));
            }
        }
        for group in self.statuses.keys() {
            check_name(group)?;
        }
        let mut max_id = 0;
        let mut authored = BTreeSet::new();
        for entry in &self.entries {
            if entry.id <= max_id {
                return Err(JournalError::InvalidSnapshot(
                    "entry IDs are not increasing",
                ));
            }
            max_id = entry.id;
            let group = entry.group.as_deref();
            if group.is_some_and(|group| !groups.contains(group)) {
                return Err(JournalError::InvalidSnapshot(
                    "entry belongs to an unseen group",
                ));
            }
            match &entry.content {
                JournalContent::Game { key, args, edited } => {
                    let group =
                        group.ok_or(JournalError::InvalidSnapshot("game entry has no group"))?;
                    check_name(key)?;
                    check_args(args)?;
                    if let Some(text) = edited {
                        check_text(text)?;
                    }
                    if !authored.insert((group, key.as_str())) {
                        return Err(JournalError::InvalidSnapshot("duplicate game entry"));
                    }
                }
                JournalContent::Note(note) => check_text(note)?,
            }
        }
        if self.next_id <= max_id || self.unread > authored.len() {
            return Err(JournalError::InvalidSnapshot(
                "invalid ID allocator or unread counter",
            ));
        }
        Ok(())
    }
}

fn check_group(catalog: &FactsCatalog, group: &str) -> Result<(), JournalError> {
    if catalog.journal.contains_key(group) {
        Ok(())
    } else {
        Err(JournalError::UnknownGroup(group.to_owned()))
    }
}

fn check_name(name: &str) -> Result<(), JournalError> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        Err(JournalError::EmptyName)
    } else {
        Ok(())
    }
}

fn check_args(args: &BTreeMap<String, Fact>) -> Result<(), JournalError> {
    for (name, value) in args {
        check_name(name)?;
        if matches!(value, Fact::Number(value) if !value.is_finite()) {
            return Err(JournalError::NonFiniteArgument(name.to_owned()));
        }
    }
    Ok(())
}

fn check_text(text: &str) -> Result<(), JournalError> {
    if text.len() > TEXT_LIMIT {
        Err(JournalError::TextTooLong(text.len()))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    fn catalog() -> Result<FactsCatalog> {
        Ok(ron::from_str(
            r#"(version: 1, journal: {
            "first": (title: "journal-first"),
            "second": (title: "journal-second"),
        })"#,
        )?)
    }

    #[test]
    fn game_entries_are_ordered_and_deduplicate_the_frozen_payload() -> Result<()> {
        let catalog = catalog()?;
        let mut journal = Journal::default();
        journal.set_status(&catalog, "first", JournalStatus::Failed)?;
        assert_eq!(journal.groups().next(), None);
        let id = journal.add(
            &catalog,
            "second",
            "line",
            [("value".into(), Fact::Number(3.0))].into(),
        )?;
        journal.edit(id, "Тут записано больше".into())?;
        assert_eq!(journal.unread(), 1);
        assert_eq!(
            journal.add(
                &catalog,
                "second",
                "line",
                [("value".into(), Fact::Number(9.0))].into()
            )?,
            id
        );
        let second = journal.add(&catalog, "first", "line", BTreeMap::new())?;
        assert!(second > id);
        assert_eq!(
            journal.groups().collect::<Vec<_>>(),
            [
                ("second", JournalStatus::Active),
                ("first", JournalStatus::Failed)
            ]
        );
        assert_eq!(
            journal
                .all_entries()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [id, second]
        );
        let entry = journal
            .entries(Some("second"))
            .next()
            .ok_or(JournalError::UnknownEntry(id))?;
        assert_eq!(
            entry.content,
            JournalContent::Game {
                key: "line".into(),
                args: [("value".into(), Fact::Number(3.0))].into(),
                edited: Some("Тут записано больше".into()),
            }
        );
        journal.mark_read();
        journal.revert(id)?;
        assert_eq!(journal.unread(), 0);
        assert!(matches!(
            journal.remove(id),
            Err(JournalError::GameEntry(_))
        ));
        Ok(())
    }

    #[test]
    fn personal_notes_keep_ids_text_and_group_membership_after_serialization() -> Result<()> {
        let catalog = catalog()?;
        let mut journal = Journal::default();
        let grouped = journal.add_note(&catalog, Some("second"), "Авторская запись".into())?;
        let text = "Я\nX".repeat(TEXT_LIMIT / 4);
        assert_eq!(text.len(), TEXT_LIMIT);
        let ungrouped = journal.add_note(&catalog, None, text.clone())?;
        assert!(journal.edit(ungrouped, format!("{text}x")).is_err());
        assert_eq!(journal.unread(), 0);
        let wire = ron::to_string(&journal)?;
        let mut restored: Journal = ron::from_str(&wire)?;
        restored.validate()?;
        assert_eq!(journal, restored);
        assert_eq!(
            restored.entries(None).next().map(|entry| &entry.content),
            Some(&JournalContent::Note(text))
        );
        restored.remove(grouped)?;
        restored.remove(ungrouped)?;
        assert!(restored.all_entries().is_empty());
        assert!(restored.add_note(&catalog, None, "Новое".into())? > ungrouped);
        Ok(())
    }
}
