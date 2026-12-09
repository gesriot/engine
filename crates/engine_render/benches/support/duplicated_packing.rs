//! CPU comparator for the previous per-pass staging layout at 9d39897.
//! The caller supplies the same visibility and CPU-only warm resolver as the
//! shared fixture. Real GPU resource lookup, uploads and frustum tests are
//! excluded; the measured work is metadata, prepare grouping and packing.

use std::hint::black_box;

use engine_assets::{AlphaMode, AssetServer, Handle, MaterialData, MeshData};
use engine_render::{PackingCandidate, PackingSample};
use glam::{Mat3, Mat4, Vec3};

#[repr(C, align(16))]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DuplicatedObject {
    model: [[f32; 4]; 4],
    normal_matrix: [[f32; 4]; 4],
}

fn object_from_model(model: Mat4) -> Option<DuplicatedObject> {
    let basis = Mat3::from_mat4(model);
    let det = basis.determinant();
    if !model.is_finite() || !det.is_finite() || det == 0.0 {
        return None;
    }
    let normal = basis.inverse().transpose();
    if !normal.is_finite() {
        return None;
    }
    Some(DuplicatedObject {
        model: model.to_cols_array_2d(),
        normal_matrix: Mat4::from_mat3(normal).to_cols_array_2d(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DrawKey {
    mesh: Handle<MeshData>,
    material: Handle<MaterialData>,
    mirrored: bool,
}

#[derive(Clone, Copy)]
struct Draw {
    key: DrawKey,
    index: usize,
}

#[derive(Default)]
pub(super) struct DuplicatedPacking {
    metadata: Vec<(bool, f32)>,
    staged: Vec<DuplicatedObject>,
    objects: Vec<DuplicatedObject>,
    opaque: Vec<Draw>,
    masked: Vec<Draw>,
    blended: Vec<(Draw, f32)>,
}

impl DuplicatedPacking {
    pub(super) fn frame(
        &mut self,
        assets: &AssetServer,
        candidates: &[PackingCandidate],
        eye: Vec3,
    ) -> PackingSample {
        self.metadata.clear();
        let missing_mesh = assets
            .mesh(assets.missing_mesh())
            .expect("the built-in placeholder remains resident");
        self.metadata.extend(candidates.iter().map(|candidate| {
            let bounds = assets.mesh(candidate.mesh).unwrap_or(missing_mesh).bounds();
            let center = candidate.model.transform_point3(bounds.center());
            (
                Mat3::from_mat4(candidate.model).determinant() < 0.0,
                center.distance_squared(eye),
            )
        }));

        self.staged.clear();
        self.objects.clear();
        self.opaque.clear();
        self.masked.clear();
        self.blended.clear();
        let mut prepare_calls = 0;
        for (candidate, &(mirrored, distance_squared)) in candidates.iter().zip(&self.metadata) {
            if !candidate.camera_visible {
                continue;
            }
            let Some(object) = object_from_model(candidate.model) else {
                continue;
            };
            let (key, mode) = prepare(assets, candidate, mirrored);
            prepare_calls += 1;
            let item = Draw {
                key,
                index: self.staged.len(),
            };
            self.staged.push(object);
            match mode {
                AlphaMode::Opaque => self.opaque.push(item),
                AlphaMode::Mask { .. } => self.masked.push(item),
                AlphaMode::Blend => self.blended.push((item, distance_squared)),
            }
        }
        self.opaque.sort_unstable_by_key(|item| item.key);
        self.masked.sort_unstable_by_key(|item| item.key);
        self.blended.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        self.objects.extend(
            self.opaque
                .iter()
                .chain(&self.masked)
                .map(|item| self.staged[item.index])
                .chain(self.blended.iter().map(|(item, _)| self.staged[item.index])),
        );
        let camera_instances = self.objects.len();
        let camera_batches = batches(&self.opaque) + batches(&self.masked) + self.blended.len();

        // The old path stages and recomputes ObjectData again for shadow
        // casters, even when the same candidate was just drawn for color.
        self.staged.clear();
        self.opaque.clear();
        self.masked.clear();
        for (candidate, &(mirrored, _)) in candidates.iter().zip(&self.metadata) {
            if !candidate.shadow_visible
                || assets
                    .material(candidate.material)
                    .is_some_and(|material| material.alpha_mode == AlphaMode::Blend)
            {
                continue;
            }
            let Some(object) = object_from_model(candidate.model) else {
                continue;
            };
            let (key, mode) = prepare(assets, candidate, mirrored);
            prepare_calls += 1;
            let list = match mode {
                AlphaMode::Opaque => &mut self.opaque,
                AlphaMode::Mask { .. } => &mut self.masked,
                AlphaMode::Blend => continue,
            };
            list.push(Draw {
                key,
                index: self.staged.len(),
            });
            self.staged.push(object);
        }
        self.opaque.sort_unstable_by_key(|item| item.key);
        self.masked.sort_unstable_by_key(|item| item.key);
        self.objects.extend(
            self.opaque
                .iter()
                .chain(&self.masked)
                .map(|item| self.staged[item.index]),
        );
        black_box(self.objects.as_slice());
        let objects = self.objects.len();
        PackingSample {
            prepare_calls,
            objects,
            camera_instances,
            shadow_instances: objects - camera_instances,
            camera_batches,
            shadow_batches: batches(&self.opaque) + batches(&self.masked),
            object_bytes: objects * size_of::<DuplicatedObject>(),
            instance_bytes: 0,
        }
    }
}

fn prepare(
    assets: &AssetServer,
    candidate: &PackingCandidate,
    mirrored: bool,
) -> (DrawKey, AlphaMode) {
    let mesh = if assets.mesh(candidate.mesh).is_some() {
        candidate.mesh
    } else {
        assets.missing_mesh()
    };
    let material = if assets.material(candidate.material).is_some() {
        candidate.material
    } else {
        assets.missing_material()
    };
    let mode = assets
        .material(material)
        .expect("the resolved material remains resident")
        .alpha_mode;
    (
        DrawKey {
            mesh,
            material,
            mirrored,
        },
        mode,
    )
}

fn batches(draws: &[Draw]) -> usize {
    draws.chunk_by(|a, b| a.key == b.key).count()
}
