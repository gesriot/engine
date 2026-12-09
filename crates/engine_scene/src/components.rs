use engine_assets::{EnvironmentMapData, Handle, MaterialData, MeshData};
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
    /// Exposure for scene-camera rendering; older scenes omit this field.
    #[serde(default = "default_camera_ev100")]
    pub ev100: f32,
}

const fn default_camera_ev100() -> f32 {
    9.7
}

impl Default for CameraComponent {
    fn default() -> Self {
        Self {
            vertical_fov: 60.0_f32.to_radians(),
            near: 0.1,
            far: 1000.0,
            ev100: default_camera_ev100(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum LightKind {
    #[default]
    Directional,
    Point {
        #[serde(deserialize_with = "deserialize_positive_range")]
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

impl LightComponent {
    pub fn directional() -> Self {
        Self {
            kind: LightKind::Directional,
            color: Vec3::ONE,
            intensity: 10_000.0,
        }
    }

    pub fn point() -> Self {
        Self {
            kind: LightKind::Point { range: 20.0 },
            color: Vec3::ONE,
            intensity: 80_000.0,
        }
    }
}

impl Default for LightComponent {
    fn default() -> Self {
        Self::directional()
    }
}

fn deserialize_positive_range<'de, D: serde::Deserializer<'de>>(
    source: D,
) -> Result<f32, D::Error> {
    let range = f32::deserialize(source)?;
    if !range.is_finite() || range <= 0.0 {
        return Err(serde::de::Error::custom(
            "point light range must be finite and greater than zero",
        ));
    }
    Ok(range)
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

/// An authored path relative to the asset root. Keep it verbatim so even a
/// malformed path can be shown, fixed and round-tripped while its VM faults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptComponent {
    pub path: String,
}

/// Scene-referred environment lighting. Its orientation is fixed to the
/// engine's world axes, independent of the owning entity's local transform.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentComponent {
    pub map: Handle<EnvironmentMapData>,
    /// Kept verbatim if the authored map could not be loaded.
    pub source_map_path: Option<String>,
    /// Scales the linear environment in cd/m².
    pub intensity: f32,
}

impl EnvironmentComponent {
    pub const DEFAULT_INTENSITY: f32 = 650.0;

    pub fn new(map: Handle<EnvironmentMapData>, intensity: f32) -> Self {
        Self {
            map,
            source_map_path: None,
            intensity,
        }
    }

    pub(crate) fn validate_intensity(intensity: f32) -> Result<(), crate::SceneError> {
        if !intensity.is_finite() || intensity < 0.0 {
            return Err(crate::SceneError::InvalidEnvironmentIntensity(intensity));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_lights_use_physical_values_for_editor_exposure() {
        let sun = LightComponent::default();
        assert_eq!(sun.kind, LightKind::Directional);
        assert_eq!(sun.intensity, 10_000.0);
        let point = LightComponent::point();
        assert_eq!(point.kind, LightKind::Point { range: 20.0 });
        assert_eq!(point.intensity, 80_000.0);
    }

    #[test]
    fn point_light_range_must_be_positive_and_finite_during_deserialization()
    -> Result<(), crate::SceneError> {
        for range in [0.0, -1.0, f32::INFINITY, f32::NAN] {
            let invalid = LightKind::Point { range };
            let text = ron::to_string(&invalid)?;
            let value: ron::Value = ron::from_str(&text)?;
            assert!(value.into_rust::<LightKind>().is_err());
        }
        Ok(())
    }
}
