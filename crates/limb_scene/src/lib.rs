//! CPU scene model, hierarchy, component reflection, and versioned RON scenes.

mod animation;
mod audio;
mod character_controller;
mod components;
mod day_cycle;
mod equipment;
mod error;
mod gltf_scene;
mod interaction;
mod inventory;
mod navigation;
mod particles;
mod physics_components;
mod post_process;
mod prefab;
mod registry;
mod scene;
mod scene_file;
mod script_props;
mod terrain;

pub use animation::{
    AnimationEvent, AnimationOverlay, AnimationPlayback, AnimationPreview, Animator,
    BoneAttachment, RenderSkinPose,
};
pub use audio::{AudioListener, AudioSource};
pub use character_controller::{CharacterController, CharacterMotion};
pub use components::{
    CameraComponent, Children, EnvironmentComponent, GlobalTransform, LightComponent, LightKind,
    MeshComponent, Parent, RenderGlobalTransform, Tag, Transform, TransformDirty,
};
pub use day_cycle::{DayCycle, DayCycleKey, DayCycleSample};
pub use equipment::{Equipment, EquipmentError, EquipmentSlots, EquippedItem};
pub use error::SceneError;
pub use hecs::Entity;
pub use interaction::{Interactable, Interactor};
pub use inventory::{
    Inventory, InventoryError, ItemPickup, ItemStack, MAX_INVENTORY_STACKS, StateValue,
    valid_inventory_name, valid_item_id,
};
pub use navigation::{Resident, Waypoint};
pub use particles::{MAX_PARTICLES, ParticleBlend, ParticleEmitter};
pub use physics_components::{
    BakedColliderShape, ColliderComponent, ColliderShape, PhysicsTeleport, PreviousTransform,
    RigidBodyComponent, RigidBodyKind,
};
pub use post_process::{Bloom, ColorGrading, Fog, PostProcess};
pub use prefab::{PrefabAsset, PrefabInstance, PrefabNode, PrefabOverride, prefab_node_uuid};
pub use registry::{
    ComponentEntry, ComponentRegistry, DeserializeContext, SerializeContext, UnavailableAsset,
};
pub use scene::{BodyOwner, ParticleView, RenderMeshColumns, Scene};
pub use scene_file::{SceneFile, SerializedEntity};
pub use script_props::{ScriptComponent, ScriptPropValue};
pub use terrain::{Terrain, TerrainHit, TerrainSample};
pub use uuid::Uuid;

/// Scene files leave out a switch that is on.
fn is_true(value: &bool) -> bool {
    *value
}
