//! Narrow-phase selection for the editor's last rendered camera-cull candidates.

use engine_assets::MeshData;
use engine_core::Aabb;
use glam::{Mat4, Vec2, Vec3};

/// A finite world-space ray segment clipped to the camera's near and far planes.
#[derive(Clone, Copy, Debug)]
pub struct PickingRay {
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
}

impl PickingRay {
    /// The pointer is normalized over the image, with (0,0) at its upper-left corner.
    pub fn from_viewport(view_projection: Mat4, uv: Vec2) -> Option<Self> {
        if !uv.is_finite() || !uv.cmpge(Vec2::ZERO).all() || !uv.cmple(Vec2::ONE).all() {
            return None;
        }
        let inverse = view_projection.try_inverse()?;
        let x = 2.0 * uv.x - 1.0;
        let y = 1.0 - 2.0 * uv.y;
        Self::between(
            inverse.project_point3(Vec3::new(x, y, 0.0)),
            inverse.project_point3(Vec3::new(x, y, 1.0)),
        )
    }

    fn between(origin: Vec3, far: Vec3) -> Option<Self> {
        let displacement = far - origin;
        let max_distance = displacement.length();
        if !origin.is_finite() || !max_distance.is_finite() || max_distance <= 0.0 {
            return None;
        }
        Some(Self {
            origin,
            direction: displacement / max_distance,
            max_distance,
        })
    }

    pub fn direction(self) -> Vec3 {
        self.direction
    }

    pub fn max_distance(self) -> f32 {
        self.max_distance
    }

    /// Sample a world-space distance from the near-plane origin of the ray.
    pub fn point_at(self, distance: f32) -> Vec3 {
        self.origin + self.direction * distance
    }
}

fn ray_intersects_aabb(ray: PickingRay, bounds: Aabb) -> Option<f32> {
    let mut lo = 0.0_f32;
    let mut hi = ray.max_distance;
    let min = bounds.min();
    let max = bounds.max();
    for axis in 0..3 {
        let origin = ray.origin[axis];
        let direction = ray.direction[axis];
        if direction == 0.0 {
            if origin < min[axis] || origin > max[axis] {
                return None;
            }
        } else {
            let a = (min[axis] - origin) / direction;
            let b = (max[axis] - origin) / direction;
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
            if lo > hi {
                return None;
            }
        }
    }
    Some(lo)
}

fn ray_intersects_triangle(
    origin: Vec3,
    direction: Vec3,
    a: Vec3,
    b: Vec3,
    c: Vec3,
) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = direction.cross(e2);
    let det = e1.dot(p);
    let det_threshold = 1.0e-7 * e1.length() * e2.length();
    if !det.is_finite() || det.abs() <= det_threshold {
        return None;
    }
    let s = origin - a;
    let u = s.dot(p) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = direction.dot(q) / det;
    if !(0.0..=1.0 - u).contains(&v) {
        return None;
    }
    let t = e2.dot(q) / det;
    (t.is_finite() && t >= 0.0).then_some(t)
}

pub(crate) fn candidate_distance(
    ray: PickingRay,
    bounds: Aabb,
    model: Mat4,
    mesh: Option<&MeshData>,
    best: f32,
) -> Option<f32> {
    let aabb_entry = ray_intersects_aabb(ray, bounds)?;
    if aabb_entry >= best {
        return None;
    }
    let Some(mesh) = mesh else {
        return Some(aabb_entry);
    };
    let inverse = model.try_inverse()?;
    let origin = inverse.transform_point3(ray.origin);
    let direction = inverse.transform_vector3(ray.direction).try_normalize()?;
    let mut closest = None;
    let mut max_distance = best;
    for triangle in mesh.indices().as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|index| mesh.positions()[index as usize]);
        if let Some(t) = ray_intersects_triangle(origin, direction, a, b, c) {
            let hit_world = model.transform_point3(origin + direction * t);
            let world_distance = hit_world.distance(ray.origin);
            if world_distance < max_distance && world_distance <= ray.max_distance {
                max_distance = world_distance;
                closest = Some(world_distance);
            }
        }
    }
    closest
}

#[cfg(test)]
mod tests {
    use engine_assets::AssetServer;
    use glam::Quat;

    use super::*;

    fn ray(origin: Vec3, far: Vec3) -> PickingRay {
        PickingRay::between(origin, far).expect("fixture ray has two distinct finite endpoints")
    }

    #[test]
    fn ray_aabb_respects_parallel_slabs_and_view_depth() {
        let cube = Aabb::new(-Vec3::ONE, Vec3::ONE).expect("fixture box has sorted corners");
        assert_eq!(
            ray_intersects_aabb(ray(Vec3::Z * 3.0, Vec3::ZERO), cube),
            Some(2.0)
        );
        assert_eq!(
            ray_intersects_aabb(ray(Vec3::new(2.0, 0.0, 3.0), Vec3::X * 2.0), cube),
            None
        );
        assert_eq!(
            ray_intersects_aabb(ray(Vec3::Z * 3.0, Vec3::Z * 2.0), cube),
            None
        );
        assert_eq!(
            ray_intersects_aabb(ray(Vec3::ZERO, Vec3::Z * 2.0), cube),
            Some(0.0)
        );
    }

    #[test]
    fn ray_triangle_is_two_sided_and_rejects_parallel_or_behind() {
        let a = Vec3::new(-1.0, -1.0, 0.0);
        let b = Vec3::new(1.0, -1.0, 0.0);
        let c = Vec3::Y;
        assert_eq!(
            ray_intersects_triangle(Vec3::Z, Vec3::NEG_Z, a, b, c),
            Some(1.0)
        );
        assert_eq!(
            ray_intersects_triangle(Vec3::Z, Vec3::NEG_Z, c, b, a),
            Some(1.0)
        );
        assert_eq!(ray_intersects_triangle(Vec3::Z, Vec3::X, a, b, c), None);
        assert_eq!(ray_intersects_triangle(Vec3::Z, Vec3::Z, a, b, c), None);
    }

    #[test]
    fn viewport_center_unprojects_to_camera_forward() {
        let eye = Vec3::new(3.5, 2.0, -6.0);
        let forward = (Vec3::ZERO - eye).normalize();
        let view = Mat4::look_to_rh(eye, forward, Vec3::Y);
        let projection = Mat4::perspective_rh(1.0, 4.0 / 3.0, 0.1, 50.0);
        let ray = PickingRay::from_viewport(projection * view, Vec2::splat(0.5))
            .expect("the fixture camera has an invertible view-projection");
        assert!(ray.direction().abs_diff_eq(forward, 1.0e-5));
        assert!(ray.origin.abs_diff_eq(eye + forward * 0.1, 1.0e-5));
    }

    #[test]
    fn overlapping_mesh_distances_are_world_units_with_nonuniform_scale() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let cube_path = "builtin://cube".parse()?;
        let cube = assets
            .mesh(assets.mesh_handle(&cube_path)?)
            .expect("the built-in cube always has mesh data");
        let segment = ray(Vec3::ZERO, Vec3::NEG_Z * 40.0);
        let near = Mat4::from_scale_rotation_translation(
            Vec3::new(3.0, 2.0, 1.0),
            Quat::IDENTITY,
            Vec3::NEG_Z * 3.0,
        );
        let far = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 1.0, 7.0),
            Quat::IDENTITY,
            Vec3::NEG_Z * 10.0,
        );
        let distance = |model, mesh, max| {
            let world = cube
                .bounds()
                .transformed(model)
                .expect("affine cube fixture");
            candidate_distance(segment, world, model, mesh, max)
        };
        let farther = distance(far, Some(cube), f32::INFINITY).expect("covers the cursor");
        let nearer = distance(near, Some(cube), farther).expect("refines to a closer cube");
        assert!((farther - 6.5).abs() < 1e-5);
        assert!((nearer - 2.5).abs() < 1e-5);
        assert_eq!(distance(far, Some(cube), nearer), None);
        assert_eq!(distance(far, None, f32::INFINITY), Some(6.5));
        Ok(())
    }

    #[test]
    fn rotated_child_refines_the_aabb_to_its_local_triangles() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let cube_path = "builtin://cube".parse()?;
        let cube = assets
            .mesh(assets.mesh_handle(&cube_path)?)
            .expect("the built-in cube has mesh data");
        let parent =
            Mat4::from_rotation_translation(Quat::from_rotation_y(0.65), Vec3::NEG_Z * 8.0);
        let child = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 2.0, 0.6),
            Quat::from_rotation_y(0.4),
            Vec3::new(0.7, 0.0, 0.0),
        );
        let model = parent * child;
        let local_near = Vec3::new(0.21, 0.0, 2.0);
        let local_hit = Vec3::new(0.21, 0.0, 0.5);
        let segment = ray(
            model.transform_point3(local_near),
            model.transform_point3(Vec3::new(0.21, 0.0, -2.0)),
        );
        let bounds = cube
            .bounds()
            .transformed(model)
            .expect("affine child fixture");
        let exact = candidate_distance(segment, bounds, model, Some(cube), f32::INFINITY)
            .expect("ray meets the child's positive local Z face");
        let expected = model.transform_point3(local_hit).distance(segment.origin);
        assert!((exact - expected).abs() < 1e-5);
        assert!(ray_intersects_aabb(segment, bounds).expect("broad-phase includes hit") < exact);
        Ok(())
    }
}
