use engine_assets::{AssetPath, AssetServer, TerrainData};
use engine_scene::{Scene, Terrain};
use glam::Vec3;
use rapier3d::{na::DMatrix, parry::shape::HeightFieldFlags};

use super::*;

pub(super) struct TerrainCollider {
    handle: ColliderHandle,
    path: AssetPath,
    revision: u64,
    seen: u64,
}

impl PhysicsWorld {
    pub(super) fn sync_terrains(&mut self, scene: &Scene, assets: &AssetServer) {
        scene.visit_terrains(|entity, terrain, translation| {
            let (Some(data), Some(revision), Some(uuid)) = (
                assets.terrain(&terrain.path),
                assets.terrain_collision_revision(&terrain.path),
                scene.uuid(entity),
            ) else {
                return;
            };
            self.sync_terrain(entity, terrain, data, revision, translation, uuid);
        });

        self.terrain_colliders.retain(|_, state| {
            if state.seen == self.epoch {
                return true;
            }
            self.colliders
                .remove(state.handle, &mut self.islands, &mut self.bodies, true);
            self.retired_colliders.push(state.handle);
            false
        });
    }

    fn sync_terrain(
        &mut self,
        entity: Entity,
        terrain: &Terrain,
        data: &TerrainData,
        revision: u64,
        translation: Vec3,
        uuid: Uuid,
    ) {
        let pose = Isometry3::translation(translation.x, translation.y, translation.z);
        if let Some(state) = self.terrain_colliders.get_mut(&entity) {
            let collider = self.colliders.get(state.handle);
            let position_changed = collider.is_some_and(|collider| *collider.position() != pose);
            let shape_changed = state.path != terrain.path || state.revision != revision;
            if (shape_changed || position_changed)
                && let Some(collider) = self.colliders.get_mut(state.handle)
            {
                if shape_changed {
                    collider.set_shape(heightfield(data));
                }
                if position_changed {
                    collider.set_position(pose);
                }
            }
            if state.path != terrain.path {
                state.path = terrain.path.clone();
            }
            state.revision = revision;
            state.seen = self.epoch;
            return;
        }
        let handle = self.colliders.insert(
            ColliderBuilder::new(heightfield(data))
                .position(pose)
                .friction(0.7)
                .active_events(ActiveEvents::COLLISION_EVENTS)
                .active_collision_types(ActiveCollisionTypes::all())
                .build(),
        );
        self.collider_entities
            .insert(handle, ColliderIdentity { entity, uuid });
        self.terrain_colliders.insert(
            entity,
            TerrainCollider {
                handle,
                path: terrain.path.clone(),
                revision,
                seen: self.epoch,
            },
        );
    }
}

fn heightfield(data: &TerrainData) -> SharedShape {
    let count = data.info.size;
    let extent = data.info.step * (count - 1) as f32;
    // In Parry the row is +Z, the column +X. Keep the default, non-zigzag
    // diagonal from (x + 1, z) to (x, z + 1), as used by CPU/GPU geometry.
    let heights = DMatrix::from_fn(count, count, |z, x| data.vertex(x, z).y);
    SharedShape::heightfield_with_flags(
        heights,
        vector(Vec3::new(extent, 1.0, extent)),
        HeightFieldFlags::FIX_INTERNAL_EDGES,
    )
}
