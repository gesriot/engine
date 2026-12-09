//! Lazy GPU resources keyed by the CPU server's typed, generational handles.

use std::collections::{HashMap, hash_map::Entry};

use bytemuck::{Pod, Zeroable};
use engine_assets::{AssetServer, Handle, MaterialData, MeshData};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MeshVertex {
    position: [f32; 3],
    normal: [f32; 3],
}

impl MeshVertex {
    pub(crate) fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        wgpu::VertexBufferLayout {
            array_stride: size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ATTRIBUTES,
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MaterialUniform {
    pub(crate) base_color: [f32; 4],
    pub(crate) emissive_metallic: [f32; 4],
    pub(crate) roughness_unlit: [f32; 4],
}

impl MaterialUniform {
    fn from_data(material: &MaterialData) -> Self {
        Self {
            base_color: material.base_color.to_array(),
            emissive_metallic: material.emissive.extend(material.metallic).to_array(),
            roughness_unlit: [material.roughness, f32::from(material.unlit), 0.0, 0.0],
        }
    }
}

pub(crate) struct GpuMesh {
    pub(crate) vertex_buffer: wgpu::Buffer,
    pub(crate) index_buffer: wgpu::Buffer,
    pub(crate) index_count: u32,
    builtin: bool,
}

impl GpuMesh {
    fn upload(device: &wgpu::Device, mesh: &MeshData, builtin: bool) -> Option<Self> {
        let index_count = u32::try_from(mesh.indices().len()).ok()?;
        let vertex_bytes = mesh
            .positions()
            .len()
            .checked_mul(size_of::<MeshVertex>())?;
        let index_bytes = mesh.indices().len().max(1).checked_mul(size_of::<u32>())?;
        let limit = device.limits().max_buffer_size;
        if (vertex_bytes as u64).max(index_bytes as u64) > limit {
            return None;
        }

        let vertices: Vec<_> = mesh
            .positions()
            .iter()
            .zip(mesh.normals())
            .map(|(position, normal)| MeshVertex {
                position: position.to_array(),
                normal: normal.to_array(),
            })
            .collect();
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh positions and normals"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        // An empty mesh has zero draw indices but still needs a nonempty
        // index-buffer range if the renderer binds it.
        let indices = if index_count == 0 {
            &[0][..]
        } else {
            mesh.indices()
        };
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        Some(Self {
            vertex_buffer,
            index_buffer,
            index_count,
            builtin,
        })
    }
}

pub(crate) struct GpuMaterial {
    pub(crate) bind_group: wgpu::BindGroup,
    builtin: bool,
}

impl GpuMaterial {
    fn upload(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        material: &MaterialData,
        builtin: bool,
    ) -> Self {
        // TODO(Phase 6): Mask/Blend and material textures. Stage 5a draws opaque.
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("material factors"),
            contents: bytemuck::bytes_of(&MaterialUniform::from_data(material)),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh material"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        Self {
            bind_group,
            builtin,
        }
    }
}

/// Resident resources for a device and an AssetServer. Clear the user entries
/// before rendering a scene with a replacement server: handle identity is
/// local to that server.
#[derive(Default)]
pub(crate) struct GpuAssetCache {
    meshes: HashMap<Handle<MeshData>, GpuMesh>,
    materials: HashMap<Handle<MaterialData>, GpuMaterial>,
    #[cfg(test)]
    mesh_uploads: usize,
    #[cfg(test)]
    material_uploads: usize,
}

impl GpuAssetCache {
    /// Resolve stale handles through the CPU server before looking in the GPU
    /// cache. All stale handles share the same placeholder uploads. The only
    /// allocations are on the first upload of a valid key.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        material_layout: &wgpu::BindGroupLayout,
        assets: &AssetServer,
        mesh: Handle<MeshData>,
        material: Handle<MaterialData>,
    ) -> Option<(Handle<MeshData>, Handle<MaterialData>)> {
        let (mesh, mesh_data) = if let Some(data) = assets.mesh(mesh) {
            (mesh, data)
        } else {
            let missing = assets.missing_mesh();
            (missing, assets.mesh(missing)?)
        };
        let (material, material_data) = if let Some(data) = assets.material(material) {
            (material, data)
        } else {
            let missing = assets.missing_material();
            (missing, assets.material(missing)?)
        };

        if let Entry::Vacant(entry) = self.meshes.entry(mesh) {
            let builtin = assets.mesh_path(mesh).is_some_and(|path| path.is_builtin());
            entry.insert(GpuMesh::upload(device, mesh_data, builtin)?);
            #[cfg(test)]
            {
                self.mesh_uploads += 1;
            }
        }
        if let Entry::Vacant(entry) = self.materials.entry(material) {
            let builtin = assets
                .material_path(material)
                .is_some_and(|path| path.is_builtin());
            entry.insert(GpuMaterial::upload(
                device,
                material_layout,
                material_data,
                builtin,
            ));
            #[cfg(test)]
            {
                self.material_uploads += 1;
            }
        }
        Some((mesh, material))
    }

    pub(crate) fn mesh(&self, handle: Handle<MeshData>) -> Option<&GpuMesh> {
        self.meshes.get(&handle)
    }

    pub(crate) fn material(&self, handle: Handle<MaterialData>) -> Option<&GpuMaterial> {
        self.materials.get(&handle)
    }

    pub(crate) fn clear_non_builtin(&mut self) {
        self.meshes.retain(|_, mesh| mesh.builtin);
        self.materials.retain(|_, material| material.builtin);
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> CacheStats {
        CacheStats {
            mesh_uploads: self.mesh_uploads,
            material_uploads: self.material_uploads,
            resident_meshes: self.meshes.len(),
            resident_materials: self.materials.len(),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CacheStats {
    pub(crate) mesh_uploads: usize,
    pub(crate) material_uploads: usize,
    pub(crate) resident_meshes: usize,
    pub(crate) resident_materials: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Vec3, Vec4};

    #[test]
    fn vertex_buffer_layout_matches_interleaved_positions_and_normals() {
        let layout = MeshVertex::layout();
        assert_eq!(layout.array_stride, 2 * size_of::<[f32; 3]>() as u64);
        assert_eq!(
            layout.attributes[0].offset,
            std::mem::offset_of!(MeshVertex, position) as u64
        );
        assert_eq!(
            layout.attributes[1].offset,
            std::mem::offset_of!(MeshVertex, normal) as u64
        );
    }

    #[test]
    fn uniform_packs_emissive_and_unlit_material_factors() {
        let material = MaterialData {
            base_color: Vec4::new(1.0, 0.0, 1.0, 1.0),
            emissive: Vec3::new(2.0, 4.0, 8.0),
            metallic: 0.25,
            roughness: 0.6,
            unlit: true,
            ..MaterialData::default()
        };
        let uniform = MaterialUniform::from_data(&material);
        assert_eq!(uniform.base_color, material.base_color.to_array());
        assert_eq!(uniform.emissive_metallic, [2.0, 4.0, 8.0, 0.25]);
        assert_eq!(uniform.roughness_unlit, [0.6, 1.0, 0.0, 0.0]);
    }
}
