//! CPU-side frame packing shared by color and shadow rendering.

use std::{collections::HashMap, ops::Range, time::Instant};

use engine_assets::{AlphaMode, AssetServer, Handle, MaterialData, MeshData};
use engine_core::Aabb;
use glam::{Mat4, Vec3};
use wgpu::WriteOnly;

use crate::{
    RenderError,
    batch::{self, DrawItem, DrawKey},
    cache::HandleBuildHasher,
    pbr::ObjectData,
    shadow::CASCADE_COUNT,
    staging::{self, StageFillTimings},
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
    fn draw_key(self, mirrored: bool) -> DrawKey {
        DrawKey {
            mesh: self.mesh,
            material: self.material,
            mirrored,
        }
    }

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
    prepared: Option<PreparedPair>,
}

#[derive(Clone, Copy)]
struct PreparedPair {
    handles: RawPair,
    index: u32,
}

const UNSEEN: u32 = u32::MAX;
const INVALID: u32 = u32::MAX - 1;

pub(crate) struct ObjectSlot {
    pub(crate) pair: usize,
    object_id: u32,
    palette_slot: u32,
}

impl ObjectSlot {
    pub(crate) fn unseen(pair: usize) -> Self {
        Self {
            pair,
            object_id: UNSEEN,
            palette_slot: 0,
        }
    }

    /// Mark a scene row as possessing a skin pose until its shared GPU
    /// object is assigned. Static rows never need a second ECS lookup.
    pub(crate) fn set_has_skin(&mut self, skinned: bool) {
        self.palette_slot = if skinned { UNSEEN } else { 0 };
    }
}

pub(crate) struct BlendDraw {
    pub(crate) item: DrawItem,
    distance_squared: f32,
}

/// One compact appearance in a color or shadow phase. Mirroring occupies
/// the low bit of the canonical pair index, so opposite winding never batches.
#[derive(Clone, Copy)]
struct IndexedDraw {
    group: u32,
    object_id: u32,
}

impl IndexedDraw {
    fn new(pair: u32, object_id: u32, mirrored: bool) -> Self {
        Self {
            group: (pair << 1) | u32::from(mirrored),
            object_id,
        }
    }
}

#[derive(Default)]
struct DrawGrouping {
    ordered_groups: Vec<(DrawKey, usize)>,
    offsets: Vec<usize>,
}

impl DrawGrouping {
    fn prepare(&mut self, canonical_pairs: &[RawPair]) {
        self.ordered_groups.clear();
        for (i, &pair) in canonical_pairs.iter().enumerate() {
            self.ordered_groups.push((pair.draw_key(false), i * 2));
            self.ordered_groups.push((pair.draw_key(true), i * 2 + 1));
        }
        // Preserve the old cross-key order too, but compare only the small
        // palette of unique keys, never a full list of visible instances.
        self.ordered_groups.sort_unstable_by_key(|&(key, _)| key);
    }
}

#[derive(Default)]
pub(crate) struct DrawList {
    items: Vec<IndexedDraw>,
    ranges: Vec<(DrawKey, Range<usize>)>,
}

impl DrawList {
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn clear(&mut self) {
        self.items.clear();
        self.ranges.clear();
    }

    fn push(&mut self, item: IndexedDraw) {
        self.items.push(item);
    }

    fn prepare_offsets(&mut self, grouping: &mut DrawGrouping) {
        self.ranges.clear();
        if self.items.is_empty() {
            return;
        }
        let offsets = &mut grouping.offsets;
        offsets.clear();
        offsets.resize(grouping.ordered_groups.len(), 0);
        for item in &self.items {
            offsets[item.group as usize] += 1;
        }
        let mut start = 0;
        for &(key, group) in &grouping.ordered_groups {
            let count = std::mem::replace(&mut offsets[group], start);
            if count != 0 {
                self.ranges.push((key, start..start + count));
                start += count;
            }
        }
        debug_assert_eq!(start, self.items.len());
    }

    fn emit_ids(&self, grouping: &mut DrawGrouping, mut write: impl FnMut(usize, u32)) {
        // Increasing each group's write cursor while walking input order is
        // what makes equal-key instances stable, including fallback aliases.
        for item in &self.items {
            let offset = &mut grouping.offsets[item.group as usize];
            write(*offset, item.object_id);
            *offset += 1;
        }
    }

    fn finish(&mut self, grouping: &mut DrawGrouping, ids: &mut Vec<u32>) {
        self.prepare_offsets(grouping);
        let first = ids.len();
        ids.resize(first + self.items.len(), 0);
        let output = &mut ids[first..];
        self.emit_ids(grouping, |offset, id| output[offset] = id);
    }

    fn finish_staged(&mut self, grouping: &mut DrawGrouping, mut output: WriteOnly<'_, [[u8; 4]]>) {
        debug_assert_eq!(output.len(), self.items.len());
        self.prepare_offsets(grouping);
        self.emit_ids(grouping, |offset, id| {
            output
                .slice(offset..=offset)
                .split_off_first()
                .expect("the counting cursor points to an index in this draw list")
                .write(id.to_ne_bytes());
        });
    }

    /// Iterate the ranges without rescanning all instances. Caller validates
    /// the uploaded stream against GPU limits before converting ranges to u32.
    pub(crate) fn runs(
        &self,
        first_instance: u32,
    ) -> impl Iterator<Item = (DrawKey, Range<u32>)> + '_ {
        self.ranges.iter().map(move |(key, range)| {
            (
                *key,
                first_instance + range.start as u32..first_instance + range.end as u32,
            )
        })
    }
}

#[derive(Default)]
pub(crate) struct ShadowLayer {
    pub(crate) opaque: DrawList,
    pub(crate) masked: DrawList,
    /// Index into the aggregate per-frame shadow ID stream.
    pub(crate) first_instance: usize,
}

impl ShadowLayer {
    fn is_empty(&self) -> bool {
        self.opaque.is_empty() && self.masked.is_empty()
    }
}

#[derive(Default)]
pub(crate) struct FramePacking {
    pairs_by_raw: HashMap<RawPair, usize, HandleBuildHasher>,
    last_pair: Option<(RawPair, usize)>,
    pairs: Vec<PairState>,
    canonical_by_pair: HashMap<RawPair, u32, HandleBuildHasher>,
    canonical_pairs: Vec<RawPair>,
    grouping: DrawGrouping,
    slots: Vec<ObjectSlot>,
    prepares: usize,
    pub(crate) objects: Vec<ObjectData>,
    /// One local-space matrix for each joint of each drawable skin instance.
    pub(crate) joints: Vec<Mat4>,
    // A direct-upload row stores only its candidate index, not its matrix.
    staged_rows: Option<Vec<usize>>,
    pub(crate) camera_ids: Vec<u32>,
    pub(crate) shadow_ids: Vec<u32>,
    pub(crate) opaque: DrawList,
    pub(crate) masked: DrawList,
    pub(crate) blended: Vec<BlendDraw>,
    pub(crate) shadow_layers: [ShadowLayer; CASCADE_COUNT],
    /// A caster visible in several cascades is counted only once here.
    pub(crate) unique_shadow_casters: usize,
}

impl FramePacking {
    pub(crate) fn staged() -> Self {
        Self {
            staged_rows: Some(Vec::new()),
            ..Self::default()
        }
    }

    pub(crate) fn uses_staging(&self) -> bool {
        self.staged_rows.is_some()
    }

    pub(crate) fn counts(&self) -> [usize; 3] {
        let objects = self
            .staged_rows
            .as_ref()
            .map_or(self.objects.len(), Vec::len);
        let camera = self.opaque.len() + self.masked.len() + self.blended.len();
        let shadow = self
            .shadow_layers
            .iter()
            .map(|layer| layer.opaque.len() + layer.masked.len())
            .sum();
        [objects, camera, shadow]
    }

    pub(crate) fn clear(&mut self) {
        self.clear_lists();
        self.slots.clear();
    }

    /// Reset draw state but keep provisioned object slots for ordered batch writes.
    pub(crate) fn clear_lists(&mut self) {
        self.pairs_by_raw.clear();
        self.last_pair = None;
        self.pairs.clear();
        self.canonical_by_pair.clear();
        self.canonical_pairs.clear();
        self.objects.clear();
        self.joints.clear();
        if let Some(rows) = &mut self.staged_rows {
            rows.clear();
        }
        self.camera_ids.clear();
        self.shadow_ids.clear();
        self.opaque.clear();
        self.masked.clear();
        self.blended.clear();
        for layer in &mut self.shadow_layers {
            layer.opaque.clear();
            layer.masked.clear();
            layer.first_instance = 0;
        }
        self.unique_shadow_casters = 0;
        self.prepares = 0;
    }

    /// Register the candidate in traversal order, and reuse pair-invariant
    /// mesh bounds even before knowing which camera/light frusta contain it.
    pub(crate) fn register_candidate(&mut self, assets: &AssetServer, raw: RawPair) -> Aabb {
        let pair = self.register_pair(assets, raw);
        self.slots.push(ObjectSlot::unseen(pair));
        self.pairs[pair].bounds
    }

    pub(crate) fn register_pair(&mut self, assets: &AssetServer, raw: RawPair) -> usize {
        match self.last_pair {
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
        }
    }

    pub(crate) fn slots_for(&mut self, range: Range<usize>) -> &mut [ObjectSlot] {
        if self.slots.len() < range.end {
            self.slots.resize_with(range.end, || ObjectSlot::unseen(0));
        }
        &mut self.slots[range]
    }

    pub(crate) fn truncate_slots(&mut self, len: usize) {
        self.slots.truncate(len);
    }

    #[cfg(test)]
    pub(crate) fn candidate_pair(&self, index: usize) -> RawPair {
        self.pairs[self.slots[index].pair].raw
    }

    pub(crate) fn add_camera(
        &mut self,
        candidate: usize,
        model: Mat4,
        mirrored: bool,
        distance_squared: impl FnOnce() -> f32,
        joints: &[Mat4],
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<bool, RenderError> {
        let Some(object_id) = self.object_id(candidate, model, joints)? else {
            return Ok(false);
        };
        let pair = self.slots[candidate].pair;
        let canonical = self.prepare_pair(pair, prepare)?;
        match self.pairs[pair].alpha_mode {
            AlphaMode::Opaque => {
                self.opaque
                    .push(IndexedDraw::new(canonical.index, object_id, mirrored))
            }
            AlphaMode::Mask { .. } => {
                self.masked
                    .push(IndexedDraw::new(canonical.index, object_id, mirrored))
            }
            AlphaMode::Blend => self.blended.push(BlendDraw {
                item: DrawItem {
                    key: canonical.handles.draw_key(mirrored),
                    index: object_id as usize,
                },
                distance_squared: distance_squared(),
            }),
        }
        Ok(true)
    }

    pub(crate) fn add_shadow(
        &mut self,
        candidate: usize,
        model: Mat4,
        mirrored: bool,
        mut mask: u8,
        joints: &[Mat4],
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<(), RenderError> {
        debug_assert!(
            mask < (1 << CASCADE_COUNT),
            "only cascade bits fit in a shadow mask"
        );
        if mask == 0 {
            return Ok(());
        }
        let pair = self.slots[candidate].pair;
        let alpha_mode = self.pairs[pair].alpha_mode;
        if alpha_mode == AlphaMode::Blend {
            return Ok(());
        }
        let Some(object_id) = self.object_id(candidate, model, joints)? else {
            return Ok(());
        };
        let canonical = self.prepare_pair(pair, prepare)?;
        let item = IndexedDraw::new(canonical.index, object_id, mirrored);
        self.unique_shadow_casters += 1;
        // Preparation and matrix packing happen before spreading this one ID
        // to every light layer intersected by the caster.
        while mask != 0 {
            let layer = &mut self.shadow_layers[mask.trailing_zeros() as usize];
            match alpha_mode {
                AlphaMode::Opaque => layer.opaque.push(item),
                AlphaMode::Mask { .. } => layer.masked.push(item),
                AlphaMode::Blend => {}
            }
            mask &= mask - 1;
        }
        Ok(())
    }

    pub(crate) fn shadow_map_mask(&self) -> u8 {
        self.shadow_layers
            .iter()
            .enumerate()
            .fold(0, |mask, (i, layer)| {
                mask | (u8::from(!layer.is_empty()) << i)
            })
    }

    pub(crate) fn mark_last_candidate_skinned(&mut self) {
        self.slots
            .last_mut()
            .expect("skin metadata follows candidate registration")
            .set_has_skin(true);
    }

    pub(crate) fn needs_palette(&self, candidate: usize) -> bool {
        let slot = &self.slots[candidate];
        slot.object_id == UNSEEN && slot.palette_slot == UNSEEN
    }

    pub(crate) fn has_palette(&self, candidate: usize) -> bool {
        let slot = &self.slots[candidate];
        slot.object_id < INVALID && slot.palette_slot != 0
    }

    fn object_id(
        &mut self,
        candidate: usize,
        model: Mat4,
        joints: &[Mat4],
    ) -> Result<Option<u32>, RenderError> {
        let slot = &mut self.slots[candidate];
        match slot.object_id {
            INVALID => Ok(None),
            UNSEEN => {
                let checked_id = |count| {
                    u32::try_from(count)
                        .ok()
                        .filter(|id| *id < INVALID)
                        .ok_or(RenderError::Capacity("object transforms"))
                };
                let (id, object) = if let Some(rows) = &mut self.staged_rows {
                    if !ObjectData::is_packable(model) {
                        slot.object_id = INVALID;
                        return Ok(None);
                    }
                    (checked_id(rows.len())?, None)
                } else {
                    let Some(object) = ObjectData::from_model(model, 0) else {
                        slot.object_id = INVALID;
                        return Ok(None);
                    };
                    (checked_id(self.objects.len())?, Some(object))
                };
                let palette_slot = if joints.is_empty() {
                    0
                } else {
                    // The encoded value is start + 1; zero means unskinned.
                    let end = self.joints.len().saturating_add(joints.len());
                    u32::try_from(end).map_err(|_| RenderError::Capacity("joint palettes"))?;
                    let offset = self.joints.len() as u32 + 1;
                    self.joints.extend_from_slice(joints);
                    offset
                };
                if let Some(mut object) = object {
                    object.set_palette_slot(palette_slot);
                    self.objects.push(object);
                } else if let Some(rows) = &mut self.staged_rows {
                    rows.push(candidate);
                }
                slot.palette_slot = palette_slot;
                slot.object_id = id;
                Ok(Some(id))
            }
            id => Ok(Some(id)),
        }
    }

    fn prepare_pair(
        &mut self,
        pair: usize,
        prepare: impl FnOnce(RawPair) -> Result<RawPair, RenderError>,
    ) -> Result<PreparedPair, RenderError> {
        let state = &mut self.pairs[pair];
        if let Some(canonical) = state.prepared {
            return Ok(canonical);
        }
        let handles = prepare(state.raw)?;
        // Canonicalize only once per raw pair. Several stale raw handles can
        // resolve to the same immutable fallback assets.
        let index = match self.canonical_by_pair.entry(handles) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let index = u32::try_from(self.canonical_pairs.len())
                    .ok()
                    .filter(|&index| index <= u32::MAX >> 1)
                    .ok_or(RenderError::Capacity("canonical draw pairs"))?;
                self.canonical_pairs.push(handles);
                *entry.insert(index)
            }
        };
        let canonical = PreparedPair { handles, index };
        state.prepared = Some(canonical);
        self.prepares += 1;
        Ok(canonical)
    }

    /// Group opaque and alpha-tested draws by dense canonical key, retaining
    /// the input order in each group. Transparent draws stay depth-sorted.
    pub(crate) fn finish(&mut self) {
        self.grouping.prepare(&self.canonical_pairs);
        self.opaque.finish(&mut self.grouping, &mut self.camera_ids);
        self.masked.finish(&mut self.grouping, &mut self.camera_ids);
        self.blended
            .sort_unstable_by(|a, b| b.distance_squared.total_cmp(&a.distance_squared));
        self.camera_ids
            .extend(self.blended.iter().map(|draw| draw.item.index as u32));
        for layer in &mut self.shadow_layers {
            layer.first_instance = self.shadow_ids.len();
            layer
                .opaque
                .finish(&mut self.grouping, &mut self.shadow_ids);
            layer
                .masked
                .finish(&mut self.grouping, &mut self.shadow_ids);
        }
    }

    pub(crate) fn upload_buffered(&self, queue: &wgpu::Queue, buffers: [&wgpu::Buffer; 3]) {
        let outputs = [
            bytemuck::cast_slice(&self.objects),
            bytemuck::cast_slice(&self.camera_ids),
            bytemuck::cast_slice(&self.shadow_ids),
        ];
        for (buffer, bytes) in buffers.into_iter().zip(outputs) {
            if !bytes.is_empty() {
                queue.write_buffer(buffer, 0, bytes);
            }
        }
    }

    pub(crate) fn upload_staged(
        &mut self,
        queue: &wgpu::Queue,
        [objects, camera, shadow]: [&wgpu::Buffer; 3],
        model_at: impl Fn(usize) -> Mat4 + Sync,
        parallel: bool,
    ) -> Result<StageFillTimings, RenderError> {
        let [row_count, camera_count, shadow_count] = self.counts();
        let mut objects = staging::stage(
            queue,
            objects,
            row_count,
            size_of::<ObjectData>(),
            "object transforms",
        )?;
        let mut camera = staging::stage(
            queue,
            camera,
            camera_count,
            size_of::<u32>(),
            "camera instance IDs",
        )?;
        let mut shadow = staging::stage(
            queue,
            shadow,
            shadow_count,
            size_of::<u32>(),
            "shadow instance IDs",
        )?;
        Ok(self.write_staged(
            [
                staging::mapped_bytes(&mut objects),
                staging::mapped_bytes(&mut camera),
                staging::mapped_bytes(&mut shadow),
            ],
            model_at,
            parallel,
        ))
    }

    fn write_staged(
        &mut self,
        [objects, camera, shadow]: [WriteOnly<'_, [u8]>; 3],
        model_at: impl Fn(usize) -> Mat4 + Sync,
        parallel: bool,
    ) -> StageFillTimings {
        let rows = self
            .staged_rows
            .as_deref()
            .expect("only the direct-upload planner supplies staged rows");
        let packing_start = Instant::now();
        if self.joints.is_empty() {
            staging::pack_objects(rows, objects, &|id| (model_at(id), 0), parallel);
        } else {
            staging::pack_objects(
                rows,
                objects,
                &|id| (model_at(id), self.slots[id].palette_slot),
                parallel,
            );
        }
        let packing = packing_start.elapsed();

        let sorting_start = Instant::now();
        let (camera, camera_remainder) = camera.into_chunks::<4>();
        let (shadow, shadow_remainder) = shadow.into_chunks::<4>();
        debug_assert!(camera_remainder.is_empty() && shadow_remainder.is_empty());
        let (opaque, remaining) = camera.split_at(self.opaque.len());
        let (masked, blended) = remaining.split_at(self.masked.len());
        self.grouping.prepare(&self.canonical_pairs);
        self.opaque.finish_staged(&mut self.grouping, opaque);
        self.masked.finish_staged(&mut self.grouping, masked);
        self.blended
            .sort_unstable_by(|a, b| b.distance_squared.total_cmp(&a.distance_squared));
        blended.write_iter(
            self.blended
                .iter()
                .map(|draw| (draw.item.index as u32).to_ne_bytes()),
        );

        let mut first = 0;
        let mut rest = shadow;
        for layer in &mut self.shadow_layers {
            let (opaque, tail) = rest.split_at(layer.opaque.len());
            let (masked, tail) = tail.split_at(layer.masked.len());
            layer.first_instance = first;
            first += layer.opaque.len() + layer.masked.len();
            layer.opaque.finish_staged(&mut self.grouping, opaque);
            layer.masked.finish_staged(&mut self.grouping, masked);
            rest = tail;
        }
        debug_assert!(rest.is_empty());
        StageFillTimings {
            packing,
            sorting: sorting_start.elapsed(),
        }
    }

    pub(crate) fn sample(&self, camera_batches: usize, shadow_batches: usize) -> PackingSample {
        let [objects, camera_instances, shadow_instances] = self.counts();
        PackingSample {
            prepare_calls: self.prepares,
            objects,
            camera_instances,
            shadow_instances,
            camera_batches,
            shadow_batches,
            object_bytes: objects * size_of::<ObjectData>(),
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
    pub fn staged() -> Self {
        Self {
            packing: FramePacking::staged(),
            metadata: Vec::new(),
        }
    }

    pub fn frame(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        eye: Vec3,
    ) -> Result<PackingSample, RenderError> {
        self.frame_with_palettes(assets, candidates, eye, &[])
    }

    pub fn frame_with_palettes(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        eye: Vec3,
        palettes: &[&[Mat4]],
    ) -> Result<PackingSample, RenderError> {
        self.plan(assets, candidates, eye, palettes)?;
        self.packing.finish();
        Ok(self.sample())
    }

    pub fn joints(&self) -> &[Mat4] {
        &self.packing.joints
    }

    pub fn upload_frame(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        queue: &wgpu::Queue,
        buffers: [&wgpu::Buffer; 3],
        parallel: bool,
    ) -> Result<PackingSample, RenderError> {
        self.plan(assets, candidates, Vec3::ZERO, &[])?;
        if self.packing.uses_staging() {
            self.packing
                .upload_staged(queue, buffers, |id| candidates[id].model, parallel)?;
        } else {
            self.packing.finish();
            self.packing.upload_buffered(queue, buffers);
        }
        Ok(self.sample())
    }

    /// Exercise the exact planner/filler without counting allocations inside
    /// wgpu's backend (both native queue writes allocate transient staging).
    pub fn stage_frame_into(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        targets: [&mut [u8]; 3],
        parallel: bool,
    ) -> Result<PackingSample, RenderError> {
        self.stage_frame_with_palettes_into(assets, candidates, &[], targets, parallel)
    }

    pub fn stage_frame_with_palettes_into(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        palettes: &[&[Mat4]],
        targets: [&mut [u8]; 3],
        parallel: bool,
    ) -> Result<PackingSample, RenderError> {
        self.plan(assets, candidates, Vec3::ZERO, palettes)?;
        let [rows, camera, shadow] = self.packing.counts();
        let [dst_objects, dst_camera, dst_shadow] = targets;
        self.packing.write_staged(
            [
                WriteOnly::from_mut(&mut dst_objects[..rows * size_of::<ObjectData>()]),
                WriteOnly::from_mut(&mut dst_camera[..camera * size_of::<u32>()]),
                WriteOnly::from_mut(&mut dst_shadow[..shadow * size_of::<u32>()]),
            ],
            |id| candidates[id].model,
            parallel,
        );
        Ok(self.sample())
    }

    pub fn object_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.packing.objects)
    }

    fn plan(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        eye: Vec3,
        palettes: &[&[Mat4]],
    ) -> Result<(), RenderError> {
        debug_assert!(palettes.is_empty() || palettes.len() == candidates.len());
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
                    || world_center.distance_squared(eye),
                    palettes.get(index).copied().unwrap_or(&[]),
                    prepare,
                )?;
            }
        }
        for (index, candidate) in candidates.iter().enumerate() {
            if candidate.shadow_visible {
                self.packing.add_shadow(
                    index,
                    candidate.model,
                    self.metadata[index].0,
                    1,
                    palettes.get(index).copied().unwrap_or(&[]),
                    prepare,
                )?;
            }
        }
        Ok(())
    }

    fn sample(&self) -> PackingSample {
        let camera_batches = self.packing.opaque.ranges.len()
            + self.packing.masked.ranges.len()
            + self.packing.blended.len();
        let shadow_batches = self
            .packing
            .shadow_layers
            .iter()
            .map(|layer| layer.opaque.ranges.len() + layer.masked.ranges.len())
            .sum();
        self.packing.sample(camera_batches, shadow_batches)
    }

    pub fn model_at(&self, id: u32) -> Option<Mat4> {
        self.packing
            .objects
            .get(id as usize)
            .map(ObjectData::model_matrix)
    }

    pub fn camera_ids(&self) -> &[u32] {
        &self.packing.camera_ids
    }

    pub fn shadow_ids(&self) -> &[u32] {
        &self.packing.shadow_ids
    }
}

/// Compare the old in-place draw-item sort against the real stable counting
/// path with identical, prepacked two-material inputs. Each path emits the
/// same logical ranges and ID stream; equality checks are outside timing.
pub struct PackingSortFixture {
    canonical_pairs: [RawPair; 2],
    baseline_input: Vec<DrawItem>,
    baseline: Vec<DrawItem>,
    baseline_ranges: Vec<(DrawKey, Range<u32>)>,
    counting: DrawList,
    grouping: DrawGrouping,
    ids: Vec<u32>,
}

impl PackingSortFixture {
    pub fn new(
        mesh: Handle<MeshData>,
        materials: [Handle<MaterialData>; 2],
        count: u32,
        material_run: std::num::NonZeroU32,
    ) -> Self {
        let canonical_pairs = materials.map(|material| RawPair { mesh, material });
        let mut counting = DrawList::default();
        let baseline_input: Vec<_> = (0..count)
            .map(|object_id| {
                let pair = (object_id / material_run) % canonical_pairs.len() as u32;
                counting.push(IndexedDraw::new(pair, object_id, false));
                DrawItem {
                    key: canonical_pairs[pair as usize].draw_key(false),
                    index: object_id as usize,
                }
            })
            .collect();
        let baseline = baseline_input.clone();
        Self {
            canonical_pairs,
            baseline_input,
            baseline,
            baseline_ranges: Vec::new(),
            counting,
            grouping: DrawGrouping::default(),
            ids: Vec::new(),
        }
    }

    pub fn reset_comparison_input(&mut self) {
        self.baseline.copy_from_slice(&self.baseline_input);
    }

    pub fn sort_comparison(&mut self) {
        batch::sort(&mut self.baseline);
        self.ids.clear();
        self.ids
            .extend(self.baseline.iter().map(|item| item.index as u32));
        self.baseline_ranges.clear();
        self.baseline_ranges.extend(batch::runs(&self.baseline, 0));
    }

    pub fn sort_counting(&mut self) {
        self.ids.clear();
        self.grouping.prepare(&self.canonical_pairs);
        self.counting.finish(&mut self.grouping, &mut self.ids);
    }

    pub fn check_same_groups(&mut self) -> bool {
        self.reset_comparison_input();
        self.sort_comparison();
        let baseline = self.ids.clone();
        self.sort_counting();
        self.baseline_ranges
            .iter()
            .cloned()
            .eq(self.counting.runs(0))
            && self.baseline_ranges.iter().all(|(_, range)| {
                let range = range.start as usize..range.end as usize;
                let mut sorted = baseline[range.clone()].to_vec();
                sorted.sort_unstable();
                self.ids[range] == sorted
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cascade_mask_reuses_one_object_and_preparation_across_layers() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let raw = RawPair {
            mesh: assets.mesh_handle(&"builtin://cube".parse()?)?,
            material: assets.material_handle(&"builtin://default_material".parse()?)?,
        };
        let models = [Mat4::IDENTITY, Mat4::from_translation(Vec3::X)];
        for mut packing in [FramePacking::default(), FramePacking::staged()] {
            packing.register_candidate(&assets, raw);
            packing.register_candidate(&assets, raw);
            let mut prepares = 0;
            let mut prepare = |raw| {
                prepares += 1;
                Ok(raw)
            };
            packing.add_camera(0, models[0], false, || 0.0, &[], &mut prepare)?;
            packing.add_shadow(0, models[0], false, 0b1001, &[], &mut prepare)?;
            packing.add_shadow(1, models[1], false, 0b0100, &[], &mut prepare)?;

            if packing.uses_staging() {
                let mut objects = [0_u8; 2 * size_of::<ObjectData>()];
                let mut camera = [0_u8; size_of::<u32>()];
                let mut shadow = [0_u8; 3 * size_of::<u32>()];
                packing.write_staged(
                    [
                        WriteOnly::from_mut(&mut objects[..]),
                        WriteOnly::from_mut(&mut camera[..]),
                        WriteOnly::from_mut(&mut shadow[..]),
                    ],
                    |id| models[id],
                    true,
                );
                assert_eq!(camera, 0_u32.to_ne_bytes());
                assert_eq!(&shadow, bytemuck::bytes_of(&[0_u32, 1, 0]));
            } else {
                packing.finish();
                assert_eq!(packing.objects.len(), 2);
                assert_eq!(packing.camera_ids, [0]);
                assert_eq!(packing.shadow_ids, [0, 1, 0]);
            }
            assert_eq!(prepares, 1);
            assert_eq!(packing.counts(), [2, 1, 3]);
            assert_eq!(packing.unique_shadow_casters, 2);
            assert_eq!(packing.shadow_map_mask(), 0b1101);
            assert_eq!(
                packing
                    .shadow_layers
                    .each_ref()
                    .map(|layer| layer.first_instance),
                [0, 1, 1, 2]
            );
        }
        Ok(())
    }

    #[test]
    fn canonical_fallback_aliases_group_stably_and_keep_mirrored_draws_separate()
    -> anyhow::Result<()> {
        let mut assets = AssetServer::new()?;
        let stale = [
            assets.add_material("stale/old.material".parse()?, MaterialData::default())?,
            assets.add_material("stale/another.material".parse()?, MaterialData::default())?,
        ];
        assets.clear_non_builtin();
        let masked = assets.add_material(
            "test/mask.material".parse()?,
            MaterialData {
                alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
                ..Default::default()
            },
        )?;
        let mesh = assets.missing_mesh();
        let default = assets.material_handle(&"builtin://default_material".parse()?)?;
        let all = [
            (stale[1], false),
            (masked, true),
            (default, false),
            (stale[0], true),
            (stale[0], false),
            (masked, true),
            (assets.missing_material(), true),
            (stale[1], false),
            (assets.missing_material(), false),
            (stale[1], true),
        ];
        let mut frame = FramePacking::default();
        let mut resolutions = 0;
        let mut prepare = |raw: RawPair| {
            resolutions += 1;
            Ok(RawPair {
                mesh: raw.mesh,
                material: if assets.material(raw.material).is_some() {
                    raw.material
                } else {
                    assets.missing_material()
                },
            })
        };
        for (material, _) in all {
            frame.register_candidate(&assets, RawPair { mesh, material });
        }
        for (i, (_, mirrored)) in all.into_iter().enumerate() {
            let x = if mirrored { -1.0 } else { 1.0 };
            let model = Mat4::from_scale(Vec3::new(x, 1.0, 1.0));
            frame.add_camera(i, model, mirrored, || 0.0, &[], &mut prepare)?;
            frame.add_shadow(i, model, mirrored, 0b0101, &[], &mut prepare)?;
        }
        frame.finish();
        assert_eq!(
            resolutions, 5,
            "preparation runs once per distinct raw handle pair"
        );
        assert_eq!(frame.canonical_pairs.len(), 3);
        let expected_groups: &[(DrawKey, &[u32])] = &[
            (
                RawPair {
                    mesh,
                    material: default,
                }
                .draw_key(false),
                &[2],
            ),
            (
                RawPair {
                    mesh,
                    material: assets.missing_material(),
                }
                .draw_key(false),
                &[0, 4, 7, 8],
            ),
            (
                RawPair {
                    mesh,
                    material: assets.missing_material(),
                }
                .draw_key(true),
                &[3, 6, 9],
            ),
            (
                RawPair {
                    mesh,
                    material: masked,
                }
                .draw_key(true),
                &[1, 5],
            ),
        ];
        let assert_stream = |opaque: &DrawList, mask: &DrawList, start: u32, ids: &[u32]| {
            let groups: Vec<_> = opaque
                .runs(start)
                .chain(mask.runs(start + opaque.len() as u32))
                .map(|(key, range)| (key, &ids[range.start as usize..range.end as usize]))
                .collect();
            assert_eq!(groups, expected_groups);
        };
        assert_stream(&frame.opaque, &frame.masked, 0, &frame.camera_ids);
        for layer in [0, 2].map(|i| &frame.shadow_layers[i]) {
            assert_stream(
                &layer.opaque,
                &layer.masked,
                layer.first_instance as u32,
                &frame.shadow_ids,
            );
        }
        assert_eq!(frame.shadow_map_mask(), 0b0101);
        assert_eq!(frame.unique_shadow_casters, all.len());
        Ok(())
    }
}
