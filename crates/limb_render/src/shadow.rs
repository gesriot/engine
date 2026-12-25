//! Directional-light cascade array and depth-only instanced caster pipelines.

use wgpu::util::DeviceExt;

use crate::{
    cache::{GpuAssetCache, MeshVertex, SkinVertexGpu},
    frame_packing::DrawList,
    pbr::{Frame, ObjectData, SceneBuffers},
    terrain::{self, TerrainRender},
};

pub(crate) const RESOLUTION: u32 = 2048;
pub(crate) const CASCADE_COUNT: usize = 4;
pub(crate) const SHADER: &str = concat!(
    include_str!("shaders/skinning.wgsl"),
    "\n",
    include_str!("shaders/shadow.wgsl")
);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub(crate) struct ShadowLayerDraws<'a> {
    pub(crate) layer: usize,
    pub(crate) first_instance: u32,
    pub(crate) opaque: &'a DrawList,
    pub(crate) masked: &'a DrawList,
}

pub(crate) struct ShadowMap {
    pub(crate) view: wgpu::TextureView,
    pub(crate) comparison: wgpu::Sampler,
    layer_views: [wgpu::TextureView; CASCADE_COUNT],
    layer_indices: [wgpu::Buffer; CASCADE_COUNT],
    caster_layout: wgpu::BindGroupLayout,
    caster_groups: [wgpu::BindGroup; CASCADE_COUNT],
    opaque: [wgpu::RenderPipeline; 2],
    masked: [wgpu::RenderPipeline; 2],
    terrain: wgpu::RenderPipeline,
}

impl ShadowMap {
    pub(crate) fn new(
        device: &wgpu::Device,
        material: &wgpu::BindGroupLayout,
        buffers: SceneBuffers<'_>,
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
            // Filter comparison results, not the stored depth. The shader
            // offsets nine bilinear taps around the fractional receiver.
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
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
                vertex_buffer(
                    7,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    size_of::<glam::Mat4>() as u64,
                ),
            ],
        });
        let caster_groups = caster_groups(device, &caster_layout, buffers, &layer_indices);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("directional shadow casters"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let kinds = [CasterGeometry::Rigid, CasterGeometry::Skinned];
        let opaque =
            kinds.map(|kind| pipeline(device, &shader, &[Some(&caster_layout)], false, kind));
        let masked = kinds.map(|kind| {
            pipeline(
                device,
                &shader,
                &[Some(&caster_layout), Some(material)],
                true,
                kind,
            )
        });
        let terrain = pipeline(
            device,
            &shader,
            &[Some(&caster_layout)],
            false,
            CasterGeometry::Terrain,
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
            terrain,
        }
    }

    pub(crate) fn rebind(&mut self, device: &wgpu::Device, buffers: SceneBuffers<'_>) {
        self.caster_groups =
            caster_groups(device, &self.caster_layout, buffers, &self.layer_indices);
    }

    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        draws: ShadowLayerDraws<'_>,
        cache: &GpuAssetCache,
        terrain: &TerrainRender,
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
        for (items, start, pipelines, use_material) in [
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
            let mut last_skinned = None;
            for (key, instances) in items.runs(start) {
                let mesh = cache
                    .mesh(key.mesh)
                    .expect("prepared shadow caster mesh is in the GPU cache");
                let skinned = mesh.skin_buffer.is_some();
                if last_skinned != Some(skinned) {
                    pass.set_pipeline(&pipelines[usize::from(skinned)]);
                    pass.set_bind_group(0, &self.caster_groups[draws.layer], &[]);
                    last_skinned = Some(skinned);
                }
                if use_material {
                    let material = cache
                        .material(key.material)
                        .expect("prepared shadow caster material is in the GPU cache");
                    pass.set_bind_group(1, &material.bind_group, &[]);
                }
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                if let Some(skin) = &mesh.skin_buffer {
                    pass.set_vertex_buffer(1, skin.slice(..));
                }
                pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, instances);
                calls += 1;
            }
        }
        calls
            + terrain.draw_shadow(
                &mut pass,
                &self.terrain,
                &self.caster_groups[draws.layer],
                draws.layer,
            )
    }
}

fn caster_groups(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffers: SceneBuffers<'_>,
    layer_indices: &[wgpu::Buffer; CASCADE_COUNT],
) -> [wgpu::BindGroup; CASCADE_COUNT] {
    std::array::from_fn(|layer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-only cascade bind group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffers.frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: buffers.objects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: buffers.instance_ids.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: layer_indices[layer].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: buffers.joint_palette.as_entire_binding(),
                },
            ],
        })
    })
}

#[derive(Clone, Copy)]
enum CasterGeometry {
    Rigid,
    Skinned,
    Terrain,
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    bindings: &[Option<&wgpu::BindGroupLayout>],
    masked: bool,
    kind: CasterGeometry,
) -> wgpu::RenderPipeline {
    let label = match (kind, masked) {
        (CasterGeometry::Terrain, _) => "terrain shadow casters",
        (_, true) => "masked shadow casters",
        (_, false) => "opaque shadow casters",
    };
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: bindings,
        immediate_size: 0,
    });
    let mesh = [Some(MeshVertex::layout()), Some(SkinVertexGpu::layout())];
    let terrain = terrain::vertices();
    let (vertex, buffers) = match kind {
        CasterGeometry::Rigid => ("vs_main", &mesh[..1]),
        CasterGeometry::Skinned => ("vs_skinned", &mesh[..]),
        CasterGeometry::Terrain => ("vs_terrain", &terrain[..]),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers,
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
