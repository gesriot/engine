//! Directional-light cascade array and depth-only instanced caster pipelines.

use engine_core::Aabb;
use wgpu::util::DeviceExt;

use crate::{
    batch::{self, DrawItem},
    cache::{GpuAssetCache, MeshVertex},
    culling::CullCandidate,
    pbr::{Frame, ObjectData},
};

pub(crate) const RESOLUTION: u32 = 2048;
pub(crate) const CASCADE_COUNT: usize = 4;
pub(crate) const SHADER: &str = include_str!("shaders/shadow.wgsl");
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub(crate) struct ShadowLayerDraws<'a> {
    pub(crate) layer: usize,
    pub(crate) first_instance: u32,
    pub(crate) opaque: &'a [DrawItem],
    pub(crate) masked: &'a [DrawItem],
}

pub(crate) struct ShadowMap {
    pub(crate) view: wgpu::TextureView,
    pub(crate) comparison: wgpu::Sampler,
    layer_views: [wgpu::TextureView; CASCADE_COUNT],
    layer_indices: [wgpu::Buffer; CASCADE_COUNT],
    caster_layout: wgpu::BindGroupLayout,
    caster_groups: [wgpu::BindGroup; CASCADE_COUNT],
    opaque: wgpu::RenderPipeline,
    masked: wgpu::RenderPipeline,
}

impl ShadowMap {
    pub(crate) fn new(
        device: &wgpu::Device,
        material: &wgpu::BindGroupLayout,
        frame: &wgpu::Buffer,
        objects: &wgpu::Buffer,
        instance_ids: &wgpu::Buffer,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("directional shadow cascade depth"),
            size: wgpu::Extent3d {
                width: RESOLUTION,
                height: RESOLUTION,
                depth_or_array_layers: CASCADE_COUNT as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("directional shadow cascade sampling view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let layer_views = std::array::from_fn(|layer| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("directional shadow cascade attachment"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                usage: Some(wgpu::TextureUsages::RENDER_ATTACHMENT),
                base_array_layer: layer as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        let layer_indices = std::array::from_fn(|layer| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("directional shadow cascade index"),
                contents: bytemuck::bytes_of(&[layer as u32, 0, 0, 0]),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });
        let comparison = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("directional shadow depth comparison"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            // The shader takes nine discrete taps. Hardware point comparison
            // keeps that footprint the same across backends.
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let vertex_buffer = |binding, ty, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        // Do not bind the texture for reading while it is a depth attachment.
        let caster_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow-only frame bindings"),
            entries: &[
                vertex_buffer(
                    0,
                    wgpu::BufferBindingType::Uniform,
                    size_of::<Frame>() as u64,
                ),
                vertex_buffer(
                    1,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    size_of::<ObjectData>() as u64,
                ),
                vertex_buffer(
                    5,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    size_of::<u32>() as u64,
                ),
                vertex_buffer(
                    6,
                    wgpu::BufferBindingType::Uniform,
                    size_of::<[u32; 4]>() as u64,
                ),
            ],
        });
        let caster_groups = caster_groups(
            device,
            &caster_layout,
            frame,
            objects,
            instance_ids,
            &layer_indices,
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("directional shadow casters"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let opaque = pipeline(device, &shader, &[Some(&caster_layout)], false);
        let masked = pipeline(
            device,
            &shader,
            &[Some(&caster_layout), Some(material)],
            true,
        );
        Self {
            view,
            comparison,
            layer_views,
            layer_indices,
            caster_layout,
            caster_groups,
            opaque,
            masked,
        }
    }

    pub(crate) fn rebind(
        &mut self,
        device: &wgpu::Device,
        frame: &wgpu::Buffer,
        objects: &wgpu::Buffer,
        instance_ids: &wgpu::Buffer,
    ) {
        self.caster_groups = caster_groups(
            device,
            &self.caster_layout,
            frame,
            objects,
            instance_ids,
            &self.layer_indices,
        );
    }

    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        draws: ShadowLayerDraws<'_>,
        cache: &GpuAssetCache,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> usize {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("directional shadow depth"),
            timestamp_writes,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.layer_views[draws.layer],
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let mut calls = 0;
        pass.set_bind_group(0, &self.caster_groups[draws.layer], &[]);
        for (items, start, pipeline, use_material) in [
            (draws.opaque, draws.first_instance, &self.opaque, false),
            (
                draws.masked,
                draws.first_instance + draws.opaque.len() as u32,
                &self.masked,
                true,
            ),
        ] {
            if items.is_empty() {
                continue;
            }
            pass.set_pipeline(pipeline);
            for (key, instances) in batch::runs(items, start) {
                let mesh = cache
                    .mesh(key.mesh)
                    .expect("prepared shadow caster mesh is in the GPU cache");
                if use_material {
                    let material = cache
                        .material(key.material)
                        .expect("prepared shadow caster material is in the GPU cache");
                    pass.set_bind_group(1, &material.bind_group, &[]);
                }
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, instances);
                calls += 1;
            }
        }
        calls
    }
}

fn caster_groups(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    frame: &wgpu::Buffer,
    objects: &wgpu::Buffer,
    instance_ids: &wgpu::Buffer,
    layer_indices: &[wgpu::Buffer; CASCADE_COUNT],
) -> [wgpu::BindGroup; CASCADE_COUNT] {
    std::array::from_fn(|layer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-only cascade bind group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: objects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: instance_ids.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: layer_indices[layer].as_entire_binding(),
                },
            ],
        })
    })
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bindings: &[Option<&wgpu::BindGroupLayout>],
    masked: bool,
) -> wgpu::RenderPipeline {
    let label = if masked {
        "masked shadow casters"
    } else {
        "opaque shadow casters"
    };
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: bindings,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(MeshVertex::layout())],
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            // Receiver-side depth bias is tabulated independently per cascade,
            // in normalized light depth instead of rasterizer-specific units.
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: Default::default(),
        fragment: masked.then_some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_mask"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Conservative bounds for fitting the depth range. This uses the uncropped
/// candidate list, so even an off-camera caster can extend the light near plane.
pub(crate) fn candidate_bounds(candidates: &[CullCandidate]) -> Option<Aabb> {
    let mut bounds = candidates
        .iter()
        .filter_map(|candidate| candidate.local_bounds.transformed(candidate.model));
    let first = bounds.next()?;
    let (min, max) = bounds.fold((first.min(), first.max()), |(min, max), aabb| {
        (min.min(aabb.min()), max.max(aabb.max()))
    });
    Aabb::new(min, max)
}
