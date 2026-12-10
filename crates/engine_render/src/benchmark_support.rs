//! Fixture for the CPU-only culling and exact-key batch grouping benchmarks.
//!
//! This calls the renderer's actual cull, sort and contiguous-run functions.
//! Synthetic candidates are already collected and resident: there is no scene
//! traversal, mesh upload, instance-matrix packing, GPU, or window setup here.

use engine_assets::{AssetError, AssetServer, AssetStorage, MaterialData};
use engine_core::{Aabb, Frustum};
use engine_scene::{MeshComponent, Scene, SceneError, Transform, Uuid};
use glam::{Mat4, Quat, Vec3};

use crate::{
    batch::{self, DrawItem, DrawKey},
    candidates::CandidateBuffer,
    culling::{CullCandidate, ShadowVisibility, Visibility, WorldBounds},
    frame_packing::FramePacking,
};

#[derive(Debug, thiserror::Error)]
pub enum CullingFixtureError {
    #[error("benchmark candidate count must fit instance indices")]
    Count,
    #[error("benchmark camera or light has invalid frustum")]
    Frustum,
    #[error(transparent)]
    Asset(#[from] AssetError),
    #[error(transparent)]
    Scene(#[from] SceneError),
}

/// Headless driver of the live CPU candidate collector. Like the stress
/// runtime it has one mesh, two interleaved materials and parented instances.
pub struct CandidateCollectionFixture {
    scene: Scene,
    assets: AssetServer,
    candidates: CandidateBuffer,
    packing: FramePacking,
}

impl CandidateCollectionFixture {
    pub fn new(count: usize) -> Result<Self, CullingFixtureError> {
        if u32::try_from(count).is_err() {
            return Err(CullingFixtureError::Count);
        }
        let assets = AssetServer::new()?;
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let materials = [
            assets.material_handle(&"builtin://default_material".parse()?)?,
            assets.missing_material(),
        ];
        let mut scene = Scene::new();
        let root = scene.spawn_with_uuid(Uuid::from_u128(1))?;
        for block in 0..count.div_ceil(128) {
            let parent = scene.spawn_with_uuid(Uuid::from_u128((count + block + 2) as u128))?;
            scene.set_parent(parent, Some(root))?;
            for i in block * 128..((block + 1) * 128).min(count) {
                let entity = scene.spawn_with_uuid(Uuid::from_u128((i + 2) as u128))?;
                scene.set_parent(entity, Some(parent))?;
                scene.set_mesh(entity, MeshComponent::new(mesh, materials[i % 2]))?;
                scene.set_transform(
                    entity,
                    Transform {
                        position: Vec3::new((i % 300) as f32, (i % 8) as f32, (i / 300) as f32),
                        scale: Vec3::new(0.6, 0.5, 0.6),
                        ..Default::default()
                    },
                )?;
            }
        }
        scene.propagate_transforms();
        Ok(Self {
            scene,
            assets,
            candidates: CandidateBuffer::default(),
            packing: FramePacking::default(),
        })
    }

    pub fn frame(&mut self, parallel: bool) -> usize {
        self.candidates
            .collect(&self.scene, &self.assets, parallel, &mut self.packing);
        std::hint::black_box((
            &self.candidates.items,
            &self.candidates.picking_meta,
            &self.packing,
        ));
        self.candidates.items.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CullingSample {
    pub visible: usize,
    pub batches: usize,
    pub instances_in_batches: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBoundsSample {
    pub scene: Option<Aabb>,
    pub visible: usize,
    pub shadow_casters: usize,
}

pub struct CullingFixture {
    candidates: Vec<CullCandidate>,
    frustum: Frustum,
    world_bounds: WorldBounds,
    visibility: Visibility,
    draws: Vec<DrawItem>,
    shadow_frusta: [Frustum; 4],
    wide_shadow_frusta: [Frustum; 4],
    shadow_visibility: ShadowVisibility,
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
        let shadow_frusta = [
            (56.0, 36.0, 0.1, 90.0),
            (110.0, 70.0, 35.0, 175.0),
            (205.0, 170.0, 90.0, 300.0),
            (350.0, 220.0, 170.0, 420.0),
        ]
        .map(|(x, y, near, far)| {
            Frustum::from_view_projection(Mat4::orthographic_rh(-x, x, -y, y, near, far))
        });
        let [Some(a), Some(b), Some(c), Some(d)] = shadow_frusta else {
            return Err(CullingFixtureError::Frustum);
        };
        let wide = Frustum::from_view_projection(Mat4::orthographic_rh(
            -1000.0, 1000.0, -1000.0, 1000.0, 0.1, 500.0,
        ))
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
            world_bounds: WorldBounds::default(),
            visibility: Visibility::default(),
            draws: Vec::new(),
            shadow_frusta: [a, b, c, d],
            wide_shadow_frusta: [wide; 4],
            shadow_visibility: ShadowVisibility::default(),
        })
    }

    pub fn frame(&mut self, parallel: bool) -> CullingSample {
        self.world_bounds.prepare(&self.candidates, parallel);
        self.visibility
            .cull(self.world_bounds.as_slice(), Some(&self.frustum), parallel);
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

    /// One actual renderer cull of four overlapping light volumes. Returns the
    /// number of distinct accepted candidates and the count per cascade. The
    /// `wide` fixture makes all candidates visible in all four volumes.
    pub fn shadow_frame(&mut self, parallel: bool, wide: bool) -> (usize, [usize; 4]) {
        let frusta = if wide {
            &self.wide_shadow_frusta
        } else {
            &self.shadow_frusta
        };
        self.world_bounds.prepare(&self.candidates, parallel);
        self.shadow_visibility
            .cull(self.world_bounds.as_slice(), frusta, parallel);
        let mut per_cascade = [0; 4];
        for item in &self.shadow_visibility.items {
            for (cascade, count) in per_cascade.iter_mut().enumerate() {
                *count += usize::from(item.mask & (1 << cascade) != 0);
            }
        }
        (self.shadow_visibility.items.len(), per_cascade)
    }

    /// Camera and four-cascade culling plus the scene bounds reduction.
    /// `cached = false` models 12b: serial scene-extents pass and separate
    /// world transforms in each culler. Both paths share culling storage.
    pub fn bounds_frame(&mut self, parallel: bool, cached: bool) -> WorldBoundsSample {
        let scene = if cached {
            let scene = self.world_bounds.prepare(&self.candidates, parallel);
            let bounds = self.world_bounds.as_slice();
            self.visibility.cull(bounds, Some(&self.frustum), parallel);
            self.shadow_visibility
                .cull(bounds, &self.shadow_frusta, parallel);
            scene
        } else {
            self.visibility
                .cull_on_demand(&self.candidates, Some(&self.frustum), parallel);
            let scene = uncached_scene_bounds(&self.candidates);
            self.shadow_visibility
                .cull_on_demand(&self.candidates, &self.shadow_frusta, parallel);
            scene
        };
        // Avoid measuring a fourth traversal for a checksum. Keep both ordered
        // lists observable even in builds with whole-program optimization.
        std::hint::black_box((&self.visibility.items, &self.shadow_visibility.items));
        WorldBoundsSample {
            scene,
            visible: self.visibility.items.len(),
            shadow_casters: self.shadow_visibility.items.len(),
        }
    }
}

fn uncached_scene_bounds(candidates: &[CullCandidate]) -> Option<Aabb> {
    let mut bounds = candidates
        .iter()
        .filter_map(|item| item.local_bounds.transformed(item.model));
    let first = bounds.next()?;
    let (min, max) = bounds.fold((first.min(), first.max()), |(min, max), aabb| {
        (min.min(aabb.min()), max.max(aabb.max()))
    });
    Aabb::new(min, max)
}
