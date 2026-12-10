//! Reusable bounds and visibility storage populated from collected candidates.

use engine_core::{Aabb, Frustum};
use glam::{Mat4, Vec3};
use rayon::prelude::*;

use crate::{RenderError, batch::DrawKey};

/// Register the actual calling render thread as Rayon worker zero before any
/// Rayon work. Frames can then split work without injecting an external job
/// into the allocating global queue. Honors Rayon worker-count configuration.
///
/// This configures the global pool once; an already configured pool is left
/// unchanged and returned as an error. Serial culling remains available.
pub fn initialize_culling_workers() -> Result<(), RenderError> {
    rayon::ThreadPoolBuilder::new()
        .use_current_thread()
        .build_global()?;
    Ok(())
}

const CHUNK_SIZE: usize = 256;
const MAX_SHADOW_CASCADES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CullCandidate {
    pub(crate) key: DrawKey,
    pub(crate) model: Mat4,
    pub(crate) local_bounds: Aabb,
}

#[derive(Default)]
pub(crate) struct WorldBounds {
    items: Vec<Option<Aabb>>,
}

impl WorldBounds {
    /// Transforms each uncropped candidate once. This includes off-camera
    /// casters both in the indexed cache and in the scene bounds used for
    /// fitting the light's depth range.
    pub(crate) fn prepare(&mut self, candidates: &[CullCandidate], parallel: bool) -> Option<Aabb> {
        self.items.resize(candidates.len(), None);
        let (min, max) = if parallel && candidates.len() > CHUNK_SIZE {
            self.items
                .par_chunks_mut(CHUNK_SIZE)
                .zip(candidates.par_chunks(CHUNK_SIZE))
                .map(|(items, chunk)| fill_world_bounds(items, chunk))
                .reduce(empty_extrema, |(min, max), (chunk_min, chunk_max)| {
                    (min.min(chunk_min), max.max(chunk_max))
                })
        } else {
            fill_world_bounds(&mut self.items, candidates)
        };
        Aabb::new(min, max)
    }

    pub(crate) fn as_slice(&self) -> &[Option<Aabb>] {
        &self.items
    }
}

fn empty_extrema() -> (Vec3, Vec3) {
    (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))
}

fn fill_world_bounds(output: &mut [Option<Aabb>], candidates: &[CullCandidate]) -> (Vec3, Vec3) {
    let (mut min, mut max) = empty_extrema();
    for (slot, candidate) in output.iter_mut().zip(candidates) {
        *slot = candidate.local_bounds.transformed(candidate.model);
        if let Some(bounds) = *slot {
            min = min.min(bounds.min());
            max = max.max(bounds.max());
        }
    }
    (min, max)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VisibleItem {
    pub(crate) candidate: usize,
    pub(crate) world_bounds: Aabb,
}

#[derive(Default)]
pub(crate) struct Visibility {
    pub(crate) items: Vec<VisibleItem>,
    chunks: Vec<Vec<VisibleItem>>,
}

impl Visibility {
    pub(crate) fn cull(
        &mut self,
        world_bounds: &[Option<Aabb>],
        frustum: Option<&Frustum>,
        parallel: bool,
    ) {
        self.cull_with(world_bounds, frustum, parallel, |bounds| *bounds);
    }

    /// Phase 12b reference path for the CPU-only benchmark.
    pub(crate) fn cull_on_demand(
        &mut self,
        candidates: &[CullCandidate],
        frustum: Option<&Frustum>,
        parallel: bool,
    ) {
        self.cull_with(candidates, frustum, parallel, |candidate| {
            candidate.local_bounds.transformed(candidate.model)
        });
    }

    fn cull_with<I: Sync>(
        &mut self,
        candidates: &[I],
        frustum: Option<&Frustum>,
        parallel: bool,
        bounds_of: impl Fn(&I) -> Option<Aabb> + Sync,
    ) {
        cull_chunks(
            candidates,
            parallel,
            &mut self.items,
            &mut self.chunks,
            |chunk, offset, output| {
                for (index, item) in chunk.iter().enumerate() {
                    if let Some(world_bounds) = bounds_of(item)
                        && frustum.is_none_or(|frustum| frustum.intersects_aabb(world_bounds))
                    {
                        output.push(VisibleItem {
                            candidate: offset + index,
                            world_bounds,
                        });
                    }
                }
            },
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShadowVisibleItem {
    pub(crate) candidate: usize,
    /// Bit i is set when this candidate intersects light frustum i.
    pub(crate) mask: u8,
}

#[derive(Default)]
pub(crate) struct ShadowVisibility {
    pub(crate) items: Vec<ShadowVisibleItem>,
    chunks: Vec<Vec<ShadowVisibleItem>>,
}

impl ShadowVisibility {
    pub(crate) fn cull(
        &mut self,
        world_bounds: &[Option<Aabb>],
        frusta: &[Frustum],
        parallel: bool,
    ) {
        self.cull_with(world_bounds, frusta, parallel, |bounds| *bounds);
    }

    /// Phase 12b reference path for the CPU-only benchmark.
    pub(crate) fn cull_on_demand(
        &mut self,
        candidates: &[CullCandidate],
        frusta: &[Frustum],
        parallel: bool,
    ) {
        self.cull_with(candidates, frusta, parallel, |candidate| {
            candidate.local_bounds.transformed(candidate.model)
        });
    }

    fn cull_with<I: Sync>(
        &mut self,
        candidates: &[I],
        frusta: &[Frustum],
        parallel: bool,
        bounds_of: impl Fn(&I) -> Option<Aabb> + Sync,
    ) {
        debug_assert!(
            frusta.len() <= MAX_SHADOW_CASCADES,
            "the shadow pass supports at most four active cascades"
        );
        self.items.clear();
        if frusta.is_empty() || candidates.is_empty() {
            return;
        }

        // A camera move can change cascade density without changing the scene.
        // Reserve once for candidate high-water, not first-frame visibility.
        self.items.reserve(candidates.len());
        cull_chunks(
            candidates,
            parallel,
            &mut self.items,
            &mut self.chunks,
            |chunk, offset, output| {
                output.reserve(chunk.len());
                for (index, item) in chunk.iter().enumerate() {
                    let Some(world_bounds) = bounds_of(item) else {
                        continue;
                    };
                    let mut mask = 0;
                    for (cascade, frustum) in frusta.iter().enumerate() {
                        mask |= u8::from(frustum.intersects_aabb(world_bounds)) << cascade;
                    }
                    if mask != 0 {
                        output.push(ShadowVisibleItem {
                            candidate: offset + index,
                            mask,
                        });
                    }
                }
            },
        );
    }
}

fn cull_chunks<I: Sync, T: Copy + Send>(
    candidates: &[I],
    parallel: bool,
    items: &mut Vec<T>,
    chunks: &mut Vec<Vec<T>>,
    append: impl Fn(&[I], usize, &mut Vec<T>) + Sync,
) {
    items.clear();
    if !parallel || candidates.len() <= CHUNK_SIZE {
        append(candidates, 0, items);
        return;
    }

    let count = candidates.len().div_ceil(CHUNK_SIZE);
    if count > chunks.len() {
        chunks.resize_with(count, Vec::new);
    }
    let chunks = &mut chunks[..count];
    chunks
        .par_iter_mut()
        .zip(candidates.par_chunks(CHUNK_SIZE))
        .enumerate()
        .for_each(|(index, (buffer, chunk))| {
            buffer.clear();
            append(chunk, index * CHUNK_SIZE, buffer);
        });
    // Concatenate in candidate order regardless of Rayon scheduling. Both
    // the output and the per-chunk high-water capacities survive the frame.
    for chunk in chunks {
        items.extend_from_slice(chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::AssetServer;
    use glam::{Quat, Vec3};

    #[test]
    fn world_bounds_replaces_stale_boxes_and_accepts_empty_frames() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let local_bounds = Aabb::new(-Vec3::ONE, Vec3::ONE).expect("the fixture has finite bounds");
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(-2.0, 1.5, 3.0),
            Quat::from_rotation_x(0.2),
            Vec3::new(17.0, -11.0, 23.0),
        );
        let valid = CullCandidate {
            key: DrawKey::new(assets.missing_mesh(), assets.missing_material(), model),
            model,
            local_bounds,
        };
        let mut bounds = WorldBounds::default();
        let expected = local_bounds.transformed(model);
        assert_eq!(bounds.prepare(&[valid; CHUNK_SIZE + 1], true), expected);
        assert!(bounds.as_slice().iter().all(|&item| item == expected));

        let invalid = CullCandidate {
            model: Mat4::ZERO,
            ..valid
        };
        assert_eq!(bounds.prepare(&[invalid; CHUNK_SIZE + 1], true), None);
        assert!(bounds.as_slice().iter().all(Option::is_none));
        assert_eq!(bounds.prepare(&[], true), None);
        assert!(bounds.as_slice().is_empty());
        Ok(())
    }

    #[test]
    fn rayon_and_serial_visibility_match_on_1000_candidates_and_reuse_storage() -> anyhow::Result<()>
    {
        let assets = AssetServer::new()?;
        let key = DrawKey::new(
            assets.missing_mesh(),
            assets.missing_material(),
            Mat4::IDENTITY,
        );
        let bounds =
            Aabb::new(Vec3::splat(-0.5), Vec3::splat(0.5)).expect("a unit cube has valid bounds");
        let vp = Mat4::perspective_rh(1.0, 1.4, 0.1, 60.0);
        let frustum =
            Frustum::from_view_projection(vp).expect("fixture has a nonsingular wgpu projection");
        let mut rng = 0x5012_ece7u32;
        let mut sample = || {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (rng >> 8) as f32 / ((1 << 24) as f32)
        };
        let candidates: Vec<_> = (0..1000)
            .map(|_| CullCandidate {
                key,
                local_bounds: bounds,
                model: Mat4::from_scale_rotation_translation(
                    Vec3::new(sample() + 0.5, sample() + 0.5, sample() + 0.5),
                    Quat::from_rotation_y(sample() * 5.0),
                    Vec3::new(
                        (sample() - 0.5) * 150.0,
                        (sample() - 0.5) * 70.0,
                        -sample() * 70.0,
                    ),
                ),
            })
            .collect();
        let mut serial = Visibility::default();
        let mut parallel = Visibility::default();
        let mut serial_bounds = WorldBounds::default();
        let mut parallel_bounds = WorldBounds::default();
        assert_eq!(
            serial_bounds.prepare(&candidates, false),
            parallel_bounds.prepare(&candidates, true)
        );
        assert_eq!(serial_bounds.as_slice(), parallel_bounds.as_slice());
        serial.cull(serial_bounds.as_slice(), Some(&frustum), false);
        parallel.cull(parallel_bounds.as_slice(), Some(&frustum), true);
        assert!(!serial.items.is_empty() && serial.items.len() < candidates.len());
        assert_eq!(serial.items, parallel.items);
        let capacities: Vec<_> = parallel.chunks.iter().map(Vec::capacity).collect();
        let output_capacity = parallel.items.capacity();
        let bounds_capacity = parallel_bounds.items.capacity();
        parallel_bounds.prepare(&candidates[..33], true);
        parallel.cull(parallel_bounds.as_slice(), Some(&frustum), true);
        parallel_bounds.prepare(&candidates, true);
        parallel.cull(parallel_bounds.as_slice(), Some(&frustum), true);
        assert_eq!(parallel.items, serial.items);
        assert_eq!(parallel_bounds.items.capacity(), bounds_capacity);
        assert_eq!(parallel.items.capacity(), output_capacity);
        assert_eq!(
            parallel
                .chunks
                .iter()
                .map(Vec::capacity)
                .collect::<Vec<_>>(),
            capacities
        );
        Ok(())
    }

    #[test]
    fn shadow_masks_match_overlapping_frusta_in_both_paths_and_skip_outside() -> anyhow::Result<()>
    {
        let assets = AssetServer::new()?;
        let key = DrawKey::new(
            assets.missing_mesh(),
            assets.missing_material(),
            Mat4::IDENTITY,
        );
        let local_bounds = Aabb::new(Vec3::splat(-0.1), Vec3::splat(0.1))
            .expect("a centered fixture box has valid bounds");
        let frusta = [(-2.0, 1.0), (-1.0, 2.0), (3.0, 5.0), (6.0, 9.0)].map(|(left, right)| {
            Frustum::from_view_projection(Mat4::orthographic_rh(left, right, -1.0, 1.0, 0.1, 10.0))
                .expect("the fixture light volume is a valid frustum")
        });
        let cases = [
            (0.0, 0b0011),
            (-1.75, 0b0001),
            (1.75, 0b0010),
            (4.0, 0b0100),
            (7.0, 0b1000),
            (10.0, 0),
            (f32::NAN, 0),
        ];
        let samples = cases.iter().cycle().take(1027);
        let candidates: Vec<_> = samples
            .clone()
            .map(|&(x, _)| CullCandidate {
                key,
                model: Mat4::from_translation(Vec3::new(x, 0.0, -2.0)),
                local_bounds,
            })
            .collect();
        let expected: Vec<_> = samples
            .enumerate()
            .filter_map(|(candidate, &(_, mask))| {
                (mask != 0).then_some(ShadowVisibleItem { candidate, mask })
            })
            .collect();

        let mut bounds = WorldBounds::default();
        let scene = bounds
            .prepare(&candidates, true)
            .expect("the fixture contains valid boxes");
        let bounds = bounds.as_slice();
        // The 10 m candidate is outside all culling volumes but still
        // contributes to the conservative scene bounds; NaNs never do.
        assert_eq!(scene.max().x, 10.1);
        assert!(bounds[6].is_none());
        let mut serial = ShadowVisibility::default();
        serial.cull(bounds, &frusta, false);
        assert_eq!(serial.items, expected);
        let mut parallel = ShadowVisibility::default();
        parallel.cull(bounds, &frusta, true);
        assert_eq!(parallel.items, serial.items);
        let output_capacity = parallel.items.capacity();
        let capacities: Vec<_> = parallel.chunks.iter().map(Vec::capacity).collect();

        parallel.cull(bounds, &frusta[..1], true);
        assert_eq!(
            parallel.items,
            expected
                .iter()
                .filter(|item| item.mask & 1 != 0)
                .map(|item| ShadowVisibleItem {
                    candidate: item.candidate,
                    mask: 1,
                })
                .collect::<Vec<_>>()
        );
        parallel.cull(bounds, &[], true);
        assert!(parallel.items.is_empty());
        let wide =
            Frustum::from_view_projection(Mat4::orthographic_rh(-20.0, 20.0, -1.0, 1.0, 0.1, 10.0))
                .expect("the wide light volume is a valid frustum");
        parallel.cull(bounds, &[wide; 4], true);
        assert!(parallel.items.len() > expected.len());
        assert!(parallel.items.iter().all(|item| item.mask == 0b1111));
        parallel.cull(bounds, &frusta, true);
        assert_eq!(parallel.items, expected);
        assert_eq!(parallel.items.capacity(), output_capacity);
        assert_eq!(
            parallel
                .chunks
                .iter()
                .map(Vec::capacity)
                .collect::<Vec<_>>(),
            capacities,
        );
        Ok(())
    }
}
