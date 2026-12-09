//! CPU line geometry for the editor's physics overlay.
//! Geometry and scale policy are shared with physics via engine_scene.

use std::{f32::consts::TAU, sync::LazyLock};

use bytemuck::{Pod, Zeroable};
use engine_assets::{AssetServer, MeshData};
use engine_scene::{BakedColliderShape, Scene};
use glam::{Mat4, Vec2, Vec3};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct WireVertex {
    pub(crate) position: [f32; 3],
    pub(crate) color: [f32; 3],
}

const COLLIDER_COLOR: [f32; 3] = [0.1, 1.0, 0.3];
const CIRCLE_SEGMENTS: usize = 32;
static UNIT_CIRCLE: LazyLock<[Vec2; CIRCLE_SEGMENTS]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let angle = i as f32 * (TAU / CIRCLE_SEGMENTS as f32);
        let (sin, cos) = angle.sin_cos();
        Vec2::new(cos, sin)
    })
});

/// Emits a world-space line list without a temporary heap allocation or
/// discarding the previous frame's capacity.
pub(crate) fn collect_lines(scene: &Scene, assets: &AssetServer, vertices: &mut Vec<WireVertex>) {
    vertices.clear();
    scene.visit_render_colliders(|entity, global, collider| {
        let Some(pose) = scene.render_collider_pose(entity, global) else {
            return;
        };
        let Some((shape, _)) = collider.shape.bake(pose.scale) else {
            return;
        };
        // Shape dimensions already include the authored scales. Only move
        // and rotate that baked geometry into the render pose.
        let world = Mat4::from_rotation_translation(pose.rotation, pose.position);
        let mut lines = Lines { world, vertices };
        match shape {
            BakedColliderShape::Cuboid { half_extents } => lines.cuboid(half_extents),
            BakedColliderShape::Ball { radius } => lines.ball(radius),
            BakedColliderShape::Capsule {
                half_height,
                radius,
            } => lines.capsule(half_height, radius),
            BakedColliderShape::TriMesh { mesh, scale } => {
                // A stale mesh handle is not a solid collider in physics.
                // Do not draw misleading placeholder geometry in the overlay.
                if let Some(mesh) = assets.mesh(mesh) {
                    lines.trimesh(mesh, scale);
                }
            }
        }
    });
}

struct Lines<'a> {
    world: Mat4,
    vertices: &'a mut Vec<WireVertex>,
}

impl Lines<'_> {
    fn line(&mut self, a: Vec3, b: Vec3) {
        let a = self.world.transform_point3(a);
        let b = self.world.transform_point3(b);
        if a.is_finite() && b.is_finite() && a != b {
            self.vertices.extend([a, b].map(|position| WireVertex {
                position: position.to_array(),
                color: COLLIDER_COLOR,
            }));
        }
    }

    fn cuboid(&mut self, half_extents: Vec3) {
        // Each bit selects one corner sign. An edge flips exactly one bit.
        let corners: [Vec3; 8] = std::array::from_fn(|i| {
            Vec3::new(
                if i & 1 == 0 { -1.0 } else { 1.0 },
                if i & 2 == 0 { -1.0 } else { 1.0 },
                if i & 4 == 0 { -1.0 } else { 1.0 },
            ) * half_extents
        });
        for (i, base) in corners.into_iter().enumerate() {
            for bit in [1, 2, 4] {
                if i & bit == 0 {
                    self.line(base, corners[i | bit]);
                }
            }
        }
    }

    fn circle(&mut self, center: Vec3, x: Vec3, y: Vec3, radius: f32, segments: usize) {
        let point = |index: usize| {
            let turn = UNIT_CIRCLE[index % CIRCLE_SEGMENTS];
            center + (x * turn.x + y * turn.y) * radius
        };
        let mut start = point(0);
        for i in 1..=segments {
            let end = point(i);
            self.line(start, end);
            start = end;
        }
    }

    fn ball(&mut self, radius: f32) {
        for (x, y) in [(Vec3::X, Vec3::Y), (Vec3::X, Vec3::Z), (Vec3::Y, Vec3::Z)] {
            self.circle(Vec3::ZERO, x, y, radius, CIRCLE_SEGMENTS);
        }
    }

    fn capsule(&mut self, half_height: f32, radius: f32) {
        if half_height == 0.0 {
            self.ball(radius);
            return;
        }
        let top = Vec3::Y * half_height;
        for cap in [top, -top] {
            let up = Vec3::Y * cap.y.signum();
            self.circle(cap, Vec3::X, Vec3::Z, radius, CIRCLE_SEGMENTS);
            self.circle(cap, Vec3::X, up, radius, CIRCLE_SEGMENTS / 2);
            self.circle(cap, Vec3::Z, up, radius, CIRCLE_SEGMENTS / 2);
        }
        for unit in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z] {
            let offset = unit * radius;
            self.line(offset + top, offset - top);
        }
    }

    fn trimesh(&mut self, mesh: &MeshData, scale: Vec3) {
        let positions = mesh.positions();
        for &[a, b, c] in mesh.indices().as_chunks::<3>().0 {
            let [a, b, c] = [a, b, c].map(|index| positions[index as usize] * scale);
            self.line(a, b);
            self.line(b, c);
            self.line(c, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use engine_core::Aabb;
    use engine_scene::{ColliderComponent, ColliderShape, Transform};
    use glam::{Quat, Vec4};

    use super::*;

    fn geometry_bounds(vertices: &[WireVertex]) -> Option<Aabb> {
        let points: Vec<_> = vertices
            .iter()
            .map(|v| Vec3::from_array(v.position))
            .collect();
        Aabb::from_points(&points)
    }

    #[test]
    fn wire_shapes_bake_scale_once_and_reuse_the_vertex_buffer() -> Result<()> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let position = Vec3::new(1.0, 2.0, -3.0);
        scene.set_transform(
            entity,
            Transform {
                position,
                scale: Vec3::new(-2.0, 3.0, 0.5),
                ..Default::default()
            },
        )?;
        scene.propagate_transforms();

        let fixtures = [
            (
                ColliderShape::Cuboid {
                    half_extents: Vec3::ONE,
                },
                Vec3::new(2.0, 3.0, 0.5),
                24,
            ),
            (ColliderShape::Ball { radius: 0.5 }, Vec3::splat(1.5), 192),
            (
                ColliderShape::Capsule {
                    half_height: 1.0,
                    radius: 0.5,
                },
                Vec3::new(1.5, 4.5, 1.5),
                264,
            ),
        ];
        let mut vertices = Vec::new();
        for (shape, half, expected_vertices) in fixtures {
            scene.set_collider(
                entity,
                ColliderComponent {
                    shape,
                    ..Default::default()
                },
            )?;
            collect_lines(&scene, &assets, &mut vertices);
            assert_eq!(vertices.len(), expected_vertices);
            let bounds = geometry_bounds(&vertices).expect("fixture has finite line geometry");
            assert!(bounds.min().abs_diff_eq(position - half, 1e-5));
            assert!(bounds.max().abs_diff_eq(position + half, 1e-5));

            let capacity = vertices.capacity();
            collect_lines(&scene, &assets, &mut vertices);
            assert_eq!(vertices.len(), expected_vertices);
            assert_eq!(vertices.capacity(), capacity);
        }
        Ok(())
    }

    #[test]
    fn asymmetric_trimesh_uses_absolute_scale_and_retains_rotation_with_a_negative_y_axis()
    -> Result<()> {
        let mut assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let positions = [Vec3::X, Vec3::Y, Vec3::new(0.1, 0.2, 1.4)];
        let mesh = assets.add_mesh(
            "wire-fixture.glb".parse()?,
            MeshData::new(
                positions.to_vec(),
                vec![Vec3::Z; 3],
                vec![Vec2::ZERO; 3],
                vec![Vec4::new(1.0, 0.0, 0.0, 1.0); 3],
                vec![0, 1, 2],
            )?,
        )?;
        let rotation = Quat::from_rotation_x(0.45) * Quat::from_rotation_z(-0.5);
        let position = Vec3::new(1.0, 2.0, 3.0);
        let scale = Vec3::new(2.0, -1.5, 0.75);
        scene.set_transform(
            entity,
            Transform {
                position,
                rotation,
                scale,
            },
        )?;
        scene.set_collider(
            entity,
            ColliderComponent {
                shape: ColliderShape::TriMesh {
                    mesh,
                    source_mesh_path: None,
                },
                ..Default::default()
            },
        )?;
        scene.propagate_transforms();

        let mut vertices = Vec::new();
        collect_lines(&scene, &assets, &mut vertices);
        assert_eq!(vertices.len(), 6);
        for (v, index) in vertices.iter().zip([0, 1, 1, 2, 2, 0]) {
            let expected = position + rotation * (positions[index] * scale.abs());
            assert!(Vec3::from_array(v.position).abs_diff_eq(expected, 1e-5));
        }

        assets.clear_non_builtin();
        collect_lines(&scene, &assets, &mut vertices);
        assert!(vertices.is_empty(), "a stale mesh collider is not drawn");
        Ok(())
    }
}
