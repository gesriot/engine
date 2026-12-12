use std::{
    collections::BTreeMap,
    fmt, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Fact, Facts, GameplayError, clock::is_clock_namespace};

pub const FACTS_FILE: &str = "facts.ron";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FactType {
    Bool,
    Number,
    String,
}

impl FactType {
    pub fn of(value: &Fact) -> Self {
        match value {
            Fact::Bool(_) => Self::Bool,
            Fact::Number(_) => Self::Number,
            Fact::String(_) => Self::String,
        }
    }
}

impl fmt::Display for FactType {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Bool => "Bool",
            Self::Number => "Number",
            Self::String => "String",
        })
    }
}

/// Authored journal group metadata. Runtime state stores the group ID, not
/// the translated title, so titles follow the current locale after loading.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JournalGroupDefinition {
    pub title: String,
}

/// Declared defaults do not have to be written to a save. Only explicit fact
/// changes and each NPC's explicit memory overrides are persisted.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FactsCatalog {
    pub version: u32,
    #[serde(default)]
    pub facts: BTreeMap<String, Fact>,
    #[serde(default)]
    pub speaker: BTreeMap<String, Fact>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub journal: BTreeMap<String, JournalGroupDefinition>,
}

impl Default for FactsCatalog {
    fn default() -> Self {
        Self {
            version: VERSION,
            facts: BTreeMap::new(),
            speaker: BTreeMap::new(),
            journal: BTreeMap::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FactsError {
    #[error("could not read fact catalog {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("fact catalog {0} resolves outside the project root")]
    EscapesProject(PathBuf),
    #[error("fact catalog {0} is not a regular file")]
    NotAFile(PathBuf),
    #[error("could not decode fact catalog {path}")]
    Parse {
        path: PathBuf,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("invalid fact catalog {path}")]
    InvalidCatalog {
        path: PathBuf,
        #[source]
        source: Box<Self>,
    },
    #[error("unsupported fact catalog version {0}")]
    Version(u32),
    #[error("invalid speaker memory name {0:?}: expected an identifier of up to 128 UTF-8 bytes")]
    MemoryName(String),
    #[error("invalid journal group ID {0:?}: expected 1–128 UTF-8 bytes and no control characters")]
    JournalGroupId(String),
    #[error("journal group {0:?} needs a nonempty localization key for its title")]
    JournalTitle(String),
    #[error("clock fact {0:?} is read-only and cannot be declared or changed")]
    ReadOnlyClockFact(String),
    #[error("unknown speaker memory variable {0:?}")]
    UnknownMemory(String),
    #[error("{domain} {key:?} requires {expected}, got {actual}")]
    Type {
        domain: &'static str,
        key: String,
        expected: FactType,
        actual: FactType,
    },
    #[error("{domain} {key:?} must contain a finite number")]
    NonFinite { domain: &'static str, key: String },
    #[error(transparent)]
    Gameplay(#[from] GameplayError),
}

impl FactsCatalog {
    pub fn read_project(project_root: &Path) -> Result<Self, FactsError> {
        Self::read(&project_root.join(FACTS_FILE))
    }

    /// A missing catalog is normal for pre-V2-6 or explicitly undeclared
    /// projects. Invalid catalog contents are never silently ignored.
    pub fn read(path: &Path) -> Result<Self, FactsError> {
        let io_error = |source| FactsError::Read {
            path: path.into(),
            source,
        };
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(io_error(source)),
        }
        let root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let root = root.canonicalize().map_err(io_error)?;
        let resolved = path.canonicalize().map_err(io_error)?;
        if !resolved.starts_with(root) {
            return Err(FactsError::EscapesProject(path.into()));
        }
        if !fs::metadata(&resolved).map_err(io_error)?.is_file() {
            return Err(FactsError::NotAFile(path.into()));
        }
        // Open the verified path, not the original symlink.
        let text = fs::read_to_string(resolved).map_err(io_error)?;
        let catalog: Self = ron::from_str(&text).map_err(|source| FactsError::Parse {
            path: path.into(),
            source: Box::new(source),
        })?;
        catalog
            .validate()
            .map_err(|source| FactsError::InvalidCatalog {
                path: path.into(),
                source: Box::new(source),
            })?;
        Ok(catalog)
    }

    pub fn validate(&self) -> Result<(), FactsError> {
        if self.version != VERSION {
            return Err(FactsError::Version(self.version));
        }
        let empty = Facts::default();
        for (key, value) in &self.facts {
            empty.get(key)?;
            require_writable_fact(key)?;
            check_value("fact", key, None, value)?;
        }
        for (key, value) in &self.speaker {
            let mut letters = key.chars();
            if key.len() > 128
                || !letters.next().is_some_and(identifier_start)
                || !letters.all(identifier_rest)
            {
                return Err(FactsError::MemoryName(key.clone()));
            }
            check_value("speaker memory", key, None, value)?;
        }
        for (group, definition) in &self.journal {
            if group.trim().is_empty() || group.len() > 128 || group.chars().any(char::is_control) {
                return Err(FactsError::JournalGroupId(group.clone()));
            }
            if definition.title.trim().is_empty() || definition.title.chars().any(char::is_control)
            {
                return Err(FactsError::JournalTitle(group.clone()));
            }
        }
        Ok(())
    }

    pub fn get_fact<'a>(
        &'a self,
        facts: &'a Facts,
        key: &str,
    ) -> Result<Option<&'a Fact>, FactsError> {
        let stored = facts.get(key)?;
        // Slots written before V2-9 could contain user data in this namespace.
        // Leave those slots readable, but always source time.* from the clock.
        if is_clock_namespace(key) {
            return Ok(None);
        }
        let default = self.facts.get(key);
        if let Some(value) = stored {
            check_value("fact", key, default, value)?;
        }
        Ok(stored.or(default))
    }

    pub fn set_fact(&self, facts: &mut Facts, key: &str, value: Fact) -> Result<(), FactsError> {
        require_writable_fact(key)?;
        check_value("fact", key, self.facts.get(key), &value)?;
        Ok(facts.set(key, value)?)
    }

    pub fn add_fact(&self, facts: &mut Facts, key: &str, delta: f64) -> Result<f64, FactsError> {
        require_writable_fact(key)?;
        let initial = match self.get_fact(facts, key)? {
            None => 0.0,
            Some(Fact::Number(value)) => *value,
            Some(_) => return Err(GameplayError::NotNumeric(key.to_owned()).into()),
        };
        let result = initial + delta;
        self.set_fact(facts, key, Fact::Number(result))?;
        Ok(result)
    }

    pub fn get_memory<'a>(
        &'a self,
        memory: &'a BTreeMap<String, Fact>,
        key: &str,
    ) -> Result<&'a Fact, FactsError> {
        let default = self
            .speaker
            .get(key)
            .ok_or_else(|| FactsError::UnknownMemory(key.to_owned()))?;
        if let Some(value) = memory.get(key) {
            check_value("speaker memory", key, Some(default), value)?;
            Ok(value)
        } else {
            Ok(default)
        }
    }

    pub fn set_memory(
        &self,
        memory: &mut BTreeMap<String, Fact>,
        key: &str,
        value: Fact,
    ) -> Result<(), FactsError> {
        let default = self
            .speaker
            .get(key)
            .ok_or_else(|| FactsError::UnknownMemory(key.to_owned()))?;
        check_value("speaker memory", key, Some(default), &value)?;
        if let Some(existing) = memory.get_mut(key) {
            *existing = value;
        } else {
            memory.insert(key.to_owned(), value);
        }
        Ok(())
    }
}

fn require_writable_fact(key: &str) -> Result<(), FactsError> {
    if is_clock_namespace(key) {
        return Err(FactsError::ReadOnlyClockFact(key.into()));
    }
    Ok(())
}

fn check_value(
    domain: &'static str,
    key: &str,
    declaration: Option<&Fact>,
    value: &Fact,
) -> Result<(), FactsError> {
    if matches!(value, Fact::Number(number) if !number.is_finite()) {
        return Err(FactsError::NonFinite {
            domain,
            key: key.to_owned(),
        });
    }
    let actual = FactType::of(value);
    if let Some(expected) = declaration.map(FactType::of)
        && actual != expected
    {
        return Err(FactsError::Type {
            domain,
            key: key.to_owned(),
            expected,
            actual,
        });
    }
    Ok(())
}

pub(crate) fn identifier_start(character: char) -> bool {
    character == '_' || character.is_alphabetic()
}

pub(crate) fn identifier_rest(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_defaults_and_typed_writes_keep_legacy_facts_dynamic() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        assert_eq!(
            FactsCatalog::read_project(directory.path())?,
            FactsCatalog::default()
        );
        fs::write(
            directory.path().join(FACTS_FILE),
            r#"(
            version: 1,
            facts: { "player.eloquence": Number(30.0) },
            speaker: { "disposition": Number(50.0), "has_spoken": Bool(false) },
        )"#,
        )?;
        let catalog = FactsCatalog::read_project(directory.path())?;
        let mut facts = Facts::default();
        let mut memory = BTreeMap::new();
        assert_eq!(
            catalog.get_fact(&facts, "player.eloquence")?,
            Some(&Fact::Number(30.0))
        );
        assert_eq!(
            catalog.add_fact(&mut facts, "player.eloquence", 20.0)?,
            50.0
        );
        assert!(matches!(
            catalog.set_fact(&mut facts, "player.eloquence", Fact::Bool(true)),
            Err(FactsError::Type { .. }),
        ));
        assert_eq!(facts.get("player.eloquence")?, Some(&Fact::Number(50.0)));
        assert_eq!(catalog.get_fact(&facts, "dynamic")?, None);
        catalog.set_fact(&mut facts, "dynamic", Fact::Bool(true))?;
        catalog.set_fact(&mut facts, "dynamic", Fact::String("new type".into()))?;
        assert_eq!(catalog.add_fact(&mut facts, "still-dynamic", 2.0)?, 2.0);
        assert_eq!(
            catalog.get_memory(&memory, "disposition")?,
            &Fact::Number(50.0)
        );
        catalog.set_memory(&mut memory, "disposition", Fact::Number(40.0))?;
        assert!(
            catalog
                .set_memory(&mut memory, "disposition", Fact::Bool(true))
                .is_err()
        );
        assert!(catalog.get_memory(&memory, "unknown").is_err());
        assert_eq!(
            catalog.get_memory(&memory, "disposition")?,
            &Fact::Number(40.0)
        );
        Ok(())
    }

    #[test]
    fn catalog_errors_name_file_and_invalid_data() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FACTS_FILE);
        for (text, diagnostic) in [
            ("(version: 2)", "unsupported fact catalog version"),
            (r#"(version: 1, facts: {"": Bool(true)})"#, "fact key"),
            (
                r#"(version: 1, speaker: {"bad.field": Bool(true)})"#,
                "invalid speaker memory name",
            ),
            (
                r#"(version: 1, facts: {"infinity": Number(inf)})"#,
                "finite number",
            ),
            ("(version:\ninvalid)", "2:"),
        ] {
            fs::write(&path, text)?;
            let error = FactsCatalog::read(&path)
                .err()
                .ok_or_else(|| anyhow::anyhow!("accepted {text}"))?;
            let display = format!("{:#}", anyhow::Error::from(error));
            assert!(display.contains(FACTS_FILE), "{display}");
            assert!(display.contains(diagnostic), "{display}");
        }
        Ok(())
    }
    #[test]
    fn old_catalogs_need_no_journal_and_declarations_round_trip() -> anyhow::Result<()> {
        let old: FactsCatalog = ron::from_str("(version: 1, facts: {}, speaker: {})")?;
        assert!(old.journal.is_empty());
        let declared: FactsCatalog =
            ron::from_str(r#"(version: 1, journal: {"token": (title: "journal-token-title")})"#)?;
        declared.validate()?;
        assert_eq!(declared.journal["token"].title, "journal-token-title");
        assert_eq!(
            ron::from_str::<FactsCatalog>(&ron::to_string(&declared)?)?,
            declared
        );
        Ok(())
    }

    #[test]
    fn catalog_rejects_empty_group_ids_and_titles() -> anyhow::Result<()> {
        let invalid_id: FactsCatalog =
            ron::from_str(r#"(version: 1, journal: {"": (title: "journal-token-title")})"#)?;
        assert!(matches!(
            invalid_id.validate(),
            Err(FactsError::JournalGroupId(_))
        ));
        let invalid_title: FactsCatalog =
            ron::from_str(r#"(version: 1, journal: {"token": (title: "")})"#)?;
        assert!(matches!(
            invalid_title.validate(),
            Err(FactsError::JournalTitle(_))
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn catalog_symlinks_stay_inside_the_project() -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;

        let arena = tempfile::tempdir()?;
        let root = arena.path().join("project");
        fs::create_dir(&root)?;
        let outside = arena.path().join("outside.ron");
        fs::write(&outside, "(version: 1)")?;
        let catalog = root.join(FACTS_FILE);
        symlink(&outside, &catalog)?;
        assert!(matches!(
            FactsCatalog::read_project(&root),
            Err(FactsError::EscapesProject(_))
        ));
        fs::remove_file(&catalog)?;
        symlink(root.join("absent.ron"), &catalog)?;
        assert!(matches!(
            FactsCatalog::read_project(&root),
            Err(FactsError::Read { .. })
        ));
        fs::remove_file(&catalog)?;
        fs::write(
            root.join("declared.ron"),
            r#"(version: 1, facts: {"x": Number(1.0)})"#,
        )?;
        symlink(root.join("declared.ron"), &catalog)?;
        assert_eq!(
            FactsCatalog::read_project(&root)?.facts["x"],
            Fact::Number(1.0)
        );
        Ok(())
    }
}
