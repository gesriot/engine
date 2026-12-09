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
    #[error("no asset path for the {0} handle")]
    UnmappedAssetHandle(&'static str),
    #[error(transparent)]
    Asset(#[from] engine_assets::AssetError),
    #[error(transparent)]
    Ron(#[from] ron::Error),
    #[error(transparent)]
    RonSyntax(#[from] ron::error::SpannedError),
}
