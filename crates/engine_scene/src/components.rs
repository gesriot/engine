use engine_assets::{Handle, MaterialData, MeshData};
use glam::{Mat4, Quat, Vec3};
use hecs::Entity;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tag(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Transform {
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.position)
    }
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalTransform(pub Mat4);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderGlobalTransform(pub Mat4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransformDirty(pub bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parent(pub Entity);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Children(pub Vec<Entity>);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraComponent {
    /// Vertical field of view in radians.
    pub vertical_fov: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for CameraComponent {
    fn default() -> Self {
        Self {
            vertical_fov: 60.0_f32.to_radians(),
            near: 0.1,
            far: 1000.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum LightKind {
    #[default]
    Directional,
    Point {
        range: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightComponent {
    pub kind: LightKind,
    /// Linear RGB.
    pub color: Vec3,
    /// Lux for directional lights; candela for point lights (KHR_lights_punctual).
    pub intensity: f32,
}

impl Default for LightComponent {
    fn default() -> Self {
        Self {
            kind: LightKind::Directional,
            color: Vec3::ONE,
            intensity: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshComponent {
    pub mesh: Handle<MeshData>,
    pub material: Handle<MaterialData>,
    /// The original address is kept verbatim when using a placeholder,
    /// even if it was not a valid AssetPath.
    pub source_mesh_path: Option<String>,
    pub source_material_path: Option<String>,
}

impl MeshComponent {
    pub fn new(mesh: Handle<MeshData>, material: Handle<MaterialData>) -> Self {
        Self {
            mesh,
            material,
            source_mesh_path: None,
            source_material_path: None,
        }
    }
}
