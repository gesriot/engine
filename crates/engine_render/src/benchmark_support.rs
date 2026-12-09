//! Fixture for the CPU-only culling and exact-key batch grouping benchmarks.
//!
//! This calls the renderer's actual cull, sort and contiguous-run functions.
//! Synthetic candidates are already collected and resident: there is no scene
//! traversal, mesh upload, instance-matrix packing, GPU, or window setup here.

use engine_assets::{AssetError, AssetServer, AssetStorage, MaterialData};
use engine_core::Frustum;
use glam::{Mat4, Quat, Vec3};

use crate::{
    batch::{self, DrawItem, DrawKey},
    culling::{CullCandidate, Visibility},
};

#[derive(Debug, thiserror::Error)]
pub enum CullingFixtureError {
    #[error("benchmark candidate count must fit instance indices")]
    Count,
    #[error("benchmark camera has invalid frustum")]
    Frustum,
    #[error(transparent)]
    Asset(#[from] AssetError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CullingSample {
    pub visible: usize,
    pub batches: usize,
    pub instances_in_batches: u32,
}

pub struct CullingFixture {
    candidates: Vec<CullCandidate>,
    frustum: Frustum,
    visibility: Visibility,
    draws: Vec<DrawItem>,
}

impl CullingFixture {
    pub fn new(candidate_count: usize) -> Result<Self, CullingFixtureError> {
        if u32::try_from(candidate_count).is_err() {
            return Err(CullingFixtureError::Count);
        }
        let assets = AssetServer::new()?;
        let meshes = [
            assets.mesh_handle(&"builtin://cube".parse()?)?,
            assets.mesh_handle(&"builtin://sphere".parse()?)?,
            assets.mesh_handle(&"builtin://plane".parse()?)?,
        ];
        let mesh_bounds = meshes.map(|mesh| {
            assets
                .mesh(mesh)
                .expect("benchmark's built-in fixture mesh is resident")
                .bounds()
        });
        let mut material_storage = AssetStorage::new();
        let materials = (0..8)
            .map(|_| material_storage.insert(MaterialData::default()))
            .collect::<Result<Vec<_>, _>>()?;

        let aspect = 16.0 / 9.0;
        let fov = 60.0_f32.to_radians();
        let frustum = Frustum::from_view_projection(Mat4::perspective_rh(fov, aspect, 0.1, 400.0))
            .ok_or(CullingFixtureError::Frustum)?;
        let tan_y = (fov * 0.5).tan();
        let mut seed = 0x06e6_fe61_u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32) * (1.0 / 16_777_216.0)
        };
        let candidates = (0..candidate_count)
            .map(|i| {
                // A mix of in-view instances and neighboring clusters beyond
                // side/far planes keeps both acceptance and rejection hot.
                let depth = 12.0 + sample() * 408.0;
                let spread = if i % 5 < 3 { 0.98 } else { 2.0 };
                let center = Vec3::new(
                    (sample() * 2.0 - 1.0) * depth * tan_y * aspect * spread,
                    (sample() * 2.0 - 1.0) * depth * tan_y * spread,
                    -depth,
                );
                let scale = Vec3::new(0.6 + sample(), 0.6 + sample(), 0.6 + sample());
                let model = Mat4::from_scale_rotation_translation(
                    scale,
                    Quat::from_rotation_y(sample() * std::f32::consts::TAU),
                    center,
                );
                let mesh = (i / 13) % meshes.len();
                let material = (i / 67) % materials.len();
                CullCandidate {
                    key: DrawKey::new(meshes[mesh], materials[material], model),
                    model,
                    local_bounds: mesh_bounds[mesh],
                }
            })
            .collect();
        Ok(Self {
            candidates,
            frustum,
            visibility: Visibility::default(),
            draws: Vec::new(),
        })
    }

    pub fn frame(&mut self, parallel: bool) -> CullingSample {
        self.visibility
            .cull(&self.candidates, Some(&self.frustum), parallel);
        self.draws.clear();
        self.draws
            .extend(self.visibility.items.iter().map(|visible| DrawItem {
                key: self.candidates[visible.candidate].key,
                index: visible.candidate,
            }));
        batch::sort(&mut self.draws);
        let (batches, instances_in_batches) =
            batch::runs(&self.draws, 0).fold((0, 0), |(batches, instances), (key, range)| {
                // Keep exact handle grouping observable instead of allowing
                // the optimizer to discard the batch traversal.
                std::hint::black_box((key, &range));
                (batches + 1, instances + (range.end - range.start))
            });
        CullingSample {
            visible: self.visibility.items.len(),
            batches,
            instances_in_batches,
        }
    }
}
