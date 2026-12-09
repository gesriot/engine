use engine_assets::{Handle, MeshData};
use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::{SceneError, Transform};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum RigidBodyKind {
    #[default]
    Dynamic,
    Fixed,
    KinematicPositionBased,
}

impl RigidBodyKind {
    pub fn is_moving(self) -> bool {
        matches!(self, Self::Dynamic | Self::KinematicPositionBased)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigidBodyComponent {
    pub kind: RigidBodyKind,
    /// Authored body mass, in kilograms.
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub lock_rotations: bool,
}

impl Default for RigidBodyComponent {
    fn default() -> Self {
        Self {
            kind: RigidBodyKind::Dynamic,
            mass: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            lock_rotations: false,
        }
    }
}

impl RigidBodyComponent {
    pub(crate) fn validate(self) -> Result<(), SceneError> {
        if !self.mass.is_finite()
            || self.mass < 0.0
            || (self.kind == RigidBodyKind::Dynamic && self.mass == 0.0)
        {
            return Err(SceneError::InvalidPhysicsField("rigid body mass"));
        }
        validate_nonnegative(self.linear_damping, "linear damping")?;
        validate_nonnegative(self.angular_damping, "angular damping")?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ColliderShape {
    Cuboid {
        half_extents: Vec3,
    },
    Ball {
        radius: f32,
    },
    /// Y-aligned; half_height measures half of the cylindrical segment.
    Capsule {
        half_height: f32,
        radius: f32,
    },
    TriMesh {
        mesh: Handle<MeshData>,
        /// Verbatim source path when the referenced mesh could not be loaded.
        source_mesh_path: Option<String>,
    },
}

/// Geometry shared by the physics backend and the collider wireframe.
/// Dimensions already include the absolute scale; use a rigid pose to place it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BakedColliderShape {
    Cuboid { half_extents: Vec3 },
    Ball { radius: f32 },
    Capsule { half_height: f32, radius: f32 },
    TriMesh { mesh: Handle<MeshData>, scale: Vec3 },
}

impl ColliderShape {
    pub(crate) fn validate(&self) -> Result<(), SceneError> {
        match self {
            Self::Cuboid { half_extents } if !positive_extents(*half_extents) => {
                Err(SceneError::InvalidPhysicsField("cuboid half extents"))
            }
            Self::Ball { radius } | Self::Capsule { radius, .. } if !positive(*radius) => {
                Err(SceneError::InvalidPhysicsField("collider radius"))
            }
            Self::Capsule { half_height, .. } => {
                validate_nonnegative(*half_height, "capsule half height")
            }
            _ => Ok(()),
        }
    }

    /// Bake absolute axis scales into geometry. The flag identifies the
    /// non-uniform scale approximation for a round shape. Invalid geometry
    /// and unresolved TriMesh paths produce no physical or debug geometry.
    pub fn bake(&self, scale: Vec3) -> Option<(BakedColliderShape, bool)> {
        if !scale.is_finite() {
            return None;
        }
        self.validate().ok()?;
        let scale = scale.abs();
        let max = scale.max_element();
        let non_uniform = max - scale.min_element() > 1e-5 * max;
        match *self {
            Self::Cuboid { half_extents } => {
                let half_extents = half_extents * scale;
                positive_extents(half_extents)
                    .then_some((BakedColliderShape::Cuboid { half_extents }, false))
            }
            Self::Ball { radius } => {
                let radius = radius * max;
                positive(radius).then_some((BakedColliderShape::Ball { radius }, non_uniform))
            }
            Self::Capsule {
                half_height,
                radius,
            } => {
                let half_height = half_height * max;
                let radius = radius * max;
                (half_height.is_finite() && positive(radius)).then_some((
                    BakedColliderShape::Capsule {
                        half_height,
                        radius,
                    },
                    non_uniform,
                ))
            }
            Self::TriMesh {
                mesh,
                source_mesh_path: None,
            } if positive_extents(scale) => {
                Some((BakedColliderShape::TriMesh { mesh, scale }, false))
            }
            Self::TriMesh { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColliderComponent {
    pub shape: ColliderShape,
    pub friction: f32,
    pub restitution: f32,
    pub is_sensor: bool,
}

impl Default for ColliderComponent {
    fn default() -> Self {
        Self {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::splat(0.5),
            },
            friction: 0.5,
            restitution: 0.0,
            is_sensor: false,
        }
    }
}

impl ColliderComponent {
    pub(crate) fn validate(&self) -> Result<(), SceneError> {
        self.shape.validate()?;
        validate_nonnegative(self.friction, "collider friction")?;
        if !(0.0..=1.0).contains(&self.restitution) {
            return Err(SceneError::InvalidPhysicsField("collider restitution"));
        }
        Ok(())
    }
}

/// Pose at the start of the most recent fixed step, before gameplay writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviousTransform(pub Transform);

/// A pending externally authored relocation, consumed by physics Sync IN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicsTeleport(pub bool);

fn positive(value: f32) -> bool {
    value.is_finite() && value > 0.0
}

fn positive_extents(extents: Vec3) -> bool {
    extents.is_finite() && extents.min_element() > 0.0
}

fn validate_nonnegative(value: f32, field: &'static str) -> Result<(), SceneError> {
    if !value.is_finite() || value < 0.0 {
        return Err(SceneError::InvalidPhysicsField(field));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use engine_assets::AssetServer;

    use super::*;

    #[test]
    fn both_collision_backends_share_absolute_scale_baking() -> Result<(), SceneError> {
        let scale = Vec3::new(-2.0, 3.0, -4.0);
        assert_eq!(
            ColliderShape::Cuboid {
                half_extents: Vec3::splat(0.5)
            }
            .bake(scale),
            Some((
                BakedColliderShape::Cuboid {
                    half_extents: Vec3::new(1.0, 1.5, 2.0)
                },
                false
            ))
        );
        assert_eq!(
            ColliderShape::Ball { radius: 0.5 }.bake(scale),
            Some((BakedColliderShape::Ball { radius: 2.0 }, true))
        );
        assert_eq!(
            ColliderShape::Capsule {
                half_height: 1.0,
                radius: 0.5
            }
            .bake(scale),
            Some((
                BakedColliderShape::Capsule {
                    half_height: 4.0,
                    radius: 2.0
                },
                true
            ))
        );
        assert_eq!(
            ColliderShape::Ball { radius: 0.5 }.bake(Vec3::new(2.0, -2.0, 2.0)),
            Some((BakedColliderShape::Ball { radius: 1.0 }, false))
        );
        let assets = AssetServer::new()?;
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        assert_eq!(
            ColliderShape::TriMesh {
                mesh,
                source_mesh_path: None
            }
            .bake(scale),
            Some((
                BakedColliderShape::TriMesh {
                    mesh,
                    scale: scale.abs()
                },
                false
            ))
        );
        assert_eq!(
            ColliderShape::TriMesh {
                mesh: assets.missing_mesh(),
                source_mesh_path: Some("missing.glb".into())
            }
            .bake(scale),
            None
        );
        assert!(
            ColliderShape::Ball { radius: f32::MAX }
                .bake(scale)
                .is_none()
        );
        assert!(
            ColliderShape::Ball { radius: 0.5 }
                .bake(Vec3::splat(f32::NAN))
                .is_none()
        );
        assert!(
            ColliderShape::Cuboid {
                half_extents: Vec3::ONE
            }
            .bake(Vec3::ZERO)
            .is_none()
        );
        Ok(())
    }
}
