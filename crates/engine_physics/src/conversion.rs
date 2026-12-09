//! The single boundary between engine glam types and Rapier's nalgebra types.

use engine_scene::Transform;
use glam::{Quat, Vec3};
use rapier3d::na::{Isometry3, Point3, Quaternion, Translation3, UnitQuaternion, Vector3};

pub(crate) fn vector(value: Vec3) -> Vector3<f32> {
    Vector3::new(value.x, value.y, value.z)
}

pub(crate) fn point(value: Vec3) -> Point3<f32> {
    Point3::new(value.x, value.y, value.z)
}

pub(crate) fn from_vector(value: &Vector3<f32>) -> Vec3 {
    Vec3::new(value.x, value.y, value.z)
}

pub(crate) fn pose(transform: Transform) -> Option<Isometry3<f32>> {
    let rotation = transform.rotation;
    let length = rotation.length_squared();
    if !transform.position.is_finite() || !length.is_finite() || length <= f32::MIN_POSITIVE {
        return None;
    }
    Some(Isometry3::from_parts(
        Translation3::from(vector(transform.position)),
        UnitQuaternion::new_normalize(Quaternion::new(
            rotation.w, rotation.x, rotation.y, rotation.z,
        )),
    ))
}

pub(crate) fn from_pose(pose: &Isometry3<f32>) -> (Vec3, Quat) {
    let rotation = pose.rotation.quaternion();
    (
        from_vector(&pose.translation.vector),
        Quat::from_xyzw(rotation.i, rotation.j, rotation.k, rotation.w),
    )
}
