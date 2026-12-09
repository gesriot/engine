//! CPU-side frame packing shared by color and shadow rendering.

use std::collections::HashMap;

use engine_assets::{AlphaMode, AssetServer, Handle, MaterialData, MeshData};
use engine_core::Aabb;
use glam::{Mat4, Vec3};

use crate::{
    RenderError,
    batch::{self, DrawItem, DrawKey},
    cache::HandleBuildHasher,
    pbr::ObjectData,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RawPair {
    pub(crate) mesh: Handle<MeshData>,
    pub(crate) material: Handle<MaterialData>,
}

impl From<DrawKey> for RawPair {
    fn from(key: DrawKey) -> Self {
        Self {
            mesh: key.mesh,
            material: key.material,
        }
    }
}

impl RawPair {
    fn metadata(self, assets: &AssetServer) -> PairState {
        let mesh = assets
            .mesh(self.mesh)
            .or_else(|| assets.mesh(assets.missing_mesh()))
            .expect("the fallback mesh is an immutable built-in asset");
        let material = assets
            .material(self.material)
            .or_else(|| assets.material(assets.missing_material()))
            .expect("the fallback material is an immutable built-in asset");
        PairState {
            raw: self,
            bounds: mesh.bounds(),
            alpha_mode: material.alpha_mode,
            prepared: None,
        }
    }
}

struct PairState {
    raw: RawPair,
    bounds: Aabb,
    alpha_mode: AlphaMode,
    prepared: Option<RawPair>,
}

const UNSEEN: u32 = u32::MAX;
const INVALID: u32 = u32::MAX - 1;

struct ObjectSlot {
    pair: usize,
    object_id: u32,
}

pub(crate) struct BlendDraw {
    pub(crate) item: DrawItem,
    distance_squared: f32,
}

#[derive(Default)]
pub(crate) struct FramePacking {
    pairs_by_raw: HashMap<RawPair, usize, HandleBuildHasher>,
    last_pair: Option<(RawPair, usize)>,
    pairs: Vec<PairState>,
    slots: Vec<ObjectSlot>,
    prepares: usize,
    pub(crate) objects: Vec<ObjectData>,
    pub(crate) camera_ids: Vec<u32>,
    pub(crate) shadow_ids: Vec<u32>,
    pub(crate) opaque: Vec<DrawItem>,
    pub(crate) masked: Vec<DrawItem>,
    pub(crate) blended: Vec<BlendDraw>,
    pub(crate) shadow_opaque: Vec<DrawItem>,
    pub(crate) shadow_masked: Vec<DrawItem>,
}

impl FramePacking {
    pub(crate) fn clear(&mut self) {
        self.pairs_by_raw.clear();
        self.last_pair = None;
        self.pairs.clear();
        self.slots.clear();
        self.objects.clear();
        self.camera_ids.clear();
        self.shadow_ids.clear();
        self.opaque.clear();
        self.masked.clear();
        self.blended.clear();
        self.shadow_opaque.clear();
        self.shadow_masked.clear();
        self.prepares = 0;
    }

    /// Register the candidate in traversal order, and reuse pair-invariant
    /// mesh bounds even before knowing which camera/light frusta contain it.
    pub(crate) fn register_candidate(&mut self, assets: &AssetServer, raw: RawPair) -> Aabb {
        let pair = match self.last_pair {
            Some((last, pair)) if last == raw => pair,
            _ => {
                let pair = *self.pairs_by_raw.entry(raw).or_insert_with(|| {
                    let pair = self.pairs.len();
                    self.pairs.push(raw.metadata(assets));
                    pair
                });
                self.last_pair = Some((raw, pair));
                pair
            }
        };
        self.slots.push(ObjectSlot {
            pair,
            object_id: UNSEEN,
        });
        self.pairs[pair].bounds
    }

    pub(crate) fn add_camera(
        &mut self,
        candidate: usize,
        model: Mat4,
        mirrored: bool,
        world_center: Vec3,
        eye: Vec3,
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<bool, RenderError> {
        let Some(object_id) = self.object_id(candidate, model)? else {
            return Ok(false);
        };
        let pair = self.slots[candidate].pair;
        let item = self.draw_item(pair, object_id, mirrored, prepare)?;
        match self.pairs[pair].alpha_mode {
            AlphaMode::Opaque => self.opaque.push(item),
            AlphaMode::Mask { .. } => self.masked.push(item),
            AlphaMode::Blend => self.blended.push(BlendDraw {
                item,
                distance_squared: world_center.distance_squared(eye),
            }),
        }
        Ok(true)
    }

    pub(crate) fn add_shadow(
        &mut self,
        candidate: usize,
        model: Mat4,
        mirrored: bool,
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<(), RenderError> {
        let pair = self.slots[candidate].pair;
        let alpha_mode = self.pairs[pair].alpha_mode;
        if alpha_mode == AlphaMode::Blend {
            return Ok(());
        }
        let Some(object_id) = self.object_id(candidate, model)? else {
            return Ok(());
        };
        let item = self.draw_item(pair, object_id, mirrored, prepare)?;
        match alpha_mode {
            AlphaMode::Opaque => self.shadow_opaque.push(item),
            AlphaMode::Mask { .. } => self.shadow_masked.push(item),
            AlphaMode::Blend => {}
        }
        Ok(())
    }

    fn object_id(&mut self, candidate: usize, model: Mat4) -> Result<Option<u32>, RenderError> {
        let slot = &mut self.slots[candidate];
        match slot.object_id {
            INVALID => Ok(None),
            UNSEEN => {
                let Some(object) = ObjectData::from_model(model) else {
                    slot.object_id = INVALID;
                    return Ok(None);
                };
                let id = u32::try_from(self.objects.len())
                    .ok()
                    .filter(|id| *id < INVALID)
                    .ok_or(RenderError::Capacity("object transforms"))?;
                self.objects.push(object);
                slot.object_id = id;
                Ok(Some(id))
            }
            id => Ok(Some(id)),
        }
    }

    fn draw_item(
        &mut self,
        pair: usize,
        object_id: u32,
        mirrored: bool,
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<DrawItem, RenderError> {
        let state = &mut self.pairs[pair];
        let handles = if let Some(prepared) = state.prepared {
            prepared
        } else {
            let prepared = prepare(state.raw)?;
            state.prepared = Some(prepared);
            self.prepares += 1;
            prepared
        };
        Ok(DrawItem {
            key: DrawKey {
                mesh: handles.mesh,
                material: handles.material,
                mirrored,
            },
            index: object_id as usize,
        })
    }

    /// Sort canonical handles, not raw pairs: multiple stale handles may
    /// resolve to the same fallback mesh/material and share a draw call.
    pub(crate) fn finish(&mut self) {
        batch::sort(&mut self.opaque);
        batch::sort(&mut self.masked);
        batch::sort(&mut self.shadow_opaque);
        batch::sort(&mut self.shadow_masked);
        self.blended
            .sort_unstable_by(|a, b| b.distance_squared.total_cmp(&a.distance_squared));
        self.camera_ids.extend(
            self.opaque
                .iter()
                .chain(&self.masked)
                .map(|item| item.index as u32)
                .chain(self.blended.iter().map(|draw| draw.item.index as u32)),
        );
        self.shadow_ids.extend(
            self.shadow_opaque
                .iter()
                .chain(&self.shadow_masked)
                .map(|item| item.index as u32),
        );
    }

    pub(crate) fn sample(&self, camera_batches: usize, shadow_batches: usize) -> PackingSample {
        let camera_instances = self.camera_ids.len();
        let shadow_instances = self.shadow_ids.len();
        PackingSample {
            prepare_calls: self.prepares,
            objects: self.objects.len(),
            camera_instances,
            shadow_instances,
            camera_batches,
            shadow_batches,
            object_bytes: self.objects.len() * size_of::<ObjectData>(),
            instance_bytes: (camera_instances + shadow_instances) * size_of::<u32>(),
        }
    }
}

/// CPU-only fixture candidate. Tests supply visibility to exercise packing
/// independently of the two frustum tests and a GPU device.
#[derive(Clone, Copy)]
pub struct PackingCandidate {
    pub mesh: Handle<MeshData>,
    pub material: Handle<MaterialData>,
    pub model: Mat4,
    pub camera_visible: bool,
    pub shadow_visible: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackingSample {
    pub prepare_calls: usize,
    pub objects: usize,
    pub camera_instances: usize,
    pub shadow_instances: usize,
    pub camera_batches: usize,
    pub shadow_batches: usize,
    pub object_bytes: usize,
    pub instance_bytes: usize,
}

/// Headless driver for the renderer's real reusable frame packing. The
/// injected cache callback resolves the same fallback handles without uploads.
#[derive(Default)]
pub struct PackingFixture {
    packing: FramePacking,
    metadata: Vec<(bool, Vec3)>,
}

impl PackingFixture {
    pub fn frame(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        eye: Vec3,
    ) -> Result<PackingSample, RenderError> {
        self.packing.clear();
        self.metadata.clear();
        for candidate in candidates {
            let key = DrawKey::new(candidate.mesh, candidate.material, candidate.model);
            let bounds = self.packing.register_candidate(assets, key.into());
            let center = candidate.model.transform_point3(bounds.center());
            self.metadata.push((key.mirrored, center));
        }
        let prepare = |raw: RawPair| {
            Ok(RawPair {
                mesh: if assets.mesh(raw.mesh).is_some() {
                    raw.mesh
                } else {
                    assets.missing_mesh()
                },
                material: if assets.material(raw.material).is_some() {
                    raw.material
                } else {
                    assets.missing_material()
                },
            })
        };
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.camera_visible {
                let (mirrored, world_center) = self.metadata[index];
                self.packing.add_camera(
                    index,
                    candidate.model,
                    mirrored,
                    world_center,
                    eye,
                    prepare,
                )?;
            }
        }
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.shadow_visible {
                self.packing
                    .add_shadow(index, candidate.model, self.metadata[index].0, prepare)?;
            }
        }
        self.packing.finish();
        let camera_batches = batch::runs(&self.packing.opaque, 0).count()
            + batch::runs(&self.packing.masked, 0).count()
            + self.packing.blended.len();
        let shadow_batches = batch::runs(&self.packing.shadow_opaque, 0).count()
            + batch::runs(&self.packing.shadow_masked, 0).count();
        Ok(self.packing.sample(camera_batches, shadow_batches))
    }

    pub fn model_at(&self, id: u32) -> Option<Mat4> {
        self.packing
            .objects
            .get(id as usize)
            .map(|data| Mat4::from_cols_array_2d(&data.model))
    }

    pub fn camera_ids(&self) -> &[u32] {
        &self.packing.camera_ids
    }

    pub fn shadow_ids(&self) -> &[u32] {
        &self.packing.shadow_ids
    }
}
