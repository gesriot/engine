use std::{io, path::PathBuf};

use crate::AssetPath;

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("invalid asset path {0:?}")]
    InvalidPath(String),
    #[error("unknown built-in asset {0:?}")]
    UnknownBuiltin(String),
    #[error("the path {0} is reserved for built-in assets")]
    ReservedPath(AssetPath),
    #[error("an asset of this type is already loaded at {0}")]
    DuplicatePath(AssetPath),
    #[error("asset not loaded: {0}")]
    NotLoaded(AssetPath),
    #[error("environment map {0} must name a relative .hdr file without a label")]
    InvalidEnvironmentPath(AssetPath),
    #[error("environment map {0} points outside the assets root")]
    EnvironmentOutsideRoot(AssetPath),
    #[error("environment map {0:?} is not a regular file")]
    EnvironmentNotFile(PathBuf),
    #[error("could not access environment path {path:?}")]
    EnvironmentIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not decode HDR environment map at {path:?}")]
    HdrDecode {
        path: PathBuf,
        #[source]
        source: image::ImageError,
    },
    #[error("UI image {0} must name a relative .png or .jpeg/.jpg file without a label")]
    InvalidUiImagePath(AssetPath),
    #[error("UI image {0} resolves outside the asset root")]
    UiImageOutsideRoot(AssetPath),
    #[error("UI image {0:?} is not a regular file")]
    UiImageNotFile(PathBuf),
    #[error("could not read UI image {path:?}")]
    UiImageIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not decode UI image {path:?}")]
    UiImageDecode {
        path: PathBuf,
        #[source]
        source: image::ImageError,
    },
    #[error("glTF asset path {0} must name a .gltf or .glb")]
    InvalidGltfPath(AssetPath),
    #[error("glTF sub-asset not found: {0}")]
    MissingGltfSubAsset(AssetPath),
    #[error("glTF file or dependency points outside assets root: {0:?}")]
    GltfOutsideRoot(PathBuf),
    #[error("could not read glTF file or dependency {path:?}")]
    GltfIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("glTF requires unsupported extension {0}")]
    GltfRequiredExtension(String),
    #[error("glTF skin {skin} has {count} joints; expected between 1 and {limit}")]
    GltfSkinJointCount {
        skin: usize,
        count: usize,
        limit: usize,
    },
    #[error("invalid glTF data: {0}")]
    GltfData(String),
    #[error(transparent)]
    GltfParse(#[from] gltf::Error),
    #[error(transparent)]
    GltfImage(#[from] image::ImageError),
    #[error(transparent)]
    GltfBase64(#[from] base64::DecodeError),
    #[error("asset storage ran out of slot indices")]
    StorageFull,
    #[error("a mesh must have at least one vertex")]
    EmptyMesh,
    #[error("mesh attribute lengths do not match the vertex count")]
    MeshAttributeLengths,
    #[error("the mesh index count is not a multiple of three")]
    MeshIndexCount,
    #[error("mesh index {index} is outside the vertex range (count {vertex_count})")]
    MeshIndexOutOfBounds { index: u32, vertex_count: usize },
    #[error("mesh positions must be finite")]
    NonFinitePosition,
    #[error("mesh tangent handedness must be either -1 or +1")]
    InvalidTangentHandedness,
    #[error("invalid dimensions {width}×{height} for {kind} ({len} buffer elements)")]
    ImageSize {
        kind: &'static str,
        width: u32,
        height: u32,
        len: usize,
    },
}
