//! Lazy GPU resources keyed by the CPU server's typed, generational handles.

mod handle_hash;

use std::collections::{HashMap, hash_map::Entry};

use bytemuck::{Pod, Zeroable};
use engine_assets::{
    AlphaMode, AssetServer, Handle, MaterialData, MeshData, SkinVertex, TextureData, TextureFilter,
    TextureSampler, TextureSlot, TextureWrap,
};
use wgpu::util::DeviceExt;

use crate::{RenderError, texture::MipGenerator};

pub(crate) use handle_hash::HandleBuildHasher;

type HandleMap<K, V> = HashMap<K, V, HandleBuildHasher>;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct MeshVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
}

impl MeshVertex {
    pub(crate) fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 4] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4];
        wgpu::VertexBufferLayout {
            array_stride: size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ATTRIBUTES,
        }
    }
}

// Keep a separate stream so ordinary meshes and vertex inputs do not grow.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct SkinVertexGpu {
    joints: [u16; 4],
    weights: [f32; 4],
}

impl SkinVertexGpu {
    pub(crate) fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![4 => Uint16x4, 5 => Float32x4];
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
    pub(crate) normal_occlusion_alpha: [f32; 4],
}

impl MaterialUniform {
    fn from_data(material: &MaterialData, has_normal: bool) -> Self {
        Self {
            base_color: material.base_color.to_array(),
            emissive_metallic: material.emissive.extend(material.metallic).to_array(),
            roughness_unlit: [material.roughness, f32::from(material.unlit), 0.0, 0.0],
            normal_occlusion_alpha: [
                material.normal_scale,
                material.occlusion_strength,
                if let AlphaMode::Mask { cutoff } = material.alpha_mode {
                    cutoff
                } else {
                    0.0
                },
                f32::from(has_normal),
            ],
        }
    }
}

pub(crate) struct GpuMesh {
    pub(crate) vertex_buffer: wgpu::Buffer,
    pub(crate) index_buffer: wgpu::Buffer,
    pub(crate) skin_buffer: Option<wgpu::Buffer>,
    pub(crate) index_count: u32,
    builtin: bool,
}

impl GpuMesh {
    pub(crate) fn upload(
        device: &wgpu::Device,
        mesh: &MeshData,
        skin: Option<&[SkinVertex]>,
        builtin: bool,
    ) -> Option<Self> {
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
            .zip(mesh.uvs())
            .zip(mesh.tangents())
            .map(|(((position, normal), uv), tangent)| MeshVertex {
                position: position.to_array(),
                normal: normal.to_array(),
                uv: uv.to_array(),
                tangent: tangent.to_array(),
            })
            .collect();
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vertices"),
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
        let skin_buffer = if let Some(skin) = skin.filter(|vertices| !vertices.is_empty()) {
            let bytes = skin.len().checked_mul(size_of::<SkinVertexGpu>())?;
            if bytes as u64 > limit || skin.len() != vertices.len() {
                return None;
            }
            let skin: Vec<_> = skin
                .iter()
                .map(|vertex| SkinVertexGpu {
                    joints: vertex.joints,
                    weights: vertex.weights,
                })
                .collect();
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("skin vertex influences"),
                    contents: bytemuck::cast_slice(&skin),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            )
        } else {
            None
        };
        Some(Self {
            skin_buffer,
            vertex_buffer,
            index_buffer,
            index_count,
            builtin,
        })
    }
}

pub(crate) struct GpuMaterial {
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) double_sided: bool,
    builtin: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ColorSpace {
    Linear,
    Srgb,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TextureKey {
    handle: Handle<TextureData>,
    color_space: ColorSpace,
}

struct GpuTexture {
    view: wgpu::TextureView,
    builtin: bool,
}

struct TextureCache {
    textures: HandleMap<TextureKey, GpuTexture>,
    samplers: HashMap<TextureSampler, wgpu::Sampler>,
    fallback_view: wgpu::TextureView,
    fallback_sampler: wgpu::Sampler,
    mips: MipGenerator,
    initialized: bool,
    #[cfg(test)]
    uploads: usize,
}

pub(crate) struct UploadContext<'a> {
    pub(crate) device: &'a wgpu::Device,
    pub(crate) queue: &'a wgpu::Queue,
    pub(crate) encoder: &'a mut wgpu::CommandEncoder,
    pub(crate) material_layout: &'a wgpu::BindGroupLayout,
}

impl TextureCache {
    fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("neutral white material texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Self {
            textures: HandleMap::default(),
            samplers: HashMap::new(),
            fallback_view: texture.create_view(&Default::default()),
            fallback_sampler: device.create_sampler(&wgpu::SamplerDescriptor::default()),
            mips: MipGenerator::new(device),
            initialized: false,
            #[cfg(test)]
            uploads: 0,
        }
    }

    fn fallback_init(&mut self, queue: &wgpu::Queue) {
        if !self.initialized {
            self.initialized = true;
            queue.write_texture(
                self.fallback_view.texture().as_image_copy(),
                &[255; 4],
                wgpu::TexelCopyBufferLayout::default(),
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    fn prepare(
        &mut self,
        gpu: &mut UploadContext<'_>,
        assets: &AssetServer,
        slot: TextureSlot,
        color_space: ColorSpace,
    ) -> Result<Option<(TextureKey, TextureSampler)>, RenderError> {
        let Some(data) = assets.texture(slot.texture) else {
            return Ok(None);
        };
        let key = TextureKey {
            handle: slot.texture,
            color_space,
        };
        if let Entry::Vacant(entry) = self.textures.entry(key) {
            let [width, height] = data.size();
            let limit = gpu.device.limits().max_texture_dimension_2d;
            if width > limit || height > limit {
                return Err(RenderError::TextureSize {
                    width,
                    height,
                    limit,
                });
            }
            let texture = self.mips.upload(
                gpu.device,
                gpu.queue,
                gpu.encoder,
                data,
                color_space == ColorSpace::Srgb,
            );
            let path = assets.texture_path(key.handle);
            entry.insert(GpuTexture {
                view: texture.create_view(&Default::default()),
                builtin: path.is_some_and(|path| path.is_builtin()),
            });
            #[cfg(test)]
            {
                self.uploads += 1;
            }
        }
        self.samplers
            .entry(slot.sampler)
            .or_insert_with(|| gpu.device.create_sampler(&sampler_descriptor(slot.sampler)));
        Ok(Some((key, slot.sampler)))
    }

    fn bindings(
        &self,
        prepared: Option<(TextureKey, TextureSampler)>,
    ) -> (&wgpu::TextureView, &wgpu::Sampler) {
        match prepared {
            None => (&self.fallback_view, &self.fallback_sampler),
            Some((key, sampler)) => (
                &self
                    .textures
                    .get(&key)
                    .expect("prepared texture is resident")
                    .view,
                self.samplers
                    .get(&sampler)
                    .expect("prepared sampler is resident"),
            ),
        }
    }
}

fn sampler_descriptor(sampler: TextureSampler) -> wgpu::SamplerDescriptor<'static> {
    let address = |wrap| match wrap {
        TextureWrap::ClampToEdge => wgpu::AddressMode::ClampToEdge,
        TextureWrap::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
        TextureWrap::Repeat => wgpu::AddressMode::Repeat,
    };
    let filter = |value| match value {
        TextureFilter::Nearest => wgpu::FilterMode::Nearest,
        TextureFilter::Linear => wgpu::FilterMode::Linear,
    };
    let mag_filter = filter(sampler.mag_filter);
    let min_filter = filter(sampler.min_filter);
    let mipmap_filter = match sampler.mipmap_filter {
        TextureFilter::Nearest => wgpu::MipmapFilterMode::Nearest,
        TextureFilter::Linear => wgpu::MipmapFilterMode::Linear,
    };
    let anisotropy_clamp = if mag_filter == wgpu::FilterMode::Linear
        && min_filter == wgpu::FilterMode::Linear
        && mipmap_filter == wgpu::MipmapFilterMode::Linear
    {
        16
    } else {
        1
    };
    wgpu::SamplerDescriptor {
        label: Some("material texture sampler"),
        address_mode_u: address(sampler.wrap_u),
        address_mode_v: address(sampler.wrap_v),
        mag_filter,
        min_filter,
        mipmap_filter,
        anisotropy_clamp,
        lod_max_clamp: if sampler.mipmaps { 32.0 } else { 0.0 },
        ..Default::default()
    }
}

const MATERIAL_SLOTS: usize = 5;

pub(crate) fn material_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let stages = wgpu::ShaderStages::FRAGMENT;
    let mut entries = [wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: stages,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size_of::<MaterialUniform>() as u64),
        },
        count: None,
    }; 1 + MATERIAL_SLOTS * 2];
    for i in 0..MATERIAL_SLOTS {
        let texture = 1 + 2 * i;
        entries[texture].binding = texture as u32;
        entries[texture].ty = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        entries[texture + 1].binding = (texture + 1) as u32;
        entries[texture + 1].ty = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene material bindings"),
        entries: &entries,
    })
}

impl GpuMaterial {
    fn upload(
        gpu: &mut UploadContext<'_>,
        assets: &AssetServer,
        textures: &mut TextureCache,
        material: &MaterialData,
        builtin: bool,
    ) -> Result<Self, RenderError> {
        let mut prepared = [None; MATERIAL_SLOTS];
        for (entry, (slot, color_space)) in prepared.iter_mut().zip([
            (material.base_color_texture, ColorSpace::Srgb),
            (material.metallic_roughness_texture, ColorSpace::Linear),
            (material.normal_texture, ColorSpace::Linear),
            (material.occlusion_texture, ColorSpace::Linear),
            (material.emissive_texture, ColorSpace::Srgb),
        ]) {
            if let Some(slot) = slot {
                *entry = textures.prepare(gpu, assets, slot, color_space)?;
            }
        }
        textures.fallback_init(gpu.queue);
        let buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("material factors"),
                contents: bytemuck::bytes_of(&MaterialUniform::from_data(
                    material,
                    prepared[2].is_some(),
                )),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let mut entries =
            std::array::from_fn::<_, { 1 + MATERIAL_SLOTS * 2 }, _>(|_| wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            });
        for (i, entry) in prepared.into_iter().enumerate() {
            let (view, sampler) = textures.bindings(entry);
            let binding = 1 + 2 * i;
            entries[binding] = wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: wgpu::BindingResource::TextureView(view),
            };
            entries[binding + 1] = wgpu::BindGroupEntry {
                binding: (binding + 1) as u32,
                resource: wgpu::BindingResource::Sampler(sampler),
            };
        }
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh material"),
            layout: gpu.material_layout,
            entries: &entries,
        });
        Ok(Self {
            bind_group,
            double_sided: material.double_sided,
            builtin,
        })
    }
}

/// Resident resources for a device and an AssetServer. Clear the user entries
/// before rendering a scene with a replacement server: handle identity is
/// local to that server.
pub(crate) struct GpuAssetCache {
    meshes: HandleMap<Handle<MeshData>, GpuMesh>,
    materials: HandleMap<Handle<MaterialData>, GpuMaterial>,
    textures: TextureCache,
    #[cfg(test)]
    mesh_uploads: usize,
    #[cfg(test)]
    material_uploads: usize,
}

impl GpuAssetCache {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self {
            meshes: HandleMap::default(),
            materials: HandleMap::default(),
            textures: TextureCache::new(device),
            #[cfg(test)]
            mesh_uploads: 0,
            #[cfg(test)]
            material_uploads: 0,
        }
    }

    /// Resolve stale handles through the CPU server before looking in the GPU
    /// cache. All stale handles share the same placeholder uploads. The only
    /// allocations are on the first upload of a valid key.
    pub(crate) fn prepare(
        &mut self,
        gpu: &mut UploadContext<'_>,
        assets: &AssetServer,
        mesh: Handle<MeshData>,
        material: Handle<MaterialData>,
    ) -> Result<(Handle<MeshData>, Handle<MaterialData>), RenderError> {
        let (mesh, mesh_data) = if let Some(data) = assets.mesh(mesh) {
            (mesh, data)
        } else {
            let missing = assets.missing_mesh();
            (
                missing,
                assets.mesh(missing).ok_or(RenderError::AssetUpload)?,
            )
        };
        let (material, material_data) = if let Some(data) = assets.material(material) {
            (material, data)
        } else {
            let missing = assets.missing_material();
            (
                missing,
                assets.material(missing).ok_or(RenderError::AssetUpload)?,
            )
        };

        if let Entry::Vacant(entry) = self.meshes.entry(mesh) {
            let builtin = assets.mesh_path(mesh).is_some_and(|path| path.is_builtin());
            entry.insert(
                GpuMesh::upload(
                    gpu.device,
                    mesh_data,
                    assets.mesh_skin_vertices(mesh),
                    builtin,
                )
                .ok_or(RenderError::AssetUpload)?,
            );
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
                gpu,
                assets,
                &mut self.textures,
                material_data,
                builtin,
            )?);
            #[cfg(test)]
            {
                self.material_uploads += 1;
            }
        }
        Ok((mesh, material))
    }

    /// A picture that is not on a mesh, up to its edges. White without one.
    pub(crate) fn picture(
        &mut self,
        gpu: &mut UploadContext<'_>,
        assets: &AssetServer,
        texture: Option<Handle<TextureData>>,
    ) -> Result<(&wgpu::TextureView, &wgpu::Sampler), RenderError> {
        self.textures.fallback_init(gpu.queue);
        let sampler = TextureSampler {
            wrap_u: TextureWrap::ClampToEdge,
            wrap_v: TextureWrap::ClampToEdge,
            ..Default::default()
        };
        let prepared = match texture {
            Some(texture) => {
                let slot = TextureSlot { texture, sampler };
                self.textures.prepare(gpu, assets, slot, ColorSpace::Srgb)?
            }
            None => None,
        };
        Ok(self.textures.bindings(prepared))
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
        self.textures.textures.retain(|_, texture| texture.builtin);
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> CacheStats {
        CacheStats {
            mesh_uploads: self.mesh_uploads,
            material_uploads: self.material_uploads,
            resident_meshes: self.meshes.len(),
            resident_materials: self.materials.len(),
            texture_uploads: self.textures.uploads,
            resident_textures: self.textures.textures.len(),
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
    pub(crate) texture_uploads: usize,
    pub(crate) resident_textures: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_assets::AssetStorage;
    use glam::{Vec3, Vec4};

    #[test]
    fn texture_key_keeps_handle_generation_and_color_space_distinct() -> anyhow::Result<()> {
        let texture = || TextureData::new(1, 1, vec![255; 4]);
        let mut storage = AssetStorage::new();
        let stale = storage.insert(texture()?)?;
        assert!(storage.remove(stale).is_some());
        let live = storage.insert(texture()?)?;
        assert_ne!(stale, live);

        let key = |handle, color_space| TextureKey {
            handle,
            color_space,
        };
        let mut resident = HandleMap::default();
        resident.insert(key(live, ColorSpace::Linear), 1);
        resident.insert(key(live, ColorSpace::Srgb), 2);
        assert_eq!(resident.get(&key(live, ColorSpace::Linear)), Some(&1));
        assert_eq!(resident.get(&key(live, ColorSpace::Srgb)), Some(&2));
        assert!(!resident.contains_key(&key(stale, ColorSpace::Linear)));
        assert!(!resident.contains_key(&key(stale, ColorSpace::Srgb)));
        Ok(())
    }

    #[test]
    fn vertex_buffer_layout_matches_interleaved_positions_and_normals() {
        let layout = MeshVertex::layout();
        assert_eq!(layout.array_stride, size_of::<[f32; 12]>() as u64);
        assert_eq!(
            layout.attributes[0].offset,
            std::mem::offset_of!(MeshVertex, position) as u64
        );
        assert_eq!(
            layout.attributes[1].offset,
            std::mem::offset_of!(MeshVertex, normal) as u64
        );
        assert_eq!(
            layout.attributes[2].offset,
            std::mem::offset_of!(MeshVertex, uv) as u64
        );
        assert_eq!(
            layout.attributes[3].offset,
            std::mem::offset_of!(MeshVertex, tangent) as u64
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
            alpha_mode: AlphaMode::Mask { cutoff: 0.4 },
            normal_scale: 2.0,
            occlusion_strength: 0.75,
            ..MaterialData::default()
        };
        let uniform = MaterialUniform::from_data(&material, true);
        assert_eq!(uniform.base_color, material.base_color.to_array());
        assert_eq!(uniform.emissive_metallic, [2.0, 4.0, 8.0, 0.25]);
        assert_eq!(uniform.roughness_unlit, [0.6, 1.0, 0.0, 0.0]);
        assert_eq!(uniform.normal_occlusion_alpha, [2.0, 0.75, 0.4, 1.0]);
    }

    #[test]
    fn anisotropy_requires_all_three_linear_filters() {
        let all_linear = TextureSampler {
            wrap_u: TextureWrap::MirrorRepeat,
            wrap_v: TextureWrap::ClampToEdge,
            mag_filter: TextureFilter::Linear,
            min_filter: TextureFilter::Linear,
            mipmap_filter: TextureFilter::Linear,
            mipmaps: true,
        };
        let desc = sampler_descriptor(all_linear);
        assert_eq!(desc.address_mode_u, wgpu::AddressMode::MirrorRepeat);
        assert_eq!(desc.address_mode_v, wgpu::AddressMode::ClampToEdge);
        assert_eq!(desc.anisotropy_clamp, 16);
        for sampler in [
            TextureSampler {
                mag_filter: TextureFilter::Nearest,
                ..all_linear
            },
            TextureSampler {
                min_filter: TextureFilter::Nearest,
                ..all_linear
            },
            TextureSampler {
                mipmap_filter: TextureFilter::Nearest,
                ..all_linear
            },
        ] {
            assert_eq!(sampler_descriptor(sampler).anisotropy_clamp, 1);
        }
    }
}
