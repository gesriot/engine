//! Cached terrain meshes and splat materials for the ordinary HDR/CSM passes.

use std::{collections::HashMap, num::NonZeroU64};

use bytemuck::{Pod, Zeroable};
use engine_assets::{AssetPath, AssetServer, TerrainData, TerrainRect, TextureData, TextureSlot};
use engine_core::{Aabb, Frustum};
use engine_scene::Scene;
use glam::Vec3;
use wgpu::util::DeviceExt;

use crate::{
    RenderError,
    cache::{GpuMesh, MeshVertex},
    texture::MipGenerator,
};

const LAYERS: usize = 4;
const UNIFORM: u32 = 11;
const SPLAT: u32 = 12;
const ALBEDO: u32 = 13;
const NORMAL: u32 = 14;
const ORM: u32 = 15;
const CLAMP: u32 = 16;
const REPEAT: u32 = 17;

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LayerUniform {
    base_color: [f32; 4],
    uv_normal_mr: [f32; 4],
    ao_layer: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TerrainUniform {
    layers: [LayerUniform; LAYERS],
    splat_scale_offset: [f32; 4],
}

pub(crate) fn material_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    };
    let texture = |binding, view_dimension| {
        entry(
            binding,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
        )
    };
    let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    let array = wgpu::TextureViewDimension::D2Array;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("terrain material layout"),
        entries: &[
            entry(
                UNIFORM,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(size_of::<TerrainUniform>() as u64),
                },
            ),
            texture(SPLAT, wgpu::TextureViewDimension::D2),
            texture(ALBEDO, array),
            texture(NORMAL, array),
            texture(ORM, array),
            entry(CLAMP, sampler),
            entry(REPEAT, sampler),
        ],
    })
}

pub(crate) fn vertices() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![4 => Float32x3];
    [
        Some(MeshVertex::layout()),
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<[f32; 3]>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRIBUTES,
        }),
    ]
}

#[derive(Clone, Copy)]
enum Channel {
    Albedo,
    Normal,
    Orm,
}

#[derive(Clone, Copy, Default)]
struct LayerTextures<'a> {
    albedo: Option<&'a TextureData>,
    normal: Option<&'a TextureData>,
    ao: Option<&'a TextureData>,
    mr: Option<&'a TextureData>,
}

impl LayerTextures<'_> {
    fn dimensions(self, channel: Channel) -> [u32; 2] {
        let dimensions = |texture: Option<&TextureData>| texture.map_or([1, 1], TextureData::size);
        match channel {
            Channel::Albedo => dimensions(self.albedo),
            Channel::Normal => dimensions(self.normal),
            Channel::Orm => {
                let [ax, ay] = dimensions(self.ao);
                let [bx, by] = dimensions(self.mr);
                [ax.max(bx), ay.max(by)]
            }
        }
    }

    fn pixel(self, channel: Channel, x: u32, y: u32, [w, h]: [u32; 2]) -> [u8; 4] {
        let sample = |texture: &TextureData| {
            let [tw, th] = texture.size();
            // The common texture-array resolution never downsamples a layer.
            // Index the source at the center of the destination texel.
            let sx = ((u64::from(x) * 2 + 1) * u64::from(tw) / (u64::from(w) * 2)) as usize;
            let sy = ((u64::from(y) * 2 + 1) * u64::from(th) / (u64::from(h) * 2)) as usize;
            let first = 4 * (sy * tw as usize + sx);
            [
                texture.pixels()[first],
                texture.pixels()[first + 1],
                texture.pixels()[first + 2],
                texture.pixels()[first + 3],
            ]
        };
        match channel {
            Channel::Albedo => self.albedo.map_or([255; 4], sample),
            Channel::Normal => self.normal.map_or([128, 128, 255, 255], sample),
            Channel::Orm => {
                let ao = self.ao.map_or(255, |tex| sample(tex)[0]);
                let [_, roughness, metallic, _] = self.mr.map_or([255; 4], sample);
                [ao, roughness, metallic, 255]
            }
        }
    }
}

struct Upload<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    encoder: &'a mut wgpu::CommandEncoder,
    layout: &'a wgpu::BindGroupLayout,
}

impl Upload<'_> {
    fn texture_array(
        &mut self,
        mipmaps: &MipGenerator,
        textures: [LayerTextures<'_>; LAYERS],
        channel: Channel,
    ) -> Result<wgpu::TextureView, RenderError> {
        let [width, height] = textures.iter().fold([1, 1], |[w, h], layer| {
            let [x, y] = layer.dimensions(channel);
            [w.max(x), h.max(y)]
        });
        self.check_size(width, height)?;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: LAYERS as u32,
        };
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(width as usize * height as usize * LAYERS * 4)
            .map_err(|_| RenderError::Capacity("terrain texture array"))?;
        for layer in textures {
            for y in 0..height {
                for x in 0..width {
                    pixels.extend_from_slice(&layer.pixel(channel, x, y, [width, height]));
                }
            }
        }
        let texture = mipmaps.upload_array(
            self.device,
            self.queue,
            self.encoder,
            size,
            &pixels,
            matches!(channel, Channel::Albedo),
        );
        Ok(texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        }))
    }

    fn check_size(&self, width: u32, height: u32) -> Result<(), RenderError> {
        let limit = self.device.limits().max_texture_dimension_2d;
        if width.max(height) > limit {
            return Err(RenderError::TextureSize {
                width,
                height,
                limit,
            });
        }
        Ok(())
    }
}

struct TerrainMaterial {
    group: wgpu::BindGroup,
    splat: wgpu::Texture,
    splat_revision: u64,
}

impl TerrainMaterial {
    fn new(
        upload: &mut Upload<'_>,
        mipmaps: &MipGenerator,
        assets: &AssetServer,
        data: &TerrainData,
        splat_revision: u64,
    ) -> Result<Self, RenderError> {
        let mut uniform = TerrainUniform::zeroed();
        let size = data.info.size as u32;
        let size_f32 = size as f32;
        uniform.splat_scale_offset = [(size_f32 - 1.0) / size_f32, 0.5 / size_f32, 0.0, 0.0];
        let mut textures = [LayerTextures::default(); LAYERS];
        for (index, layer) in data.info.layers.iter().enumerate() {
            let material = assets
                .material_handle(&layer.material)
                .ok()
                .and_then(|handle| assets.material(handle))
                .ok_or(RenderError::AssetUpload)?;
            let slot =
                |slot: Option<TextureSlot>| slot.and_then(|slot| assets.texture(slot.texture));
            textures[index] = LayerTextures {
                albedo: slot(material.base_color_texture),
                normal: slot(material.normal_texture),
                ao: slot(material.occlusion_texture),
                mr: slot(material.metallic_roughness_texture),
            };
            uniform.layers[index] = LayerUniform {
                base_color: material.base_color.to_array(),
                uv_normal_mr: [
                    layer.tiling * data.width(),
                    material.normal_scale,
                    material.roughness,
                    material.metallic,
                ],
                ao_layer: [
                    material.occlusion_strength.clamp(0.0, 1.0),
                    1.0,
                    f32::from(textures[index].normal.is_some()),
                    0.0,
                ],
            };
        }
        upload.check_size(size, size)?;
        let splat = upload.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain splat weights"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let splat_view = splat.create_view(&Default::default());
        let albedo = upload.texture_array(mipmaps, textures, Channel::Albedo)?;
        let normal = upload.texture_array(mipmaps, textures, Channel::Normal)?;
        let orm = upload.texture_array(mipmaps, textures, Channel::Orm)?;
        let filter = wgpu::SamplerDescriptor {
            label: Some("terrain splat sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        };
        let clamp = upload.device.create_sampler(&filter);
        let repeat = upload.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("terrain layer sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..filter
        });
        let buffer = upload
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("terrain layer factors"),
                usage: wgpu::BufferUsages::UNIFORM,
                contents: bytemuck::bytes_of(&uniform),
            });
        let texture = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let group = upload.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain material"),
            layout: upload.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: UNIFORM,
                    resource: buffer.as_entire_binding(),
                },
                texture(SPLAT, &splat_view),
                texture(ALBEDO, &albedo),
                texture(NORMAL, &normal),
                texture(ORM, &orm),
                wgpu::BindGroupEntry {
                    binding: CLAMP,
                    resource: wgpu::BindingResource::Sampler(&clamp),
                },
                wgpu::BindGroupEntry {
                    binding: REPEAT,
                    resource: wgpu::BindingResource::Sampler(&repeat),
                },
            ],
        });
        let material = Self {
            group,
            splat,
            splat_revision,
        };
        material.write_splat(upload.queue, data, None);
        Ok(material)
    }

    fn write_splat(&self, queue: &wgpu::Queue, data: &TerrainData, rect: Option<TerrainRect>) {
        let size = data.info.size as u32;
        let (x, z, width, height) = rect.map_or((0, 0, size, size), |r| {
            (r.x as u32, r.z as u32, r.width as u32, r.depth as u32)
        });
        if width == 0 || height == 0 {
            return;
        }
        let first = z as usize * size as usize + x as usize;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d { x, y: z, z: 0 },
                ..self.splat.as_image_copy()
            },
            bytemuck::cast_slice(&data.splat[first..]),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}

struct GpuChunk {
    mesh: GpuMesh,
    bounds: Aabb,
    revision: u64,
}

struct GpuTerrain {
    layout_revision: u64,
    material: TerrainMaterial,
    chunks: Vec<GpuChunk>,
}

impl GpuTerrain {
    fn sync_chunks(
        &mut self,
        device: &wgpu::Device,
        data: &TerrainData,
        revisions: &[u64],
    ) -> Result<usize, RenderError> {
        let mut uploads = 0;
        for (index, (chunk, &revision)) in data.chunks().zip(revisions).enumerate() {
            if self
                .chunks
                .get(index)
                .is_some_and(|gpu| gpu.revision == revision)
            {
                continue;
            }
            let mesh = data
                .chunk_mesh(chunk)
                .map_err(|_| RenderError::AssetUpload)?;
            let gpu = GpuChunk {
                mesh: GpuMesh::upload(device, &mesh, None, false)
                    .ok_or(RenderError::AssetUpload)?,
                bounds: mesh.bounds(),
                revision,
            };
            if index == self.chunks.len() {
                self.chunks.push(gpu);
            } else {
                self.chunks[index] = gpu;
            }
            uploads += 1;
        }
        Ok(uploads)
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    asset: usize,
    chunk: usize,
    instance: u32,
    bounds: Aabb,
    visible: bool,
    shadows: u8,
}

#[derive(Default)]
pub(crate) struct TerrainRender {
    by_path: HashMap<AssetPath, usize>,
    assets: Vec<GpuTerrain>,
    mipmaps: Option<MipGenerator>,
    positions: Vec<[f32; 3]>,
    positions_dirty: bool,
    vertices: Option<wgpu::Buffer>,
    chunks: Vec<Candidate>,
    shadow_mask: u8,
    #[cfg(test)]
    pub(crate) chunk_uploads: usize,
}

impl TerrainRender {
    pub(crate) fn clear(&mut self) {
        self.by_path.clear();
        self.assets.clear();
    }

    pub(crate) fn collect(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<Option<Aabb>, RenderError> {
        self.chunks.clear();
        let mut instances = 0;
        self.shadow_mask = 0;
        let mut upload = Upload {
            device,
            queue,
            encoder,
            layout,
        };
        let mut extrema = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        let mut result: Result<(), RenderError> = Ok(());
        scene.visit_terrains(|_, component, origin| {
            if result.is_err() {
                return;
            }
            let path = &component.path;
            let (Some(data), Some(layout_revision), Some(splat_revision), Some(chunk_revisions)) = (
                assets.terrain(path),
                assets.terrain_layout_revision(path),
                assets.terrain_splat_revision(path),
                assets.terrain_chunk_revisions(path),
            ) else {
                return;
            };
            result = (|| {
                let index = self.by_path.get(path).copied().unwrap_or(self.assets.len());
                if self
                    .assets
                    .get(index)
                    .is_none_or(|gpu| gpu.layout_revision != layout_revision)
                {
                    let mipmaps = self
                        .mipmaps
                        .get_or_insert_with(|| MipGenerator::new(device));
                    let material =
                        TerrainMaterial::new(&mut upload, mipmaps, assets, data, splat_revision)?;
                    let gpu = GpuTerrain {
                        layout_revision,
                        material,
                        chunks: Vec::with_capacity(chunk_revisions.len()),
                    };
                    if index == self.assets.len() {
                        self.by_path.insert(path.clone(), index);
                        self.assets.push(gpu);
                    } else {
                        self.assets[index] = gpu;
                    }
                }
                let gpu = &mut self.assets[index];
                let uploads = gpu.sync_chunks(device, data, chunk_revisions)?;
                #[cfg(test)]
                {
                    self.chunk_uploads += uploads;
                }
                #[cfg(not(test))]
                let _ = uploads;
                if gpu.material.splat_revision != splat_revision {
                    let dirty = assets
                        .terrain_splat_dirty(path)
                        .filter(|(revision, _)| *revision == gpu.material.splat_revision)
                        .map(|(_, rect)| rect);
                    gpu.material.write_splat(queue, data, dirty);
                    gpu.material.splat_revision = splat_revision;
                }
                let instance = u32::try_from(instances)
                    .map_err(|_| RenderError::Capacity("terrain instances"))?;
                let translation = origin.to_array();
                if let Some(position) = self.positions.get_mut(instances) {
                    if *position != translation {
                        *position = translation;
                        self.positions_dirty = true;
                    }
                } else {
                    self.positions.push(translation);
                    self.positions_dirty = true;
                }
                instances += 1;
                for (chunk, mesh) in gpu.chunks.iter().enumerate() {
                    let Some(bounds) =
                        Aabb::new(mesh.bounds.min() + origin, mesh.bounds.max() + origin)
                    else {
                        continue;
                    };
                    extrema.0 = extrema.0.min(bounds.min());
                    extrema.1 = extrema.1.max(bounds.max());
                    self.chunks.push(Candidate {
                        asset: index,
                        chunk,
                        instance,
                        bounds,
                        visible: false,
                        shadows: 0,
                    });
                }
                Ok(())
            })();
        });
        result?;
        self.positions.truncate(instances);
        Ok(Aabb::new(extrema.0, extrema.1))
    }

    pub(crate) fn upload_positions(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<(), RenderError> {
        if self.positions.is_empty() || !self.positions_dirty {
            return Ok(());
        }
        let bytes = bytemuck::cast_slice(&self.positions);
        let size = bytes.len() as u64;
        if self
            .vertices
            .as_ref()
            .is_none_or(|buffer| buffer.size() < size)
        {
            let capacity = size.next_power_of_two();
            if capacity > device.limits().max_buffer_size {
                return Err(RenderError::Capacity("terrain instances"));
            }
            self.vertices = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("terrain instance translations"),
                size: capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buffer = self
            .vertices
            .as_ref()
            .expect("nonempty terrain instance buffer");
        queue.write_buffer(buffer, 0, bytes);
        self.positions_dirty = false;
        Ok(())
    }

    pub(crate) fn camera_cull(&mut self, frustum: Option<&Frustum>) -> usize {
        let mut visible = 0;
        for chunk in &mut self.chunks {
            chunk.visible = frustum.is_none_or(|frustum| frustum.intersects_aabb(chunk.bounds));
            visible += usize::from(chunk.visible);
        }
        visible
    }

    pub(crate) fn shadow_cull(&mut self, frusta: &[Frustum]) -> usize {
        let mut casters = 0;
        for chunk in &mut self.chunks {
            for (layer, frustum) in frusta.iter().enumerate() {
                chunk.shadows |= u8::from(frustum.intersects_aabb(chunk.bounds)) << layer;
            }
            casters += usize::from(chunk.shadows != 0);
            self.shadow_mask |= chunk.shadows;
        }
        casters
    }

    pub(crate) fn shadow_mask(&self) -> u8 {
        self.shadow_mask
    }

    pub(crate) fn draw_color(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        frame: &wgpu::BindGroup,
        ibl: &wgpu::BindGroup,
    ) -> usize {
        let mut candidates = self.chunks.iter().filter(|chunk| chunk.visible).peekable();
        if candidates.peek().is_none() {
            return 0;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(2, ibl, &[]);
        self.draw_chunks(pass, candidates, true)
    }

    pub(crate) fn draw_shadow(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        frame: &wgpu::BindGroup,
        layer: usize,
    ) -> usize {
        if self.shadow_mask & (1 << layer) == 0 {
            return 0;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        self.draw_chunks(
            pass,
            self.chunks
                .iter()
                .filter(|chunk| chunk.shadows & (1 << layer) != 0),
            false,
        )
    }

    fn draw_chunks<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        candidates: impl Iterator<Item = &'a Candidate>,
        bind_material: bool,
    ) -> usize {
        let positions = self
            .vertices
            .as_ref()
            .expect("terrain draws require instance positions");
        pass.set_vertex_buffer(1, positions.slice(..));
        let mut previous = None;
        let mut draws = 0;
        for candidate in candidates {
            let asset = &self.assets[candidate.asset];
            if bind_material && previous != Some(candidate.asset) {
                pass.set_bind_group(1, &asset.material.group, &[]);
                previous = Some(candidate.asset);
            }
            let mesh = &asset.chunks[candidate.chunk].mesh;
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(
                0..mesh.index_count,
                0,
                candidate.instance..candidate.instance + 1,
            );
            draws += 1;
        }
        draws
    }
}
