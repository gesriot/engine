//! CPU assets, with runtime handles and persistent, platform-independent paths.
//! Geometry uses meters, right-handed Y-up coordinates, outward CCW faces,
//! and glTF UVs (top-left origin).

mod builtins;
mod data;
mod error;
mod gltf_loader;
mod hdr;
mod path;
mod server;
mod storage;

pub use data::{
    AlphaMode, EnvironmentMapData, MaterialData, MeshData, TextureData, TextureFilter,
    TextureSampler, TextureSlot, TextureWrap,
};
pub use error::AssetError;
pub use gltf_loader::{GltfNode, GltfPrimitive, GltfSceneBlueprint};
pub use path::AssetPath;
pub use server::AssetServer;
pub use storage::{AssetStorage, Handle};
