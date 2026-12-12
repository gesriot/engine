//! Collect read-only ECS mesh columns into deterministic, reusable frame slots.

use std::collections::HashMap;

use engine_assets::{AssetServer, Handle, MeshData};
use engine_core::Aabb;
use engine_scene::{Entity, RenderMeshColumns, Scene};
use glam::Mat4;
use rayon::prelude::*;

use crate::{
    batch::DrawKey,
    cache::HandleBuildHasher,
    culling::CullCandidate,
    frame_packing::{FramePacking, ObjectSlot, RawPair},
};

const BATCH_SIZE: usize = 512;

type PickingMeta = (Entity, Handle<MeshData>);

#[derive(Default)]
pub(crate) struct CandidateBuffer {
    pub(crate) items: Vec<CullCandidate>,
    pub(crate) picking_meta: Vec<PickingMeta>,
    pub(crate) has_skin_columns: bool,
    batches: Vec<BatchPairs>,
}

impl CandidateBuffer {
    pub(crate) fn collect(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        parallel: bool,
        packing: &mut FramePacking,
    ) {
        self.has_skin_columns = false;
        if !parallel || scene.entity_count() <= BATCH_SIZE {
            self.collect_serial(scene, assets, packing);
            return;
        }

        packing.clear_lists();
        let mut start = 0;
        let mut first_batch = 0;
        scene.visit_render_mesh_columns(|columns| {
            self.has_skin_columns |= columns.skin_poses().is_some();
            let len = columns.meshes().len();
            let end = start + len;
            let batch_count = len.div_ceil(BATCH_SIZE);
            let next_batch = first_batch + batch_count;
            if self.items.len() < end {
                let mesh = assets.missing_mesh();
                let material = assets.missing_material();
                self.items.resize(
                    end,
                    CullCandidate {
                        key: DrawKey::new(mesh, material, Mat4::IDENTITY),
                        model: Mat4::IDENTITY,
                        local_bounds: mesh_bounds(assets, mesh),
                    },
                );
                self.picking_meta.resize(end, (Entity::DANGLING, mesh));
            }
            if self.batches.len() < next_batch {
                self.batches.resize_with(next_batch, BatchPairs::default);
            }
            let items = &mut self.items[start..end];
            let meta = &mut self.picking_meta[start..end];
            let batches = &mut self.batches[first_batch..next_batch];
            let slots = packing.slots_for(start..end);
            if batch_count > 1 {
                items
                    .par_chunks_mut(BATCH_SIZE)
                    .zip(meta.par_chunks_mut(BATCH_SIZE))
                    .zip(slots.par_chunks_mut(BATCH_SIZE).zip(batches.par_iter_mut()))
                    .enumerate()
                    .for_each(|(batch, ((items, meta), (slots, pairs)))| {
                        fill_batch(&columns, batch, assets, items, meta, slots, pairs);
                    });
            } else {
                fill_batch(&columns, 0, assets, items, meta, slots, &mut batches[0]);
            }

            // Each batch accumulated unique raw pairs in first-occurrence order.
            // Merge just those entries in ECS order, not all the candidate rows.
            for batch in &mut *batches {
                for pair in &mut batch.entries {
                    pair.global = packing.register_pair(assets, pair.raw);
                }
            }
            let slots = packing.slots_for(start..end);
            if batch_count > 1 {
                slots
                    .par_chunks_mut(BATCH_SIZE)
                    .zip(batches.par_iter())
                    .for_each(|(slots, pairs)| remap_slots(slots, pairs));
            } else {
                remap_slots(slots, &batches[0]);
            }
            start = end;
            first_batch = next_batch;
        });
        self.items.truncate(start);
        self.picking_meta.truncate(start);
        packing.truncate_slots(start);
    }

    /// The 11c path also avoids worker overhead in small scenes or in serial mode.
    fn collect_serial(&mut self, scene: &Scene, assets: &AssetServer, packing: &mut FramePacking) {
        self.items.clear();
        self.picking_meta.clear();
        packing.clear();
        scene.visit_render_mesh_columns(|columns| {
            let skins = columns.skin_poses();
            self.has_skin_columns |= skins.is_some();
            for (row, (pose, mesh)) in columns.poses().iter().zip(columns.meshes()).enumerate() {
                self.picking_meta.push((columns.entity(row), mesh.mesh));
                let key = DrawKey::new(mesh.mesh, mesh.material, pose.0);
                let mut local_bounds = packing.register_candidate(assets, key.into());
                if let Some(bounds) = skins.and_then(|rows| rows[row].local_bounds()) {
                    packing.mark_last_candidate_skinned();
                    local_bounds = bounds;
                }
                self.items.push(CullCandidate {
                    key,
                    model: pose.0,
                    local_bounds,
                });
            }
        });
    }
}

fn fill_batch(
    columns: &RenderMeshColumns<'_>,
    batch: usize,
    assets: &AssetServer,
    output: &mut [CullCandidate],
    meta: &mut [PickingMeta],
    slots: &mut [ObjectSlot],
    pairs: &mut BatchPairs,
) {
    pairs.clear();
    let start = batch * BATCH_SIZE;
    let end = start + output.len();
    let skins = columns.skin_poses();
    for (i, ((pose, mesh), ((candidate, pick), slot))) in columns.poses()[start..end]
        .iter()
        .zip(&columns.meshes()[start..end])
        .zip(output.iter_mut().zip(meta).zip(slots))
        .enumerate()
    {
        let key = DrawKey::new(mesh.mesh, mesh.material, pose.0);
        let (local, static_bounds) = pairs.register(assets, key.into());
        let skinned_bounds = skins.and_then(|rows| rows[start + i].local_bounds());
        *candidate = CullCandidate {
            key,
            model: pose.0,
            local_bounds: skinned_bounds.unwrap_or(static_bounds),
        };
        *pick = (columns.entity(start + i), mesh.mesh);
        *slot = ObjectSlot::unseen(local);
        slot.set_has_skin(skinned_bounds.is_some());
    }
}

fn remap_slots(slots: &mut [ObjectSlot], pairs: &BatchPairs) {
    for slot in slots {
        slot.pair = pairs.entries[slot.pair].global;
    }
}

struct LocalPair {
    raw: RawPair,
    bounds: Aabb,
    global: usize,
}

#[derive(Default)]
struct BatchPairs {
    entries: Vec<LocalPair>,
    by_raw: HashMap<RawPair, usize, HandleBuildHasher>,
    recent: [Option<(RawPair, usize)>; 2],
}

impl BatchPairs {
    fn clear(&mut self) {
        self.entries.clear();
        self.by_raw.clear();
        self.recent = [None; 2];
    }

    fn register(&mut self, assets: &AssetServer, raw: RawPair) -> (usize, Aabb) {
        let local = match self.recent {
            [Some((a, local)), _] if a == raw => local,
            [_, Some((b, local))] if b == raw => local,
            [previous, _] => {
                let local = *self.by_raw.entry(raw).or_insert_with(|| {
                    let index = self.entries.len();
                    self.entries.push(LocalPair {
                        raw,
                        bounds: mesh_bounds(assets, raw.mesh),
                        global: 0,
                    });
                    index
                });
                self.recent = [Some((raw, local)), previous];
                local
            }
        };
        (local, self.entries[local].bounds)
    }
}

fn mesh_bounds(assets: &AssetServer, mesh: Handle<MeshData>) -> Aabb {
    assets
        .mesh(mesh)
        .or_else(|| assets.mesh(assets.missing_mesh()))
        .expect("the fallback mesh is an immutable built-in asset")
        .bounds()
}

#[cfg(test)]
mod tests {
    use engine_assets::{AlphaMode, MaterialData};
    use engine_scene::{MeshComponent, Transform};
    use glam::{Vec2, Vec3, Vec4};

    use super::*;
    use crate::pbr::ObjectData;

    #[test]
    fn parallel_slots_match_serial_across_archetypes_and_recycled_entities() -> anyhow::Result<()> {
        let mut assets = AssetServer::new()?;
        let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        let stale = assets.add_material("stale.mat".parse()?, MaterialData::default())?;
        let stale_mesh = assets.add_mesh(
            "stale.glb#mesh0.0".parse()?,
            MeshData::new(
                vec![Vec3::splat(4.0)],
                vec![Vec3::Y],
                vec![Vec2::ZERO],
                vec![Vec4::new(1.0, 0.0, 0.0, 1.0)],
                vec![],
            )?,
        )?;
        assets.clear_non_builtin();
        assert!(assets.mesh(stale_mesh).is_none());
        let missing_mesh = assets.missing_mesh();
        let missing_bounds = mesh_bounds(&assets, missing_mesh);
        let mut materials = vec![material, stale, assets.missing_material()];
        for i in 0..8 {
            materials.push(assets.add_material(
                format!("a{i}.mat").parse()?,
                MaterialData {
                    alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
                    ..Default::default()
                },
            )?);
        }
        let mut scene = Scene::new();
        let parent = scene.spawn()?;
        let recycled = scene.spawn()?;
        scene.despawn_recursive(recycled)?;
        let mut first = None;
        for i in 0..(BATCH_SIZE * 5 + 23) {
            let entity = scene.spawn()?;
            first.get_or_insert(entity);
            if i % 3 == 0 {
                scene.set_parent(entity, Some(parent))?;
            }
            scene.set_mesh(
                entity,
                MeshComponent::new(
                    if i % 5 == 0 {
                        stale_mesh
                    } else if i % 7 == 0 {
                        plane
                    } else if i % 11 == 0 {
                        missing_mesh
                    } else {
                        cube
                    },
                    materials[i % materials.len()],
                ),
            )?;
            scene.set_transform(
                entity,
                Transform {
                    position: Vec3::X * i as f32,
                    scale: Vec3::new(if i % 5 == 0 { -1.0 } else { 1.0 }, 1.0, 1.0),
                    ..Default::default()
                },
            )?;
        }
        scene.propagate_transforms();
        let mut serial = CandidateBuffer::default();
        let mut parallel = CandidateBuffer::default();
        let mut packed_serial = FramePacking::default();
        let mut packed_parallel = FramePacking::default();

        for step in 0..3 {
            serial.collect(&scene, &assets, false, &mut packed_serial);
            parallel.collect(&scene, &assets, true, &mut packed_parallel);
            assert_eq!(serial.items, parallel.items);
            assert_eq!(serial.picking_meta, parallel.picking_meta);
            assert!(
                parallel
                    .picking_meta
                    .iter()
                    .all(|(entity, _)| *entity != recycled)
            );
            let mut missing_count = 0;
            for (index, candidate) in parallel.items.iter().enumerate() {
                assert_eq!(
                    packed_parallel.candidate_pair(index),
                    packed_serial.candidate_pair(index)
                );
                assert_eq!(packed_parallel.candidate_pair(index), candidate.key.into());
                if candidate.key.mesh == stale_mesh {
                    missing_count += 1;
                    assert_eq!(candidate.local_bounds, missing_bounds);
                    assert_eq!(parallel.picking_meta[index].1, stale_mesh);
                }
            }
            assert!(missing_count > 0);
            // Exercise reused object slots, canonical fallback pairs and both
            // ID streams after *each* collection (including a smaller scene).
            let prepare = |raw: RawPair| {
                Ok(RawPair {
                    mesh: if assets.mesh(raw.mesh).is_some() {
                        raw.mesh
                    } else {
                        missing_mesh
                    },
                    material: if assets.material(raw.material).is_some() {
                        raw.material
                    } else {
                        assets.missing_material()
                    },
                })
            };
            for (packing, buffer) in [
                (&mut packed_serial, &serial),
                (&mut packed_parallel, &parallel),
            ] {
                for (i, candidate) in buffer.items.iter().enumerate() {
                    packing.add_camera(
                        i,
                        candidate.model,
                        candidate.key.mirrored,
                        || {
                            candidate
                                .model
                                .transform_point3(candidate.local_bounds.center())
                                .length_squared()
                        },
                        &[],
                        prepare,
                    )?;
                    packing.add_shadow(
                        i,
                        candidate.model,
                        candidate.key.mirrored,
                        0b0110,
                        &[],
                        prepare,
                    )?;
                }
                packing.finish();
                assert_eq!(packing.objects.len(), buffer.items.len());
            }
            assert_eq!(packed_serial.camera_ids, packed_parallel.camera_ids);
            assert_eq!(packed_serial.shadow_ids, packed_parallel.shadow_ids);
            assert_eq!(
                bytemuck::cast_slice::<ObjectData, u8>(&packed_serial.objects),
                bytemuck::cast_slice::<ObjectData, u8>(&packed_parallel.objects),
            );
            if step == 0 {
                scene.despawn_recursive(first.expect("the nonempty fixture has a first mesh"))?;
            } else if step == 1 {
                scene.despawn_recursive(parent)?;
            }
        }
        // The renderer may switch culling modes in the editor between frames.
        parallel.collect(&scene, &assets, false, &mut packed_parallel);
        assert_eq!(serial.items, parallel.items);
        assert_eq!(serial.picking_meta, parallel.picking_meta);
        Ok(())
    }
}
