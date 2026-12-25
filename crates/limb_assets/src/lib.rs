//! CPU assets, with runtime handles and persistent, platform-independent paths.
//! Geometry uses meters, right-handed Y-up coordinates, outward CCW faces,
//! and glTF UVs (top-left origin).

mod animation;
mod builtins;
mod data;
mod error;
mod gltf_loader;
mod hdr;
mod markers;
mod path;
mod server;
mod storage;
mod terrain;
mod ui_image;

pub use animation::{
    AnimationClip, AnimationNode, GltfModel, GltfSkinBinding, JointTransform, MAX_SKIN_JOINTS,
    SkinData, SkinJoint, SkinVertex,
};
pub use data::{
    AlphaMode, EnvironmentMapData, MaterialData, MeshData, TextureData, TextureFilter,
    TextureSampler, TextureSlot, TextureWrap,
};
pub use error::AssetError;
pub use gltf_loader::{GltfNode, GltfPrimitive, GltfSceneBlueprint};
pub use markers::{CLIP_END, ClipMarker, MarkerError, MarkerFile, MarkerRecord};
pub use path::AssetPath;
pub use server::{AssetServer, GltfParts, gltf_parts};
pub use storage::{AssetStorage, Handle};
pub use terrain::{
    TERRAIN_CHUNK_QUADS, TERRAIN_MAX_SIZE, TerrainBytes, TerrainChunk, TerrainData, TerrainError,
    TerrainFile, TerrainLayer, TerrainPaths, TerrainRect,
};
pub use ui_image::read_ui_image;
