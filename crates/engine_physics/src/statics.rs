//! The part of a scene that never moves, as plain triangles. It follows the
//! placement rules of [`PhysicsWorld::sync_in`](crate::PhysicsWorld::sync_in).

use std::{ops::Range, sync::Arc};

use engine_assets::{AssetPath, AssetServer, TerrainData};
use engine_scene::{
    BakedColliderShape, CharacterController, RigidBodyComponent, RigidBodyKind, Scene, Transform,
    Uuid,
};
use glam::{Vec2, Vec3, Vec3Swizzles};
use rapier3d::parry::shape::{Ball, Capsule, Cuboid};

use crate::conversion::{point, pose, vector};

/// Sides of a round collider.
const ROUND: u32 = 16;

/// The solid colliders of a scene that nothing can move: terrain and shapes
/// without a body or with a fixed one. Equal values give equal geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StaticColliders {
    solids: Vec<(Uuid, BakedColliderShape, Transform)>,
    terrains: Vec<(Uuid, AssetPath, u64, Vec3)>,
}

impl StaticColliders {
    pub fn collect(scene: &Scene, assets: &AssetServer) -> Self {
        let mut found = Self::default();
        scene.visit_physics_colliders(|entity, _, config, has_parent| {
            let movable = scene
                .component::<RigidBodyComponent>(entity)
                .is_some_and(|body| has_parent || body.kind != RigidBodyKind::Fixed);
            if config.is_sensor
                || movable
                || scene.component::<CharacterController>(entity).is_some()
                || (has_parent && scene.has_physics_body_ancestor(entity))
            {
                return;
            }
            let (Some(uuid), Some(world)) =
                (scene.uuid(entity), scene.physics_collider_pose(entity))
            else {
                return;
            };
            let Some((shape, _)) = config.shape.bake(world.scale) else {
                return;
            };
            let missing = matches!(shape, BakedColliderShape::TriMesh { mesh, .. }
                if assets.mesh(mesh).is_none());
            if !missing && pose(world).is_some() {
                found.solids.push((uuid, shape, world));
            }
        });
        scene.visit_terrains(|entity, terrain, translation| {
            if let (Some(uuid), Some(revision)) = (
                scene.uuid(entity),
                assets.terrain_collision_revision(&terrain.path),
            ) {
                found
                    .terrains
                    .push((uuid, terrain.path.clone(), revision, translation));
            }
        });
        found.solids.sort_unstable_by_key(|(uuid, ..)| *uuid);
        found.terrains.sort_unstable_by_key(|(uuid, ..)| *uuid);
        found
    }

    pub fn geometry(&self, assets: &AssetServer) -> StaticGeometry {
        let mut geometry = StaticGeometry::default();
        for (_, shape, world) in &self.solids {
            geometry.add_solid(assets, *shape, *world);
        }
        for (_, path, _, translation) in &self.terrains {
            if let Some(data) = assets.terrain_arc(path) {
                geometry.terrains.push(HeightGrid {
                    data: Arc::clone(data),
                    translation: *translation,
                });
            }
        }
        geometry
    }
}

/// World-space triangles, counterclockwise when seen from outside.
#[derive(Clone, Debug, Default)]
pub struct StaticGeometry {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// The triangles of each closed convex solid.
    pub convex: Vec<Range<usize>>,
    pub terrains: Vec<HeightGrid>,
}

impl StaticGeometry {
    fn add_solid(&mut self, assets: &AssetServer, shape: BakedColliderShape, world: Transform) {
        let Some(place) = pose(world) else {
            return;
        };
        let (vertices, triangles) = match shape {
            BakedColliderShape::Cuboid { half_extents } => {
                Cuboid::new(vector(half_extents)).to_trimesh()
            }
            BakedColliderShape::Ball { radius } => Ball::new(radius).to_trimesh(ROUND, ROUND),
            BakedColliderShape::Capsule {
                half_height,
                radius,
            } => Capsule::new_y(half_height, radius).to_trimesh(ROUND, ROUND),
            BakedColliderShape::TriMesh { mesh, scale } => {
                let Some(mesh) = assets.mesh(mesh) else {
                    return;
                };
                (
                    mesh.positions().iter().map(|&v| point(v * scale)).collect(),
                    mesh.indices().as_chunks::<3>().0.to_vec(),
                )
            }
        };
        let base = self.vertices.len() as u32;
        let first = self.triangles.len();
        self.vertices.extend(vertices.iter().map(|vertex| {
            let vertex = place * vertex;
            Vec3::new(vertex.x, vertex.y, vertex.z)
        }));
        self.triangles.extend(
            triangles
                .iter()
                .map(|corners| corners.map(|corner| base + corner)),
        );
        if !matches!(shape, BakedColliderShape::TriMesh { .. }) {
            self.convex.push(first..self.triangles.len());
        }
    }
}

/// The surface of one terrain in world space.
#[derive(Clone, Debug)]
pub struct HeightGrid {
    data: Arc<TerrainData>,
    translation: Vec3,
}

impl HeightGrid {
    fn vertex(&self, x: usize, z: usize) -> Vec3 {
        self.data.vertex(x, z) + self.translation
    }

    /// The lowest and the highest corner on the horizontal plane.
    pub fn corners(&self) -> [Vec2; 2] {
        let last = self.data.info.size - 1;
        [self.vertex(0, 0).xz(), self.vertex(last, last).xz()]
    }

    pub fn height_at(&self, point: Vec2) -> Option<f32> {
        let local = point - self.translation.xz();
        Some(self.data.height_at(local.x, local.y)? + self.translation.y)
    }

    /// Visit the triangles of all quads that touch a horizontal rectangle.
    pub fn triangles(&self, (min, max): (Vec2, Vec2), mut visit: impl FnMut([Vec3; 3])) {
        let [corner, _] = self.corners();
        let min = (min - corner) / self.data.info.step;
        let max = (max - corner) / self.data.info.step;
        let quads = self.data.info.size - 1;
        let range =
            |min: f32, max: f32| min.max(0.0) as usize..(max.max(0.0).ceil() as usize).min(quads);
        for z in range(min.y, max.y) {
            for x in range(min.x, max.x) {
                let a = self.vertex(x, z);
                let b = self.vertex(x + 1, z);
                let c = self.vertex(x, z + 1);
                let d = self.vertex(x + 1, z + 1);
                visit([a, c, b]);
                visit([b, c, d]);
            }
        }
    }
}

#[cfg(test)]
mod tests;
