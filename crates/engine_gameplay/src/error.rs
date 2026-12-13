use std::{io, path::PathBuf, time::SystemTimeError};

use engine_scene::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum GameplayError {
    #[error("invalid game inventory name {0:?}")]
    InvalidInventoryName(String),
    #[error("invalid game inventory {name:?}: {source}")]
    InvalidInventory {
        name: String,
        #[source]
        source: engine_scene::InventoryError,
    },
    #[error("invalid game equipment name {0:?}")]
    InvalidEquipmentName(String),
    #[error("invalid game equipment {name:?}: {source}")]
    InvalidEquipment {
        name: String,
        #[source]
        source: engine_scene::EquipmentError,
    },
    #[error("invalid saved clock: {0}")]
    InvalidClock(String),
    #[error(transparent)]
    Journal(#[from] crate::JournalError),
    #[error("fact key must contain 1–128 UTF-8 bytes and no control characters: {0:?}")]
    InvalidFactKey(String),
    #[error("fact {0:?} must contain a finite number")]
    NonFiniteFact(String),
    #[error("fact {0:?} is not numeric")]
    NotNumeric(String),
    #[error(
        "slot name must contain 1–64 ASCII lowercase letters, digits, underscores or hyphens: {0:?}"
    )]
    InvalidSlot(String),
    #[error("save slot path is not a regular file: {0}")]
    InvalidSlotFile(PathBuf),
    #[error("save directory is not a regular directory: {0}")]
    InvalidSaveDirectory(PathBuf),
    #[error("unsupported save version {0}")]
    UnsupportedVersion(u32),
    #[error("save belongs to project {actual:?}, not {expected:?}")]
    WrongProject { expected: String, actual: String },
    #[error("invalid dialogue snapshot for speaker {speaker}: {problem}")]
    InvalidDialogueSnapshot {
        speaker: Uuid,
        problem: &'static str,
    },
    #[error("save has no snapshot for its active scene {0:?}")]
    MissingActiveScene(String),
    #[error("unsupported scene snapshot version in {scene:?}")]
    SceneVersion {
        scene: String,
        #[source]
        source: Box<engine_scene::SceneError>,
    },
    #[error("invalid fixed-step accumulator {seconds} s in scene {scene:?}")]
    InvalidAccumulator { scene: String, seconds: f64 },
    #[error("non-finite body velocity in scene {scene:?} for entity {entity}")]
    NonFiniteVelocity { scene: String, entity: Uuid },
    #[error("could not decode save slot {path}")]
    Decode {
        path: PathBuf,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("could not encode save slot {path}")]
    Encode {
        path: PathBuf,
        #[source]
        source: ron::Error,
    },
    #[error("save slot I/O at {path}")]
    SaveIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the system clock is before the Unix epoch")]
    Clock(#[from] SystemTimeError),
}

impl GameplayError {
    pub(crate) fn io(path: &std::path::Path, source: io::Error) -> Self {
        Self::SaveIo {
            path: path.to_owned(),
            source,
        }
    }
}
