use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use ron::ser::PrettyConfig;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{GameSnapshot, GameplayError};

const SAVE_VERSION: u32 = 5;
const SLOT_PREFIX: &str = "slot-";
const SLOT_EXTENSION: &str = ".ron";

/// The slot format reuses the regular SceneFile structure for each scene.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SlotFile<Snapshot> {
    version: u32,
    project_id: String,
    label: Option<String>,
    saved_at: u64,
    world: Snapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveInfo {
    pub slot: String,
    pub label: Option<String>,
    /// Milliseconds since the Unix epoch (UTC).
    pub saved_at: u64,
    pub scene: String,
}

#[derive(Clone, Debug)]
pub struct SlotStore {
    root: PathBuf,
    project_id: String,
}

/// The public slot name is not a path or a platform-dependent filename.
pub fn validate_slot(slot: &str) -> Result<(), GameplayError> {
    if !(1..=64).contains(&slot.len())
        || !slot.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return Err(GameplayError::InvalidSlot(slot.to_owned()));
    }
    Ok(())
}

impl SlotStore {
    pub fn new(root: PathBuf, project_id: String) -> Self {
        Self { root, project_id }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn save(
        &self,
        slot: &str,
        label: Option<&str>,
        snapshot: &GameSnapshot,
    ) -> Result<(), GameplayError> {
        let path = self.slot_path(slot)?;
        snapshot.validate()?;

        // The conversion saturates only for clocks more than 500 million
        // years past the epoch. It avoids unneeded integer-width assumptions.
        let saved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        let mut encoded = ron::ser::to_string_pretty(
            &SlotFile {
                version: SAVE_VERSION,
                project_id: self.project_id.clone(),
                label: label.map(str::to_owned),
                saved_at,
                world: snapshot,
            },
            PrettyConfig::default().new_line("\n"),
        )
        .map_err(|source| GameplayError::Encode {
            path: path.clone(),
            source,
        })?;
        encoded.push('\n');

        if !self.check_directory()? {
            fs::create_dir_all(&self.root)
                .map_err(|source| GameplayError::io(&self.root, source))?;
            self.check_directory()?;
        }
        Self::check_slot_file(&path)?;
        let mut temporary =
            NamedTempFile::new_in(&self.root).map_err(|source| GameplayError::io(&path, source))?;
        temporary
            .write_all(encoded.as_bytes())
            .map_err(|source| GameplayError::io(&path, source))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|source| GameplayError::io(&path, source))?;
        // The existing slot survives a failed write, sync or replacement.
        // PersistError owns the temporary file and removes it on drop.
        temporary
            .persist(&path)
            .map_err(|error| GameplayError::io(&path, error.error))?;
        Ok(())
    }

    pub fn load(&self, slot: &str) -> Result<GameSnapshot, GameplayError> {
        let path = self.slot_path(slot)?;
        self.check_directory()?;
        self.read_file(&path).map(|save| save.world)
    }

    pub fn list(&self) -> Result<Vec<SaveInfo>, GameplayError> {
        let mut entries = Vec::new();
        if !self.check_directory()? {
            return Ok(entries);
        }
        for entry in
            fs::read_dir(&self.root).map_err(|source| GameplayError::io(&self.root, source))?
        {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(directory = %self.root.display(), %error, "Could not list save entry");
                    continue;
                }
            };
            let file_name = entry.file_name();
            let Some(slot) = file_name
                .to_str()
                .and_then(|name| name.strip_prefix(SLOT_PREFIX))
                .and_then(|name| name.strip_suffix(SLOT_EXTENSION))
            else {
                continue;
            };
            let path = entry.path();
            match validate_slot(slot).and_then(|()| self.read_file(&path)) {
                Ok(save) => entries.push(SaveInfo {
                    slot: slot.to_owned(),
                    label: save.label,
                    saved_at: save.saved_at,
                    scene: save.world.active_scene,
                }),
                Err(error) => {
                    tracing::warn!(path = %path.display(), error = %error, "Skipping invalid save slot");
                }
            }
        }
        // A slot ID is the stable tie-breaker for saves made in the same millisecond.
        entries.sort_unstable_by(|left, right| {
            right
                .saved_at
                .cmp(&left.saved_at)
                .then_with(|| left.slot.cmp(&right.slot))
        });
        Ok(entries)
    }

    pub fn delete(&self, slot: &str) -> Result<(), GameplayError> {
        let path = self.slot_path(slot)?;
        self.check_directory()?;
        Self::check_slot_file(&path)?;
        fs::remove_file(&path).map_err(|source| GameplayError::io(&path, source))
    }

    fn slot_path(&self, slot: &str) -> Result<PathBuf, GameplayError> {
        validate_slot(slot)?;
        // Keep allowed slot IDs like "con" and "nul" portable on Windows.
        Ok(self
            .root
            .join(format!("{SLOT_PREFIX}{slot}{SLOT_EXTENSION}")))
    }

    fn check_directory(&self) -> Result<bool, GameplayError> {
        match fs::symlink_metadata(&self.root) {
            Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => Ok(true),
            Ok(_) => Err(GameplayError::InvalidSaveDirectory(self.root.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(GameplayError::io(&self.root, source)),
        }
    }

    fn check_slot_file(path: &Path) -> Result<(), GameplayError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() && !is_link(&metadata) => Ok(()),
            Ok(_) => Err(GameplayError::InvalidSlotFile(path.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(GameplayError::io(path, source)),
        }
    }

    fn read_file(&self, path: &Path) -> Result<SlotFile<GameSnapshot>, GameplayError> {
        Self::check_slot_file(path)?;
        let encoded = fs::read_to_string(path).map_err(|source| GameplayError::io(path, source))?;
        let mut file: SlotFile<GameSnapshot> =
            ron::from_str(&encoded).map_err(|source| GameplayError::Decode {
                path: path.to_owned(),
                source: Box::new(source),
            })?;
        match file.version {
            1 => {
                file.world.dialogue = crate::DialogueSave::default();
                file.world.journal = crate::Journal::default();
            }
            2..=SAVE_VERSION => {}
            other => return Err(GameplayError::UnsupportedVersion(other)),
        }
        if file.version < 4 {
            file.world.inventories = crate::new_game_inventories();
        } else {
            file.world
                .inventories
                .entry(crate::PLAYER_INVENTORY.to_owned())
                .or_default();
        }
        if file.version < 5 {
            file.world.equipment = crate::new_game_equipment();
        } else {
            file.world
                .equipment
                .entry(crate::PLAYER_EQUIPMENT.to_owned())
                .or_default();
        }
        if file.version < 3 {
            file.world.clock = None;
            for snapshot in file.world.scenes.values_mut() {
                snapshot.residents.clear();
            }
        }
        if file.project_id != self.project_id {
            return Err(GameplayError::WrongProject {
                expected: self.project_id.clone(),
                actual: file.project_id,
            });
        }
        file.world.validate()?;
        Ok(file)
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions also redirect an ordinary path lookup. Reject reparse
        // points at the saves directory and slot files, not just symlinks.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use engine_scene::{SceneFile, SerializedEntity, Uuid};
    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::{Layer, layer::Context, prelude::*};

    use super::*;
    use crate::{BodyVelocity, Fact, Facts, SceneSnapshot, ScriptState, StateValue};

    const SCENE_STREET: &str = "scenes/village.ron";
    const SCENE_HOUSE: &str = "scenes/house.ron";

    fn fixture() -> anyhow::Result<GameSnapshot> {
        let entity = Uuid::new_v4();
        let mut facts = Facts::default();
        facts.set("house.item_taken", Fact::Bool(true))?;
        let snapshot = SceneSnapshot {
            scene: SceneFile {
                version: 1,
                entities: vec![SerializedEntity {
                    uuid: entity,
                    parent: None,
                    components: BTreeMap::from([
                        ("Tag".to_string(), ron::from_str(r#""Яблоко""#)?),
                        (
                            "CameraComponent".to_string(),
                            ron::from_str(
                                r#"{"vertical_fov":0.75,"near":0.05,"far":30.0,"ev100":9.7}"#,
                            )?,
                        ),
                    ]),
                }],
            },
            scripts: BTreeMap::from([(
                entity,
                ScriptState {
                    started: true,
                    state: StateValue::Table(vec![(
                        StateValue::String("test_entity".into()),
                        StateValue::Entity(entity),
                    )]),
                },
            )]),
            velocities: BTreeMap::from([(
                entity,
                BodyVelocity {
                    linear: [2.25, 0.25, 10.5],
                    angular: [-4.25, 0.0, 2.0],
                },
            )]),
            characters: BTreeMap::new(),
            residents: BTreeMap::new(),
            camera: Some(entity),
            accumulator_seconds: 0.003_123_456_789_01,
        };
        Ok(GameSnapshot {
            music: None,
            dialogue: Default::default(),
            journal: Default::default(),
            clock: None,
            active_scene: SCENE_HOUSE.into(),
            scenes: BTreeMap::from([
                (SCENE_STREET.to_string(), snapshot.clone()),
                (SCENE_HOUSE.to_string(), snapshot),
            ]),
            facts,
            inventories: crate::new_game_inventories(),
            equipment: crate::new_game_equipment(),
            game_state: StateValue::Table(vec![(
                StateValue::String("inventory".into()),
                StateValue::Table(vec![
                    (StateValue::Number(1.0), StateValue::String("яблоко".into())),
                    (StateValue::Bool(true), StateValue::Bool(false)),
                ]),
            )]),
        })
    }

    #[test]
    fn slot_round_trip_preserves_world_and_atomically_replaces_it() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("saves");
        let store = SlotStore::new(root.clone(), "game".into());
        assert!(store.list()?.is_empty());
        let mut snapshot = fixture()?;
        store.save("con", Some("Деревня, день 3"), &snapshot)?;
        let original = fs::read(store.slot_path("con")?)?;
        assert_eq!(store.load("con")?, snapshot);
        assert_eq!(store.list()?[0].label.as_deref(), Some("Деревня, день 3"));

        snapshot.active_scene = SCENE_STREET.into();
        store.save("con", None, &snapshot)?;
        assert_eq!(store.load("con")?, snapshot);
        assert_eq!(store.list()?[0].label, None);
        assert_ne!(fs::read(store.slot_path("con")?)?, original);
        assert_eq!(fs::read_dir(root)?.count(), 1, "no temporary files remain");
        store.delete("con")?;
        assert!(store.list()?.is_empty());
        Ok(())
    }

    #[test]
    fn v1_slots_migrate_with_empty_dialogue_and_journal() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().to_owned(), "test".into());
        let snapshot = fixture()?;
        store.save("old", None, &snapshot)?;
        let path = store.slot_path("old")?;
        let text = fs::read_to_string(&path)?;
        assert!(text.contains("version: 5,"));
        assert!(!text.contains("dialogue:"));
        assert!(!text.contains("journal:"));
        fs::write(&path, text.replacen("version: 5,", "version: 1,", 1))?;
        let migrated = store.load("old")?;
        assert!(migrated.dialogue.is_empty());
        assert_eq!(migrated.journal, crate::Journal::default());
        assert_eq!(migrated, snapshot);
        Ok(())
    }

    #[test]
    fn v3_stores_clock_and_resident_intent_and_v2_migrates() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().to_owned(), "test".into());
        let mut snapshot = fixture()?;
        snapshot.clock = Some(crate::ClockSnapshot {
            day: 4,
            seconds: 100.25,
            scale: 72.0,
        });
        let house = snapshot
            .scenes
            .get_mut(SCENE_HOUSE)
            .expect("fixture has a house");
        let resident = house
            .scene
            .entities
            .first()
            .expect("fixture has an entity")
            .uuid;
        house.residents.insert(
            resident,
            crate::ResidentSave {
                point: Some("fountain".into()),
                scheduled: false,
                entry: None,
                arrived: false,
            },
        );
        store.save("v3", None, &snapshot)?;
        assert_eq!(store.load("v3")?, snapshot);
        let path = store.slot_path("v3")?;
        let text = fs::read_to_string(&path)?;
        fs::write(&path, text.replacen("version: 5,", "version: 2,", 1))?;
        let migrated = store.load("v3")?;
        assert!(migrated.clock.is_none());
        assert!(migrated.scenes[SCENE_HOUSE].residents.is_empty());
        assert_eq!(migrated.facts, snapshot.facts);
        assert_eq!(migrated.game_state, snapshot.game_state);
        Ok(())
    }

    #[test]
    fn v4_round_trips_named_inventories_and_v3_defaults_to_empty_player() -> anyhow::Result<()> {
        use crate::PLAYER_INVENTORY;

        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().to_owned(), "test".into());
        let mut snapshot = fixture()?;
        snapshot.clock = Some(crate::ClockSnapshot {
            day: 2,
            seconds: 300.,
            scale: 0.,
        });
        snapshot
            .inventories
            .get_mut(PLAYER_INVENTORY)
            .expect("the fixture has the player inventory")
            .add(
                "counterweight",
                1,
                Some(StateValue::Table(vec![(
                    StateValue::String("condition".into()),
                    StateValue::Number(0.75),
                )])),
                1,
            )?;
        snapshot
            .inventories
            .entry("overflow".into())
            .or_default()
            .add("ribbon", 7, None, 5)?;
        store.save("v4", None, &snapshot)?;
        assert_eq!(store.load("v4")?, snapshot);

        let path = store.slot_path("v3")?;
        snapshot.inventories.clear();
        store.save("v3", None, &snapshot)?;
        let text = fs::read_to_string(&path)?;
        assert!(!text.contains("inventories:"));
        fs::write(&path, text.replacen("version: 5,", "version: 3,", 1))?;
        let migrated = store.load("v3")?;
        assert_eq!(migrated.inventories, crate::new_game_inventories());
        assert_eq!(migrated.clock, snapshot.clock);
        Ok(())
    }

    #[test]
    fn v5_preserves_equipment_and_v4_preserves_inventory_without_equipment() -> anyhow::Result<()> {
        use crate::{PLAYER_EQUIPMENT, PLAYER_INVENTORY};

        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().to_owned(), "test".into());
        let mut snapshot = fixture()?;
        snapshot
            .inventories
            .entry(PLAYER_INVENTORY.into())
            .or_default()
            .add("ribbon", 2, None, 4)?;
        snapshot
            .equipment
            .entry(PLAYER_EQUIPMENT.into())
            .or_default()
            .insert(
                "head".into(),
                engine_scene::EquippedItem {
                    id: "straw_hat".into(),
                    state: Some(StateValue::Table(vec![(
                        StateValue::String("condition".into()),
                        StateValue::Number(0.75),
                    )])),
                },
            );
        store.save("v5", None, &snapshot)?;
        assert_eq!(store.load("v5")?, snapshot);

        snapshot.equipment.clear();
        store.save("v4", None, &snapshot)?;
        let path = store.slot_path("v4")?;
        let encoded = fs::read_to_string(&path)?;
        assert!(!encoded.contains("equipment:"));
        fs::write(&path, encoded.replacen("version: 5,", "version: 4,", 1))?;
        let migrated = store.load("v4")?;
        assert_eq!(migrated.equipment, crate::new_game_equipment());
        assert_eq!(migrated.inventories, snapshot.inventories);
        assert_eq!(migrated.scenes, snapshot.scenes);
        Ok(())
    }

    #[test]
    fn a_64_kib_journal_note_survives_the_slot_round_trip_byte_for_byte() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().to_owned(), "test".into());
        let mut snapshot = fixture()?;
        let line = "Прочитать записку у мельницы.\n";
        let size = 64 * 1024;
        let mut notes = line.repeat(size / line.len());
        notes.push_str(&" ".repeat(size - notes.len()));
        assert_eq!(notes.len(), size);
        let catalog = crate::FactsCatalog::default();
        let id = snapshot.journal.add_note(&catalog, None, notes.clone())?;
        store.save("notes", None, &snapshot)?;
        let restored = store.load("notes")?.journal;
        assert_eq!(restored, snapshot.journal);
        assert!(restored.entries(None).any(|entry| {
            entry.id == id
                && matches!(&entry.content, crate::JournalContent::Note(text) if text == &notes)
        }));
        Ok(())
    }

    #[test]
    fn corrupt_incompatible_and_foreign_slots_do_not_hide_healthy_ones() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().to_path_buf();
        let store = SlotStore::new(root.clone(), "game".into());
        let snapshot = fixture()?;
        store.save("valid", None, &snapshot)?;
        let original = fs::read_to_string(store.slot_path("valid")?)?;
        fs::write(
            store.slot_path("version")?,
            original.replacen("version: 5,", "version: 6,", 1),
        )?;
        fs::write(store.slot_path("broken")?, b"invalid save")?;
        let foreign = SlotStore::new(root, "foreign".into());
        foreign.save("foreign", None, &snapshot)?;
        assert!(matches!(
            store.load("version"),
            Err(GameplayError::UnsupportedVersion(6))
        ));
        assert!(matches!(
            store.load("broken"),
            Err(GameplayError::Decode { .. })
        ));
        assert!(matches!(
            store.load("foreign"),
            Err(GameplayError::WrongProject { .. })
        ));
        let warnings = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry().with(CountWarnings(Arc::clone(&warnings)));
        let listed = tracing::subscriber::with_default(subscriber, || store.list())?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].slot, "valid");
        assert_eq!(warnings.load(Ordering::Relaxed), 3);
        Ok(())
    }

    #[test]
    fn latest_save_first_and_ties_have_stable_order() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().into(), "game".into());
        let snapshot = fixture()?;
        for (slot, saved_at) in [("z", 22), ("b", 8), ("a", 8)] {
            fs::write(
                store.slot_path(slot)?,
                ron::to_string(&SlotFile {
                    version: SAVE_VERSION,
                    project_id: "game".into(),
                    label: None,
                    saved_at,
                    world: &snapshot,
                })?,
            )?;
        }
        let saves = store.list()?;
        assert_eq!(
            saves
                .iter()
                .map(|save| (save.slot.as_str(), save.saved_at))
                .collect::<Vec<_>>(),
            [("z", 22), ("a", 8), ("b", 8)]
        );
        Ok(())
    }

    #[test]
    fn invalid_snapshot_leaves_existing_slot_untouched() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = SlotStore::new(temp.path().into(), "game".into());
        let mut snapshot = fixture()?;
        store.save("quick", None, &snapshot)?;
        let original = fs::read(store.slot_path("quick")?)?;
        snapshot.active_scene = "missing".into();
        assert!(matches!(
            store.save("quick", None, &snapshot),
            Err(GameplayError::MissingActiveScene(_))
        ));
        assert_eq!(fs::read(store.slot_path("quick")?)?, original);

        snapshot.active_scene = SCENE_HOUSE.into();
        let house = snapshot
            .scenes
            .get_mut(SCENE_HOUSE)
            .expect("fixture contains a house snapshot");
        house.accumulator_seconds = f64::NAN;
        assert!(matches!(
            store.save("quick", None, &snapshot),
            Err(GameplayError::InvalidAccumulator { .. })
        ));
        let house = snapshot
            .scenes
            .get_mut(SCENE_HOUSE)
            .expect("fixture contains a house snapshot");
        house.accumulator_seconds = 0.0;
        house
            .velocities
            .values_mut()
            .next()
            .expect("fixture contains a body velocity")
            .angular[1] = f32::INFINITY;
        assert!(matches!(
            store.save("quick", None, &snapshot),
            Err(GameplayError::NonFiniteVelocity { .. })
        ));
        assert_eq!(fs::read(store.slot_path("quick")?)?, original);
        Ok(())
    }

    #[test]
    fn slot_validation_rejects_paths_and_invalid_ascii_but_accepts_64_bytes() {
        for invalid in [
            "",
            ".",
            "..",
            "../slot",
            "a/b",
            "a\\b",
            "a:b",
            "/slot",
            "c:/x",
            "a.ron",
            "UP",
            " ",
            "тест",
            &"x".repeat(65),
        ] {
            assert!(matches!(
                validate_slot(invalid),
                Err(GameplayError::InvalidSlot(_))
            ));
        }
        for valid in ["a", "_-0", "quick", "con", &"x".repeat(64)] {
            assert!(validate_slot(valid).is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn slot_and_save_directory_symlinks_are_not_followed() -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("saves");
        fs::create_dir(&root)?;
        let store = SlotStore::new(root.clone(), "game".into());
        let outside = temp.path().join("author-scene.ron");
        fs::write(&outside, b"author file")?;
        symlink(&outside, store.slot_path("quick")?)?;
        let snapshot = fixture()?;
        assert!(matches!(
            store.load("quick"),
            Err(GameplayError::InvalidSlotFile(_))
        ));
        assert!(matches!(
            store.save("quick", None, &snapshot),
            Err(GameplayError::InvalidSlotFile(_))
        ));
        assert!(matches!(
            store.delete("quick"),
            Err(GameplayError::InvalidSlotFile(_))
        ));
        assert_eq!(fs::read(outside)?, b"author file");

        let alias = temp.path().join("alias");
        symlink(&root, &alias)?;
        let redirected = SlotStore::new(alias, "game".into());
        assert!(matches!(
            redirected.list(),
            Err(GameplayError::InvalidSaveDirectory(_))
        ));
        assert!(matches!(
            redirected.save("new", None, &snapshot),
            Err(GameplayError::InvalidSaveDirectory(_))
        ));
        assert!(!store.slot_path("new")?.exists());
        Ok(())
    }

    struct CountWarnings(Arc<AtomicUsize>);

    impl<S: Subscriber> Layer<S> for CountWarnings {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            if event.metadata().level() == &Level::WARN {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
