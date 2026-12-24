//! Particles of a scene as one buffer of instanced squares facing the camera.

use std::{collections::HashMap, ops::Range};

use bytemuck::{Pod, Zeroable};
use engine_assets::{AssetPath, AssetServer, Handle, TextureData};
use engine_scene::{MAX_PARTICLES, ParticleBlend, Scene};
use glam::Vec3;

use crate::{
    cache::{GpuAssetCache, HandleBuildHasher, UploadContext},
    pbr::RenderError,
};

/// `None` is the soft round dot that the shader draws.
type Picture = Option<Handle<TextureData>>;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    position: [f32; 3],
    size: f32,
    color: [f32; 4],
    /// Covers what is behind it; is a round dot.
    kind: [f32; 2],
}

#[derive(Clone, Copy)]
struct Sorted {
    distance: f32,
    picture: Picture,
    instance: Instance,
}

#[derive(Default)]
pub(crate) struct ParticleRender {
    sorted: Vec<Sorted>,
    instances: Vec<Instance>,
    runs: Vec<(Picture, Range<u32>)>,
    pictures: HashMap<Picture, wgpu::BindGroup, HandleBuildHasher>,
    buffer: Option<wgpu::Buffer>,
}

pub(crate) fn picture_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("particle picture bindings"),
        entries: &[
            entry(
                0,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(
                1,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
        ],
    })
}

pub(crate) fn instances() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x2];
    wgpu::VertexBufferLayout {
        array_stride: size_of::<Instance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRS,
    }
}

impl ParticleRender {
    /// Collect the particles, the farthest first. Nothing happens without any.
    pub(crate) fn prepare(
        &mut self,
        gpu: &mut UploadContext<'_>,
        layout: &wgpu::BindGroupLayout,
        cache: &mut GpuAssetCache,
        (scene, assets, eye): (&Scene, &AssetServer, Vec3),
    ) -> Result<(), RenderError> {
        self.sorted.clear();
        self.instances.clear();
        self.runs.clear();
        // Neighbors mostly come from one emitter: look its picture up once.
        let mut known: Option<(&AssetPath, Picture)> = None;
        for particle in scene.particles() {
            let picture = particle.texture.and_then(|path| match known {
                Some((same, picture)) if std::ptr::eq(same, path) => picture,
                _ => {
                    let picture = assets.texture_handle(path).ok();
                    known = Some((path, picture));
                    picture
                }
            });
            let covers = particle.blend == ParticleBlend::Normal;
            self.sorted.push(Sorted {
                distance: particle.position.distance_squared(eye),
                picture,
                instance: Instance {
                    position: particle.position.to_array(),
                    size: particle.size,
                    color: particle.color.to_array(),
                    kind: [f32::from(covers), f32::from(picture.is_none())],
                },
            });
        }
        if self.sorted.is_empty() {
            return Ok(());
        }
        self.sorted
            .sort_unstable_by(|a, b| b.distance.total_cmp(&a.distance));
        for (index, sorted) in (0..).zip(&self.sorted) {
            match self.runs.last_mut() {
                Some((picture, run)) if *picture == sorted.picture => run.end = index + 1,
                _ => self.runs.push((sorted.picture, index..index + 1)),
            }
            self.instances.push(sorted.instance);
        }
        for (picture, _) in &self.runs {
            if self.pictures.contains_key(picture) {
                continue;
            }
            let (view, sampler) = cache.picture(gpu, assets, *picture)?;
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("particle picture"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            });
            self.pictures.insert(*picture, group);
        }
        let buffer = self.buffer.get_or_insert_with(|| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particles"),
                size: (MAX_PARTICLES * size_of::<Instance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        gpu.queue
            .write_buffer(buffer, 0, bytemuck::cast_slice(&self.instances));
        Ok(())
    }

    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        frame: &wgpu::BindGroup,
    ) {
        let Some(buffer) = self.buffer.as_ref().filter(|_| !self.runs.is_empty()) else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        for (picture, run) in &self.runs {
            if let Some(group) = self.pictures.get(picture) {
                pass.set_bind_group(1, group, &[]);
                pass.draw(0..4, run.clone());
            }
        }
    }

    /// Handles of another AssetServer may be equal to those of this one.
    pub(crate) fn clear(&mut self) {
        self.pictures.clear();
    }
}
