//! CPU scene model, hierarchy, and component reflection. File-level scene
//! serialization is intentionally not part of this layer.

mod components;
mod error;
mod registry;
mod scene;

pub use components::{
    CameraComponent, Children, GlobalTransform, LightComponent, LightKind, MeshComponent, Parent,
    RenderGlobalTransform, Tag, Transform, TransformDirty,
};
pub use error::SceneError;
pub use hecs::Entity;
pub use registry::{ComponentEntry, ComponentRegistry, DeserializeContext, SerializeContext};
pub use scene::Scene;
pub use uuid::Uuid;
