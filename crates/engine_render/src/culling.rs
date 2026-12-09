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
        self.items.clear();
        if !parallel || candidates.len() <= CHUNK_SIZE {
            append_visible(candidates, 0, frustum, &mut self.items);
            return;
        }

        let count = candidates.len().div_ceil(CHUNK_SIZE);
        if count > self.chunks.len() {
            self.chunks.resize_with(count, Vec::new);
        }
        let chunks = &mut self.chunks[..count];
        chunks
            .par_iter_mut()
            .zip(candidates.par_chunks(CHUNK_SIZE))
            .enumerate()
            .for_each(|(index, (buffer, chunk))| {
                buffer.clear();
                append_visible(chunk, index * CHUNK_SIZE, frustum, buffer);
            });
        // Concatenate in candidate order regardless of Rayon scheduling. Both
        // the output and the per-chunk high-water capacities survive the frame.
        for chunk in chunks {
            self.items.extend_from_slice(chunk);
        }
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
}
