//! Reusable candidate/visibility storage. The scene itself is never accessed by workers.

use engine_core::{Aabb, Frustum};
use glam::Mat4;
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

#[derive(Clone, Copy)]
pub(crate) struct CullCandidate {
    pub(crate) key: DrawKey,
    pub(crate) model: Mat4,
    pub(crate) local_bounds: Aabb,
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
        candidates: &[CullCandidate],
        frustum: Option<&Frustum>,
        parallel: bool,
    ) {
        cull_chunks(
            candidates,
            parallel,
            &mut self.items,
            &mut self.chunks,
            |chunk, offset, output| append_visible(chunk, offset, frustum, output),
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
        candidates: &[CullCandidate],
        frusta: &[Frustum],
        parallel: bool,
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
                append_shadow_visible(chunk, offset, frusta, output);
            },
        );
    }
}

fn cull_chunks<T: Copy + Send>(
    candidates: &[CullCandidate],
    parallel: bool,
    items: &mut Vec<T>,
    chunks: &mut Vec<Vec<T>>,
    append: impl Fn(&[CullCandidate], usize, &mut Vec<T>) + Sync,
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

fn append_visible(
    candidates: &[CullCandidate],
    offset: usize,
    frustum: Option<&Frustum>,
    output: &mut Vec<VisibleItem>,
) {
    for (index, candidate) in candidates.iter().enumerate() {
        if let Some(world_bounds) = candidate.local_bounds.transformed(candidate.model)
            && frustum.is_none_or(|frustum| frustum.intersects_aabb(world_bounds))
        {
            output.push(VisibleItem {
                candidate: offset + index,
                world_bounds,
            });
        }
    }
}

fn append_shadow_visible(
    candidates: &[CullCandidate],
    offset: usize,
    frusta: &[Frustum],
    output: &mut Vec<ShadowVisibleItem>,
) {
    for (index, candidate) in candidates.iter().enumerate() {
        let Some(world_bounds) = candidate.local_bounds.transformed(candidate.model) else {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::AssetServer;
    use glam::{Quat, Vec3};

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
        serial.cull(&candidates, Some(&frustum), false);
        parallel.cull(&candidates, Some(&frustum), true);
        assert!(!serial.items.is_empty() && serial.items.len() < candidates.len());
        assert_eq!(serial.items, parallel.items);
        let capacities: Vec<_> = parallel.chunks.iter().map(Vec::capacity).collect();
        let output_capacity = parallel.items.capacity();
        parallel.cull(&candidates[..33], Some(&frustum), true);
        parallel.cull(&candidates, Some(&frustum), true);
        assert_eq!(parallel.items, serial.items);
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

        let mut serial = ShadowVisibility::default();
        serial.cull(&candidates, &frusta, false);
        assert_eq!(serial.items, expected);
        let mut parallel = ShadowVisibility::default();
        parallel.cull(&candidates, &frusta, true);
        assert_eq!(parallel.items, serial.items);
        let output_capacity = parallel.items.capacity();
        let capacities: Vec<_> = parallel.chunks.iter().map(Vec::capacity).collect();

        parallel.cull(&candidates, &frusta[..1], true);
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
        parallel.cull(&candidates, &[], true);
        assert!(parallel.items.is_empty());
        let wide =
            Frustum::from_view_projection(Mat4::orthographic_rh(-20.0, 20.0, -1.0, 1.0, 0.1, 10.0))
                .expect("the wide light volume is a valid frustum");
        parallel.cull(&candidates, &[wide; 4], true);
        assert!(parallel.items.len() > expected.len());
        assert!(parallel.items.iter().all(|item| item.mask == 0b1111));
        parallel.cull(&candidates, &frusta, true);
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
