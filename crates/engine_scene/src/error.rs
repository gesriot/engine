use std::{io, path::PathBuf};

use crate::{Entity, Uuid};

#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    #[error("duplicate entity UUID {0}")]
    DuplicateUuid(Uuid),
    #[error("entity {0:?} is not in the scene")]
    NoSuchEntity(Entity),
    #[error("entity {0:?} cannot be its own parent")]
    SelfParent(Entity),
    #[error("parenting {child:?} under {parent:?} would create a cycle")]
    ParentCycle { child: Entity, parent: Entity },
    #[error("sibling index {index} exceeds insertion limit {len}")]
    SiblingIndex { index: usize, len: usize },
    #[error("required component {0} cannot be removed")]
    RequiredComponent(&'static str),
    #[error("entity {0:?} has no {1}")]
    MissingComponent(Entity, &'static str),
    #[error("no asset path for the {0} handle")]
    UnmappedAssetHandle(&'static str),
    #[error("environment intensity must be finite and nonnegative, got {0}")]
    InvalidEnvironmentIntensity(f32),
    #[error("post_process.{field} must be finite and in {min}..={max}")]
    InvalidPostProcess {
        field: &'static str,
        min: f32,
        max: f32,
    },
    #[error(
        "terrain requires a finite translation, with no rotation or scale on it or its parents (entity {0:?})"
    )]
    TerrainTransform(Entity),
    #[error("choose a .terrain.ron asset under terrains/")]
    TerrainPath,
    #[error(transparent)]
    TerrainAsset(#[from] engine_assets::TerrainError),
    #[error("invalid DayCycle: {0}")]
    InvalidDayCycle(&'static str),
    #[error("invalid DayCycle.keys[{index}]: {reason}")]
    InvalidDayCycleKey { index: usize, reason: &'static str },
    #[error("invalid animation parameter: {0}")]
    InvalidAnimation(&'static str),
    #[error("entity {0:?} has no resolved animator")]
    MissingAnimator(Entity),
    #[error("unknown animation clip {name:?}; available clips: {available}")]
    UnknownAnimationClip { name: String, available: String },
    #[error("entity {owner} has no bone named {bone:?}")]
    UnknownAnimationBone { owner: Uuid, bone: String },
    #[error("bone attachment would create a dependency cycle")]
    BoneAttachmentCycle,
    #[error(transparent)]
    Inventory(#[from] crate::InventoryError),
    #[error(transparent)]
    Equipment(#[from] crate::EquipmentError),
    #[error("invalid ParticleEmitter.{field}: {value} is not within {range:?}")]
    InvalidParticles {
        field: &'static str,
        value: f32,
        range: std::ops::RangeInclusive<f32>,
    },
    #[error("invalid audio parameter: {0}")]
    InvalidAudio(&'static str),
    #[error("invalid interaction parameter: {0}")]
    InvalidInteraction(&'static str),
    #[error("invalid physics parameter: {0}")]
    InvalidPhysicsField(&'static str),
    #[error("unsupported scene file version {0}; expected version 1")]
    UnsupportedSceneVersion(u32),
    #[error("unknown component {0:?} in scene file")]
    UnknownComponent(String),
    #[error("entity {entity} references unknown parent {parent}")]
    UnknownParent { entity: Uuid, parent: Uuid },
    #[error("scene file I/O failed for {path:?}")]
    SceneIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid prefab: {0}")]
    InvalidPrefab(String),
    #[error("entity {0} is not a prefab instance root")]
    NoPrefabInstance(Uuid),
    #[error(transparent)]
    Asset(#[from] engine_assets::AssetError),
    #[error(transparent)]
    Ron(#[from] ron::Error),
    #[error(transparent)]
    RonSyntax(#[from] ron::error::SpannedError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_io_displays_the_path_and_keeps_the_cause_in_the_chain() {
        let error = SceneError::SceneIo {
            path: PathBuf::from("example.ron"),
            source: io::Error::other("filesystem cause"),
        };
        assert!(error.to_string().contains("example.ron"));
        assert!(!error.to_string().contains("filesystem cause"));
        assert_eq!(
            std::error::Error::source(&error)
                .map(ToString::to_string)
                .as_deref(),
            Some("filesystem cause"),
        );
    }
}
