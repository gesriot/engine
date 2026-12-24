//! Shared HDR rendering and ACES output to an editor viewport or acquired surface.

use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

use bytemuck::{Pod, Zeroable};
use engine_assets::{AssetServer, EnvironmentMapData, Handle};
use engine_core::{Aabb, Frustum};
use engine_scene::{DayCycleSample, Entity, EnvironmentComponent, LightKind, PostProcess, Scene};
use glam::{Mat3, Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::{
    GpuTimestampFrame, GpuTimestampPass, ViewportTarget, WindowFrame,
    batch::DrawKey,
    cache::{GpuAssetCache, MeshVertex, SkinVertexGpu, UploadContext, material_layout},
    candidates::CandidateBuffer,
    collider_wire::{self, WireVertex},
    culling::{ShadowVisibility, Visibility, WorldBounds},
    frame_packing::{FramePacking, PackingSample, RawPair},
    ibl::{BakedEnvironment, IblBaker},
    particles::{self, ParticleRender},
    picking::{self, PickingRay},
    post::{PostEffects, PostTargets, StyledFrame},
    post_plan::PostPlan,
    shadow::{self, CASCADE_COUNT, ShadowLayerDraws, ShadowMap},
    shadow_math::{DEFAULT_CASCADE_SPLIT_LAMBDA, fit_directional_cascades},
    terrain::{self, TerrainRender},
};

pub(crate) const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const PBR_SHADER: &str = concat!(
    include_str!("shaders/skinning.wgsl"),
    "\n",
    include_str!("shaders/fog.wgsl"),
    "\n",
    include_str!("shaders/pbr.wgsl"),
    "\n",
    include_str!("shaders/terrain.wgsl")
);
const SKY_SHADER: &str = concat!(
    include_str!("shaders/fog.wgsl"),
    "\n",
    include_str!("shaders/skybox.wgsl"),
    "\n",
    include_str!("shaders/particles.wgsl")
);
const TONEMAP_SHADER: &str = concat!(
    include_str!("shaders/color.wgsl"),
    "\n",
    include_str!("shaders/tonemap.wgsl")
);

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(transparent)]
    CullingWorkers(#[from] rayon::ThreadPoolBuildError),
    #[error("scene exceeds the GPU's {0} buffer limit")]
    Capacity(&'static str),
    #[error("unable to allocate GPU staging memory for {0}")]
    Staging(&'static str),
    #[error("a mesh or material could not be uploaded")]
    AssetUpload,
    #[error("material texture {width}×{height} exceeds the GPU texture limit {limit}")]
    TextureSize { width: u32, height: u32, limit: u32 },
    #[error("equirectangular environment {width}×{height} exceeds the GPU texture limit {limit}")]
    EnvironmentSize { width: u32, height: u32, limit: u32 },
}

#[derive(Clone, Copy, Debug)]
pub struct ViewportCamera {
    pub view_projection: Mat4,
    pub position: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct ViewportSettings {
    pub msaa: bool,
    pub grid: bool,
    pub ev100: f32,
    pub parallel_culling: bool,
    /// Camera-space distance in meters covered by directional shadows; 0 disables them.
    pub shadow_distance: f32,
    pub shadow_split_lambda: f32,
    pub shadow_debug_cascades: bool,
    pub collider_wireframe: bool,
    /// Draw the triangles given to [`PbrRenderer::set_overlay`].
    pub overlay: bool,
}

impl Default for ViewportSettings {
    fn default() -> Self {
        Self {
            msaa: true,
            grid: true,
            ev100: 9.7,
            parallel_culling: true,
            shadow_distance: 100.0,
            shadow_split_lambda: DEFAULT_CASCADE_SPLIT_LAMBDA,
            shadow_debug_cascades: false,
            collider_wireframe: false,
            overlay: true,
        }
    }
}

/// A corner of a translucent triangle that an editor lays over the scene.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct OverlayVertex {
    pub position: [f32; 3],
    /// Linear color and opacity, independent of the exposure.
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Renderable instances that survived the camera-frustum test.
    pub visible_objects: usize,
    /// Mesh draw calls in the color passes (not the sky, grid, or tone mapping).
    pub draw_calls: usize,
    /// Unique opaque and masked instances visible in at least one shadow cascade.
    pub shadow_casters: usize,
    /// Instanced geometry draw calls in the directional depth pass.
    pub shadow_draw_calls: usize,
}

/// CPU measurements for the last successfully encoded frame; no GPU waits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderTimings {
    pub camera_culling: Duration,
    pub shadow_culling: Duration,
    pub buffer_preparation: Duration,
    pub buffer_stages: BufferPreparationTimings,
}

/// Exclusive CPU spans; staging writes are not GPU execution time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BufferPreparationTimings {
    pub light_and_environment: Duration,
    pub candidates: Duration,
    pub packing: Duration,
    pub sorting: Duration,
    pub upload: Duration,
}

impl BufferPreparationTimings {
    fn total(self) -> Duration {
        self.light_and_environment + self.candidates + self.packing + self.sorting + self.upload
    }
}

/// Destination for the final tone-map pass. A surface frame is used directly;
/// it does not need an intermediate viewport texture in the runtime.
#[derive(Clone, Copy)]
pub struct PbrTarget<'a> {
    pub(crate) view: &'a wgpu::TextureView,
    pub(crate) size: [u32; 2],
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) transparent: bool,
}

impl<'a> From<&'a ViewportTarget> for PbrTarget<'a> {
    fn from(target: &'a ViewportTarget) -> Self {
        Self {
            view: target.color_view(),
            size: target.size(),
            format: wgpu::TextureFormat::Rgba8Unorm,
            transparent: false,
        }
    }
}

impl<'a> From<&'a WindowFrame> for PbrTarget<'a> {
    fn from(frame: &'a WindowFrame) -> Self {
        Self {
            view: frame.view(),
            size: frame.size(),
            format: frame.format(),
            transparent: false,
        }
    }
}

impl<'a> PbrTarget<'a> {
    /// Headless tests emulate an acquired frame, with the same production tone-map path.
    #[cfg(test)]
    pub(crate) fn test_texture(view: &'a wgpu::TextureView) -> Self {
        let texture = view.texture();
        Self {
            view,
            size: [texture.width(), texture.height()],
            format: texture.format(),
            transparent: false,
        }
    }
}

pub struct PbrFrame<'a> {
    pub target: PbrTarget<'a>,
    pub scene: &'a Scene,
    pub assets: &'a AssetServer,
    pub camera: ViewportCamera,
    pub settings: ViewportSettings,
    /// Effect settings from the camera being rendered, or from Edit preview.
    pub post_process: Option<PostProcess>,
    /// Derived in the host from the clock and the first directional light's DayCycle.
    /// This overrides rendering only, not the authored light or its transform.
    pub day_cycle: Option<DayCycleSample>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Frame {
    view_projection: [[f32; 4]; 4],
    inverse_view_projection: [[f32; 4]; 4],
    eye_exposure: [f32; 4],
    // Direction of travel in xyz, shadow strength in w.
    sun_direction: [f32; 4],
    sun_illuminance: [f32; 4],
    // Intensity, maximum specular LOD, daylight blend, procedural cycle flag.
    environment: [f32; 4],
    counts: [u32; 4],
    shadow_view_projections: [[[f32; 4]; 4]; CASCADE_COUNT],
    shadow_cascade_end: [f32; 4],
    shadow_blend_start: [f32; 4],
    shadow_bias: [[f32; 4]; CASCADE_COUNT],
    shadow_view_forward: [f32; 4],
    shadow_options: [u32; 4],
    fog_color_density: [f32; 4],
    fog_start: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct ObjectData {
    // Affine models have an implicit bottom row [0, 0, 0, 1].
    // WGSL stores these three rows as the columns of a mat3x4.
    model_rows: [[f32; 4]; 3],
    // A WGSL mat3x3 has a 16-byte stride between columns.
    normal_x: [f32; 3],
    palette_slot: u32,
    normal_y: [f32; 3],
    padding_y: u32,
    normal_z: [f32; 3],
    padding_z: u32,
}

impl ObjectData {
    pub(crate) fn from_model(model: Mat4, palette_slot: u32) -> Option<Self> {
        let basis = Mat3::from_mat4(model);
        let det = basis.determinant();
        // A collapsed/singular transform has no well-defined normal transform.
        if !model.is_finite() || !det.is_finite() || det == 0.0 {
            return None;
        }
        let normal = basis.inverse().transpose();
        if !normal.is_finite() {
            return None;
        }
        Some(Self::from_normal_matrix(model, normal, palette_slot))
    }

    pub(crate) fn pack_validated(model: Mat4, palette_slot: u32) -> Self {
        let normal = Mat3::from_mat4(model).inverse().transpose();
        debug_assert!(
            model.is_finite() && normal.is_finite(),
            "the planner assigns IDs only to packable models"
        );
        Self::from_normal_matrix(model, normal, palette_slot)
    }

    fn from_normal_matrix(model: Mat4, normal: Mat3, palette_slot: u32) -> Self {
        let [a, b, c, _] = model.transpose().to_cols_array_2d();
        let [normal_x, normal_y, normal_z] = normal.to_cols_array_2d();
        Self {
            model_rows: [a, b, c],
            normal_x,
            palette_slot,
            normal_y,
            padding_y: 0,
            normal_z,
            padding_z: 0,
        }
    }

    pub(crate) fn set_palette_slot(&mut self, slot: u32) {
        self.palette_slot = slot;
    }

    // For ordinary transforms the inverse is guaranteed finite: each cross
    // product component is bounded by 2·10^16 and |1/det| by 10^12. Use the
    // exact legacy check for extreme scales instead of changing admissibility.
    pub(crate) fn is_packable(model: Mat4) -> bool {
        let basis = Mat3::from_mat4(model);
        let det = basis.determinant();
        if !model.is_finite() || !det.is_finite() || det == 0.0 {
            return false;
        }
        let max_axis = model
            .x_axis
            .abs()
            .max(model.y_axis.abs())
            .max(model.z_axis.abs())
            .max_element();
        (max_axis <= 1e8 && det.abs() >= 1e-12) || basis.inverse().is_finite()
    }

    pub(crate) fn model_matrix(&self) -> Mat4 {
        let [a, b, c] = self.model_rows;
        Mat4::from_cols_array_2d(&[a, b, c, [0.0, 0.0, 0.0, 1.0]]).transpose()
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PointData {
    position_range: [f32; 4],
    intensity: [f32; 4],
}

/// Storage buffers have at least one slot so the binding is valid even in an
/// empty scene; the frame uniform supplies the actual light count.
struct StorageBuffer {
    gpu: wgpu::Buffer,
    stride: u64,
    label: &'static str,
}

impl StorageBuffer {
    fn new(device: &wgpu::Device, stride: u64, label: &'static str) -> Self {
        Self {
            gpu: Self::allocate(device, stride, label),
            stride,
            label,
        }
    }

    fn allocate(device: &wgpu::Device, bytes: u64, label: &'static str) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn ensure_capacity(
        &mut self,
        device: &wgpu::Device,
        count: usize,
    ) -> Result<bool, RenderError> {
        let count = u32::try_from(count).map_err(|_| RenderError::Capacity(self.label))? as u64;
        if count <= self.gpu.size() / self.stride {
            return Ok(false);
        }
        let limits = device.limits();
        let max = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size)
            / self.stride;
        if count > max {
            return Err(RenderError::Capacity(self.label));
        }
        let capacity = count.next_power_of_two().min(max);
        self.gpu = Self::allocate(device, capacity * self.stride, self.label);
        Ok(true)
    }
}

struct HdrTarget {
    size: [u32; 2],
    samples: u32,
    resolved: wgpu::TextureView,
    multisampled: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    tonemap_group: wgpu::BindGroup,
    post: PostTargets,
}

impl HdrTarget {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        size: [u32; 2],
        samples: u32,
    ) -> Self {
        let view = |label, format, sample_count, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let resolved_usage = attachment | wgpu::TextureUsages::TEXTURE_BINDING;
        #[cfg(test)]
        let resolved_usage = resolved_usage | wgpu::TextureUsages::COPY_SRC;
        let resolved = view("linear HDR resolve", HDR, 1, resolved_usage);
        let multisampled =
            (samples != 1).then(|| view("multisampled HDR", HDR, samples, attachment));
        let depth = view("viewport depth", DEPTH, samples, attachment);
        let tonemap_group = texture_group(device, layout, &resolved);
        Self {
            size,
            samples,
            resolved,
            multisampled,
            depth,
            tonemap_group,
            post: PostTargets::default(),
        }
    }
}

fn texture_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    source: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tone map input"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(source),
        }],
    })
}

struct ScenePipelines {
    samples: u32,
    opaque: [wgpu::RenderPipeline; 8],
    mask: [wgpu::RenderPipeline; 8],
    blend: [wgpu::RenderPipeline; 8],
    terrain: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    particles: wgpu::RenderPipeline,
    grid: wgpu::RenderPipeline,
    overlay: wgpu::RenderPipeline,
    wire: wgpu::RenderPipeline,
}

struct Shaders {
    pbr: wgpu::ShaderModule,
    sky: wgpu::ShaderModule,
    grid: wgpu::ShaderModule,
}

struct Layouts {
    frame: wgpu::BindGroupLayout,
    material: wgpu::BindGroupLayout,
    terrain: wgpu::BindGroupLayout,
    picture: wgpu::BindGroupLayout,
    tone: wgpu::BindGroupLayout,
    scene_pipeline: wgpu::PipelineLayout,
    terrain_pipeline: wgpu::PipelineLayout,
    sky_pipeline: wgpu::PipelineLayout,
    particle_pipeline: wgpu::PipelineLayout,
    grid_pipeline: wgpu::PipelineLayout,
}

impl Layouts {
    fn new(device: &wgpu::Device, ibl: &wgpu::BindGroupLayout) -> Self {
        use wgpu::ShaderStages as Stages;
        let buffer = |binding, visibility, ty, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let uniform = wgpu::BufferBindingType::Uniform;
        let storage = wgpu::BufferBindingType::Storage { read_only: true };
        let frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene frame bindings"),
            entries: &[
                buffer(
                    0,
                    Stages::VERTEX_FRAGMENT,
                    uniform,
                    size_of::<Frame>() as u64,
                ),
                buffer(1, Stages::VERTEX, storage, size_of::<ObjectData>() as u64),
                buffer(2, Stages::FRAGMENT, storage, size_of::<PointData>() as u64),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: Stages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: Stages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                buffer(5, Stages::VERTEX, storage, size_of::<u32>() as u64),
                buffer(7, Stages::VERTEX, storage, size_of::<Mat4>() as u64),
            ],
        });
        let material = material_layout(device);
        let tone = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tone map bindings"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: Stages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let scene_pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("PBR material pipeline layout"),
            bind_group_layouts: &[Some(&frame), Some(&material), Some(ibl)],
            immediate_size: 0,
        });
        let terrain = terrain::material_layout(device);
        let terrain_pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("terrain PBR pipeline layout"),
            bind_group_layouts: &[Some(&frame), Some(&terrain), Some(ibl)],
            immediate_size: 0,
        });
        let sky_pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("HDR skybox pipeline layout"),
            // A hole at group 1 can leave group 2 bound under the mesh layout
            // when switching to the sky pipeline. Keep the sky groups contiguous.
            bind_group_layouts: &[Some(&frame), Some(ibl)],
            immediate_size: 0,
        });
        let picture = particles::picture_layout(device);
        let particle_pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle pipeline layout"),
            bind_group_layouts: &[Some(&frame), Some(&picture)],
            immediate_size: 0,
        });
        let grid_pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("editor grid pipeline layout"),
            bind_group_layouts: &[Some(&frame)],
            immediate_size: 0,
        });
        Self {
            frame,
            material,
            terrain,
            picture,
            tone,
            scene_pipeline,
            terrain_pipeline,
            sky_pipeline,
            particle_pipeline,
            grid_pipeline,
        }
    }
}

impl ScenePipelines {
    fn new(device: &wgpu::Device, layouts: &Layouts, shaders: &Shaders, samples: u32) -> Self {
        let make = |(vertex, fragment),
                    layout: &wgpu::PipelineLayout,
                    shader: &wgpu::ShaderModule,
                    geometry: &[Option<wgpu::VertexBufferLayout<'_>>],
                    primitive,
                    depth_stencil,
                    blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: geometry,
                },
                primitive,
                depth_stencil: Some(depth_stencil),
                multisample: wgpu::MultisampleState {
                    count: samples,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let depth = |write, compare| wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let mesh_pipelines = |fragment, blend: Option<wgpu::BlendState>| {
            std::array::from_fn(|index| {
                let skinned = index & 4 != 0;
                let mirrored = index & 2 != 0;
                let double_sided = index & 1 != 0;
                let vertex = if skinned { "vs_skinned" } else { "vs_main" };
                let layout = [Some(MeshVertex::layout()), Some(SkinVertexGpu::layout())];
                make(
                    (vertex, fragment),
                    &layouts.scene_pipeline,
                    &shaders.pbr,
                    &layout[..1 + usize::from(skinned)],
                    wgpu::PrimitiveState {
                        front_face: if mirrored {
                            wgpu::FrontFace::Cw
                        } else {
                            wgpu::FrontFace::Ccw
                        },
                        cull_mode: (!double_sided).then_some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth(blend.is_none(), wgpu::CompareFunction::Less),
                    blend,
                )
            })
        };
        let terrain = make(
            ("vs_terrain", "fs_terrain"),
            &layouts.terrain_pipeline,
            &shaders.pbr,
            &terrain::vertices(),
            wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth(true, wgpu::CompareFunction::Less),
            None,
        );
        let sky = make(
            ("vs_main", "fs_main"),
            &layouts.sky_pipeline,
            &shaders.sky,
            &[],
            wgpu::PrimitiveState::default(),
            depth(false, wgpu::CompareFunction::LessEqual),
            None,
        );
        let particles = make(
            ("vs_particle", "fs_particle"),
            &layouts.particle_pipeline,
            &shaders.sky,
            &[Some(particles::instances())],
            wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth(false, wgpu::CompareFunction::Less),
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let overlay_depth = depth(false, wgpu::CompareFunction::LessEqual);
        let surface_depth = wgpu::DepthStencilState {
            // Polygon depth is interpolated at the sample, like the ground;
            // line-list depth can instead come from a nearby point on the
            // line. On M4/Metal, −4 and −8 still left gaps; −16 through
            // −1024 passed at 1× and 4×, while −4096 with slope −2 drew
            // through the cube. Stay in the middle of the passing range.
            bias: wgpu::DepthBiasState {
                constant: -128,
                ..Default::default()
            },
            ..overlay_depth.clone()
        };
        let grid = make(
            ("vs_grid", "fs_grid"),
            &layouts.grid_pipeline,
            &shaders.grid,
            &[],
            wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            surface_depth.clone(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        const OVERLAY_ATTRS: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        let overlay = make(
            ("vs_overlay", "fs_overlay"),
            &layouts.grid_pipeline,
            &shaders.grid,
            &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<OverlayVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &OVERLAY_ATTRS,
            })],
            wgpu::PrimitiveState::default(),
            surface_depth,
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        const WIRE_ATTRS: [wgpu::VertexAttribute; 2] =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let wire = make(
            ("vs_main", "fs_main"),
            &layouts.grid_pipeline,
            &shaders.grid,
            &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<WireVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &WIRE_ATTRS,
            })],
            wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            overlay_depth,
            None,
        );
        Self {
            samples,
            opaque: mesh_pipelines("fs_opaque", None),
            mask: mesh_pipelines("fs_mask", None),
            blend: mesh_pipelines("fs_blend", Some(wgpu::BlendState::ALPHA_BLENDING)),
            terrain,
            sky,
            particles,
            grid,
            overlay,
            wire,
        }
    }
}

struct ToneMap {
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pipelines: HashMap<(wgpu::TextureFormat, bool), wgpu::RenderPipeline>,
}

impl ToneMap {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ACES fitted tone map"),
            source: wgpu::ShaderSource::Wgsl(TONEMAP_SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tone map pipeline layout"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        Self {
            shader,
            layout,
            pipelines: HashMap::new(),
        }
    }

    fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        group: &wgpu::BindGroup,
        target: PbrTarget<'_>,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let pipeline = self
            .pipelines
            .entry((target.format, target.transparent))
            .or_insert_with(|| {
                let entry = if target.transparent {
                    "fs_transparent_icon"
                } else if target.format.is_srgb() {
                    "fs_srgb_attachment"
                } else {
                    "fs_gamma_output"
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("tone map to final color attachment"),
                    layout: Some(&self.layout),
                    vertex: wgpu::VertexState {
                        module: &self.shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &self.shader,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target.format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ACES fitted tone map"),
            timestamp_writes,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Buffer references shared by the color and caster frame bind groups.
#[derive(Clone, Copy)]
pub(crate) struct SceneBuffers<'a> {
    pub(crate) frame: &'a wgpu::Buffer,
    pub(crate) objects: &'a wgpu::Buffer,
    pub(crate) instance_ids: &'a wgpu::Buffer,
    pub(crate) joint_palette: &'a wgpu::Buffer,
}

fn frame_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffers: SceneBuffers<'_>,
    points: &wgpu::Buffer,
    shadow: &ShadowMap,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene frame bind group"),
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
                binding: 2,
                resource: points.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&shadow.view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&shadow.comparison),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: buffers.instance_ids.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: buffers.joint_palette.as_entire_binding(),
            },
        ],
    })
}

/// Reuse CPU storage and allocate a GPU buffer only when the overlay is first
/// shown or its high-water vertex count grows.
#[derive(Default)]
struct ColliderWireOverlay {
    vertices: Vec<WireVertex>,
    buffer: Option<wgpu::Buffer>,
}

impl ColliderWireOverlay {
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &PbrFrame<'_>,
    ) -> Result<Option<u32>, RenderError> {
        if !frame.settings.collider_wireframe {
            return Ok(None);
        }
        collider_wire::collect_lines(frame.scene, frame.assets, &mut self.vertices);
        if self.vertices.is_empty() {
            return Ok(None);
        }
        const LABEL: &str = "collider wireframe";
        const STRIDE: u64 = size_of::<WireVertex>() as u64;
        debug_assert!(
            self.vertices.len().is_multiple_of(2),
            "wireframe vertices form pairs"
        );
        let count = u32::try_from(self.vertices.len()).map_err(|_| RenderError::Capacity(LABEL))?;
        let needed = u64::from(count) * STRIDE;
        if self
            .buffer
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed)
        {
            let limit = device.limits().max_buffer_size / STRIDE;
            if u64::from(count) > limit {
                return Err(RenderError::Capacity(LABEL));
            }
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(LABEL),
                size: u64::from(count).next_power_of_two().min(limit) * STRIDE,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buffer = self
            .buffer
            .as_ref()
            .expect("nonempty wireframe has a vertex buffer");
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.vertices));
        Ok(Some(count))
    }
}

struct CachedEnvironment {
    handle: Handle<EnvironmentMapData>,
    builtin: bool,
    baked: BakedEnvironment,
}

pub struct PbrRenderer {
    layouts: Layouts,
    shaders: Shaders,
    pipelines: ScenePipelines,
    tonemap: ToneMap,
    post: Option<PostEffects>,
    hdr: Option<HdrTarget>,
    four_samples_supported: bool,
    warned_msaa: bool,
    warned_directionals: bool,
    warned_environments: bool,
    ibl: IblBaker,
    environment: Option<CachedEnvironment>,
    frame_buffer: wgpu::Buffer,
    object_buffer: StorageBuffer,
    joint_palette: StorageBuffer,
    camera_id_buffer: StorageBuffer,
    shadow_id_buffer: StorageBuffer,
    point_buffer: StorageBuffer,
    frame_group: wgpu::BindGroup,
    shadow: ShadowMap,
    collider_wire: ColliderWireOverlay,
    /// Vertices of the translucent triangles over the scene and their count.
    overlay: Option<(wgpu::Buffer, u32)>,
    cache: GpuAssetCache,
    candidates: CandidateBuffer,
    world_bounds: WorldBounds,
    terrain: TerrainRender,
    particles: ParticleRender,
    has_encoded_frame: bool,
    visibility: Visibility,
    shadow_visibility: ShadowVisibility,
    #[cfg(test)]
    single_cascade_reference: bool,
    packing: FramePacking,
    points: Vec<PointData>,
    stats: RenderStats,
    timings: RenderTimings,
}

impl PbrRenderer {
    pub fn new(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        use wgpu::TextureFormatFeatureFlags as Flags;
        let hdr_features = adapter.get_texture_format_features(HDR);
        let depth_features = adapter.get_texture_format_features(DEPTH);
        let four_samples_supported = hdr_features
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            && depth_features
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            && hdr_features
                .flags
                .contains(Flags::MULTISAMPLE_X4 | Flags::MULTISAMPLE_RESOLVE)
            && depth_features.flags.contains(Flags::MULTISAMPLE_X4);

        let ibl = IblBaker::new(device);
        let layouts = Layouts::new(device, &ibl.layout);
        let shader = |label, source: &'static str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let shaders = Shaders {
            pbr: shader("metallic-roughness PBR", PBR_SHADER),
            sky: shader("HDR skybox", SKY_SHADER),
            grid: shader("unlit editor grid", include_str!("shaders/grid.wgsl")),
        };
        let pipelines = ScenePipelines::new(
            device,
            &layouts,
            &shaders,
            if four_samples_supported { 4 } else { 1 },
        );
        let tonemap = ToneMap::new(device, &layouts.tone);
        let object_buffer =
            StorageBuffer::new(device, size_of::<ObjectData>() as u64, "object transforms");
        let point_buffer =
            StorageBuffer::new(device, size_of::<PointData>() as u64, "point lights");
        let camera_id_buffer =
            StorageBuffer::new(device, size_of::<u32>() as u64, "camera instance ids");
        let shadow_id_buffer =
            StorageBuffer::new(device, size_of::<u32>() as u64, "shadow instance ids");
        let frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene frame uniform"),
            size: size_of::<Frame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let joint_palette = StorageBuffer::new(device, size_of::<Mat4>() as u64, "joint palettes");
        let buffers = SceneBuffers {
            frame: &frame_buffer,
            objects: &object_buffer.gpu,
            instance_ids: &camera_id_buffer.gpu,
            joint_palette: &joint_palette.gpu,
        };
        let shadow = ShadowMap::new(
            device,
            &layouts.material,
            SceneBuffers {
                instance_ids: &shadow_id_buffer.gpu,
                ..buffers
            },
        );
        let frame_group = frame_group(device, &layouts.frame, buffers, &point_buffer.gpu, &shadow);
        Self {
            layouts,
            shaders,
            pipelines,
            tonemap,
            post: None,
            hdr: None,
            four_samples_supported,
            warned_msaa: false,
            warned_directionals: false,
            warned_environments: false,
            ibl,
            environment: None,
            frame_buffer,
            object_buffer,
            joint_palette,
            camera_id_buffer,
            shadow_id_buffer,
            point_buffer,
            frame_group,
            shadow,
            collider_wire: ColliderWireOverlay::default(),
            overlay: None,
            cache: GpuAssetCache::new(device),
            candidates: CandidateBuffer::default(),
            world_bounds: WorldBounds::default(),
            terrain: TerrainRender::default(),
            particles: ParticleRender::default(),
            has_encoded_frame: false,
            visibility: Visibility::default(),
            shadow_visibility: ShadowVisibility::default(),
            #[cfg(test)]
            single_cascade_reference: false,
            packing: FramePacking::staged(),
            points: Vec::new(),
            stats: RenderStats::default(),
            timings: RenderTimings::default(),
        }
    }

    /// Lay translucent triangles over the scenes drawn from now on, in place of
    /// the previous ones. An empty list removes the layer.
    pub fn set_overlay(
        &mut self,
        device: &wgpu::Device,
        triangles: &[OverlayVertex],
    ) -> Result<(), RenderError> {
        const LABEL: &str = "scene overlay";
        self.overlay = None;
        if triangles.is_empty() {
            return Ok(());
        }
        let count = u32::try_from(triangles.len()).map_err(|_| RenderError::Capacity(LABEL))?;
        let bytes: &[u8] = bytemuck::cast_slice(triangles);
        if bytes.len() as u64 > device.limits().max_buffer_size {
            return Err(RenderError::Capacity(LABEL));
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(LABEL),
            contents: bytes,
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.overlay = Some((buffer, count));
        Ok(())
    }

    /// Call together with AssetServer::clear_non_builtin on a successful New/Load, never on Stop.
    pub fn clear_non_builtin(&mut self) {
        self.has_encoded_frame = false;
        self.cache.clear_non_builtin();
        self.terrain.clear();
        self.particles.clear();
        if self
            .environment
            .as_ref()
            .is_some_and(|entry| !entry.builtin)
        {
            self.environment = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_stats(&self) -> crate::cache::CacheStats {
        self.cache.stats()
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Scene render-pass sample count, including the fallback for unsupported 4× MSAA.
    pub fn sample_count(&self) -> u32 {
        self.pipelines.samples
    }

    pub fn cpu_timings(&self) -> RenderTimings {
        self.timings
    }

    /// Pick against the world bounds and transforms of the last encoded camera-visible meshes.
    pub fn pick_last_frame(&self, ray: PickingRay, assets: &AssetServer) -> Option<Entity> {
        self.pick_last_frame_hit(ray, assets)
            .map(|(entity, _)| entity)
    }

    /// As with selection, return the closest hit, plus its world distance from the
    /// ray's near-plane origin (usable with `PickingRay::point_at`).
    pub fn pick_last_frame_hit(
        &self,
        ray: PickingRay,
        assets: &AssetServer,
    ) -> Option<(Entity, f32)> {
        if !self.has_encoded_frame {
            return None;
        }
        let mut best = f32::INFINITY;
        let mut entity = None;
        for visible in &self.visibility.items {
            let candidate = &self.candidates.items[visible.candidate];
            let (candidate_entity, raw_mesh) = self.candidates.picking_meta[visible.candidate];
            if let Some(distance) = picking::candidate_distance(
                ray,
                visible.world_bounds,
                candidate.model,
                // Bind-pose triangles are not the triangles being drawn;
                // select against the conservative posed bounds instead.
                if self.packing.has_palette(visible.candidate) {
                    None
                } else {
                    assets.mesh(raw_mesh)
                },
                best,
            ) && distance < best
            {
                best = distance;
                entity = Some(candidate_entity);
            }
        }
        entity.map(|entity| (entity, best))
    }

    /// Per-frame unique preparations, shared object bytes, and pass ID bytes.
    pub fn packing_stats(&self) -> PackingSample {
        if !self.has_encoded_frame {
            return PackingSample::default();
        }
        self.packing
            .sample(self.stats.draw_calls, self.stats.shadow_draw_calls)
    }

    /// Legacy single-cascade comparison on the same array pipeline and shaders.
    #[cfg(test)]
    pub(crate) fn set_single_cascade_reference_for_test(&mut self, enabled: bool) {
        self.single_cascade_reference = enabled;
    }

    #[cfg(test)]
    pub(crate) fn terrain_chunk_uploads_for_test(&self) -> usize {
        self.terrain.chunk_uploads
    }

    /// Read linear lighting before the tone map when measuring shadow visibility.
    #[cfg(test)]
    pub(crate) fn resolved_hdr_for_test(&self) -> Option<&wgpu::Texture> {
        self.hdr.as_ref().map(|target| target.resolved.texture())
    }

    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: PbrFrame<'_>,
    ) -> Result<(), RenderError> {
        self.encode_with_timestamps(device, queue, encoder, frame, None)
    }

    pub fn encode_with_timestamps(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: PbrFrame<'_>,
        timestamps: Option<GpuTimestampFrame<'_>>,
    ) -> Result<(), RenderError> {
        self.has_encoded_frame = false;
        let samples = if frame.settings.msaa && self.four_samples_supported {
            4
        } else {
            1
        };
        if frame.settings.msaa && samples == 1 && !self.warned_msaa {
            self.warned_msaa = true;
            tracing::warn!("4x MSAA unavailable for the HDR/depth targets; using one sample");
        }
        if self.pipelines.samples != samples {
            self.pipelines = ScenePipelines::new(device, &self.layouts, &self.shaders, samples);
        }
        let size = frame.target.size;
        if self
            .hdr
            .as_ref()
            .is_none_or(|target| target.size != size || target.samples != samples)
        {
            self.hdr = Some(HdrTarget::new(device, &self.layouts.tone, size, samples));
        }

        let post = PostPlan::new(frame.post_process, size);
        let prep_start = Instant::now();
        let (environment_handle, intensity, map) =
            self.select_environment(frame.scene, frame.assets);
        let mut uniforms = collect_frame(
            frame.scene,
            frame.camera,
            frame.settings,
            FrameEnvironment {
                intensity,
                procedural: environment_handle == frame.assets.procedural_sky(),
            },
            frame.day_cycle,
            &mut self.points,
            &mut self.warned_directionals,
        )?;
        uniforms.fog_color_density = post.fog_color_density;
        uniforms.fog_start = post.fog_start;
        let candidate_start = Instant::now();
        let light_and_environment = candidate_start - prep_start;
        self.collect_candidates(frame.scene, frame.assets, frame.settings.parallel_culling);
        let terrain_bounds = self.terrain.collect(
            frame.scene,
            frame.assets,
            device,
            queue,
            encoder,
            &self.layouts.terrain,
        )?;
        let culling_start = Instant::now();
        let candidates = culling_start - candidate_start;
        let frustum = Frustum::from_view_projection(frame.camera.view_projection);
        let scene_bounds = self
            .world_bounds
            .prepare(&self.candidates.items, frame.settings.parallel_culling);
        let scene_bounds = match (scene_bounds, terrain_bounds) {
            (Some(meshes), Some(terrain)) => Aabb::new(
                meshes.min().min(terrain.min()),
                meshes.max().max(terrain.max()),
            ),
            (meshes, terrain) => meshes.or(terrain),
        };
        self.visibility.cull(
            self.world_bounds.as_slice(),
            frustum.as_ref(),
            frame.settings.parallel_culling,
        );
        let visible_terrain = self.terrain.camera_cull(frustum.as_ref());
        let camera_culling = culling_start.elapsed();
        let packing_start = Instant::now();

        let mut upload = UploadContext {
            device,
            queue,
            encoder,
            material_layout: &self.layouts.material,
        };
        // Compact in place to exactly the drawable camera-visible items, so a
        // pick need not test singular models again or allocate a second list.
        let mut drawable = 0;
        for index in 0..self.visibility.items.len() {
            let visible = self.visibility.items[index];
            let candidate = self.candidates.items[visible.candidate];
            let skin = (self.candidates.has_skin_columns
                && self.packing.needs_palette(visible.candidate))
            .then(|| self.candidates.picking_meta[visible.candidate].0)
            .and_then(|entity| frame.scene.render_skin_pose(entity));
            if self.packing.add_camera(
                visible.candidate,
                candidate.model,
                candidate.key.mirrored,
                || {
                    visible
                        .world_bounds
                        .center()
                        .distance_squared(frame.camera.position)
                },
                skin.as_deref().map_or(&[], |pose| pose.palette()),
                |raw| prepare_pair(&mut self.cache, &mut upload, frame.assets, raw),
            )? {
                self.visibility.items[drawable] = visible;
                drawable += 1;
            }
        }
        self.visibility.items.truncate(drawable);
        self.particles.prepare(
            &mut upload,
            &self.layouts.picture,
            &mut self.cache,
            (frame.scene, frame.assets, frame.camera.position),
        )?;

        // Both independent passes refer to a common object slot by a compact
        // u32 index; the overlapping camera/shadow set is packed only once.
        let visible_objects = drawable + visible_terrain;
        let (shadow_culling, terrain_casters) =
            self.prepare_shadows(device, queue, encoder, &frame, &mut uniforms, scene_bounds)?;
        let shadow_casters = self.packing.unique_shadow_casters + terrain_casters;
        let packing = packing_start.elapsed().saturating_sub(shadow_culling);
        let sorting_start = Instant::now();
        if !self.packing.uses_staging() {
            self.packing.finish();
        }
        let sorting = sorting_start.elapsed();
        let upload_start = Instant::now();

        let [object_count, camera_id_count, shadow_id_count] = self.packing.counts();
        let objects_grew = self.object_buffer.ensure_capacity(device, object_count);
        let points_grew = self.point_buffer.ensure_capacity(device, self.points.len());
        let camera_ids_grew = self
            .camera_id_buffer
            .ensure_capacity(device, camera_id_count);
        let shadow_ids_grew = self
            .shadow_id_buffer
            .ensure_capacity(device, shadow_id_count);
        let palette_grew = self
            .joint_palette
            .ensure_capacity(device, self.packing.joints.len());
        let buffers = SceneBuffers {
            frame: &self.frame_buffer,
            objects: &self.object_buffer.gpu,
            instance_ids: &self.camera_id_buffer.gpu,
            joint_palette: &self.joint_palette.gpu,
        };
        if matches!(objects_grew, Ok(true))
            || matches!(points_grew, Ok(true))
            || matches!(camera_ids_grew, Ok(true))
            || matches!(palette_grew, Ok(true))
        {
            self.frame_group = frame_group(
                device,
                &self.layouts.frame,
                buffers,
                &self.point_buffer.gpu,
                &self.shadow,
            );
        }
        if matches!(objects_grew, Ok(true))
            || matches!(shadow_ids_grew, Ok(true))
            || matches!(palette_grew, Ok(true))
        {
            self.shadow.rebind(
                device,
                SceneBuffers {
                    instance_ids: &self.shadow_id_buffer.gpu,
                    ..buffers
                },
            );
        }
        objects_grew?;
        points_grew?;
        camera_ids_grew?;
        shadow_ids_grew?;
        palette_grew?;
        // Intensity is applied at shading time: changing it does not alter either
        // convolution, and an otherwise unchanged frame does no bake work.
        if self
            .environment
            .as_ref()
            .is_none_or(|entry| entry.handle != environment_handle)
        {
            self.environment = Some(CachedEnvironment {
                handle: environment_handle,
                builtin: environment_handle == frame.assets.procedural_sky(),
                baked: self.ibl.bake(device, queue, encoder, map)?,
            });
        }
        let environment = self
            .environment
            .as_ref()
            .expect("an environment is baked before encoding the scene");
        queue.write_buffer(&self.frame_buffer, 0, bytemuck::bytes_of(&uniforms));
        if !self.points.is_empty() {
            queue.write_buffer(
                &self.point_buffer.gpu,
                0,
                bytemuck::cast_slice(&self.points),
            );
        }
        if !self.packing.joints.is_empty() {
            queue.write_buffer(
                &self.joint_palette.gpu,
                0,
                bytemuck::cast_slice(&self.packing.joints),
            );
        }
        let buffers = [
            &self.object_buffer.gpu,
            &self.camera_id_buffer.gpu,
            &self.shadow_id_buffer.gpu,
        ];
        let staged = if self.packing.uses_staging() {
            self.packing.upload_staged(
                queue,
                buffers,
                |id| self.candidates.items[id].model,
                frame.settings.parallel_culling,
            )?
        } else {
            self.packing.upload_buffered(queue, buffers);
            crate::staging::StageFillTimings::default()
        };

        self.terrain.upload_positions(device, queue)?;
        let wire = self.collider_wire.prepare(device, queue, &frame)?;
        let buffer_stages = BufferPreparationTimings {
            light_and_environment,
            candidates,
            packing: packing + staged.packing,
            sorting: sorting + staged.sorting,
            upload: upload_start
                .elapsed()
                .saturating_sub(staged.packing + staged.sorting),
        };

        let mask = self.packing.shadow_map_mask() | self.terrain.shadow_mask();
        let shadow_draw_calls = if mask == 0 {
            0
        } else {
            let first = mask.trailing_zeros() as usize;
            let last = (u8::BITS - 1 - mask.leading_zeros()) as usize;
            self.packing
                .shadow_layers
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(layer, draws)| {
                    self.shadow.encode(
                        encoder,
                        ShadowLayerDraws {
                            layer,
                            // ensure_capacity validated the aggregate ID count fits u32.
                            first_instance: draws.first_instance as u32,
                            opaque: &draws.opaque,
                            masked: &draws.masked,
                        },
                        &self.cache,
                        &self.terrain,
                        timestamps
                            .and_then(|frame| frame.shadow_boundary(layer == first, layer == last)),
                    )
                })
                .sum()
        };

        let hdr = self
            .hdr
            .as_ref()
            .expect("HDR targets were allocated for the current frame");
        let draw_calls = {
            let resolve = hdr.multisampled.is_some();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("linear HDR scene"),
                timestamp_writes: timestamps.map(|frame| frame.pass(GpuTimestampPass::Main)),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: hdr.multisampled.as_ref().unwrap_or(&hdr.resolved),
                    depth_slice: None,
                    resolve_target: resolve.then_some(&hdr.resolved),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(if frame.target.transparent {
                            wgpu::Color::TRANSPARENT
                        } else {
                            wgpu::Color::BLACK
                        }),
                        store: if resolve {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &hdr.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            // The three logical geometry passes share these HDR attachments so MSAA
            // resolves only once, after transparency has been composited in linear space.
            let opaque_calls = self.draw_meshes(
                &mut pass,
                &self.pipelines.opaque,
                &environment.baked.bind_group,
                self.packing.opaque.runs(0),
            );
            // The total packed object count was validated against u32 and the GPU limits.
            let masked_start = self.packing.opaque.len() as u32;
            let blend_start = masked_start + self.packing.masked.len() as u32;
            let mask_calls = self.draw_meshes(
                &mut pass,
                &self.pipelines.mask,
                &environment.baked.bind_group,
                self.packing.masked.runs(masked_start),
            );
            let terrain_calls = self.terrain.draw_color(
                &mut pass,
                &self.pipelines.terrain,
                &self.frame_group,
                &environment.baked.bind_group,
            );
            if !frame.target.transparent {
                pass.set_pipeline(&self.pipelines.sky);
                pass.set_bind_group(0, &self.frame_group, &[]);
                pass.set_bind_group(1, &environment.baked.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            if frame.settings.grid {
                pass.set_pipeline(&self.pipelines.grid);
                pass.set_bind_group(0, &self.frame_group, &[]);
                pass.draw(0..4, 0..1);
            }
            let blend_calls = self.draw_meshes(
                &mut pass,
                &self.pipelines.blend,
                &environment.baked.bind_group,
                self.packing
                    .blended
                    .iter()
                    .enumerate()
                    .map(|(index, draw)| {
                        let instance = blend_start + index as u32;
                        (draw.item.key, instance..instance + 1)
                    }),
            );
            self.particles
                .draw(&mut pass, &self.pipelines.particles, &self.frame_group);
            if frame.settings.overlay
                && let Some((buffer, count)) = &self.overlay
            {
                pass.set_pipeline(&self.pipelines.overlay);
                pass.set_bind_group(0, &self.frame_group, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*count, 0..1);
            }
            if let Some(count) = wire {
                let buffer = self
                    .collider_wire
                    .buffer
                    .as_ref()
                    .expect("prepared wireframe has a vertex buffer");
                // Draw after transparency with the unbiased unlit line pipeline.
                // This is editor state, not a geometry draw in the scene stats.
                pass.set_pipeline(&self.pipelines.wire);
                pass.set_bind_group(0, &self.frame_group, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..count, 0..1);
            }
            opaque_calls + mask_calls + terrain_calls + blend_calls
        };
        if post.styled_output() {
            let hdr = self
                .hdr
                .as_mut()
                .expect("HDR targets were allocated for the current frame");
            self.post
                .get_or_insert_with(|| PostEffects::new(device))
                .encode(
                    device,
                    queue,
                    encoder,
                    &mut hdr.post,
                    StyledFrame {
                        hdr: &hdr.resolved,
                        target: frame.target,
                        plan: post,
                        timestamps,
                    },
                );
        } else {
            self.tonemap.encode(
                device,
                encoder,
                &hdr.tonemap_group,
                frame.target,
                timestamps.map(|frame| frame.pass(GpuTimestampPass::Tonemap)),
            );
        }
        self.stats = RenderStats {
            visible_objects,
            draw_calls,
            shadow_casters,
            shadow_draw_calls,
        };
        self.timings = RenderTimings {
            camera_culling,
            shadow_culling,
            buffer_preparation: buffer_stages.total(),
            buffer_stages,
        };
        self.has_encoded_frame = true;
        Ok(())
    }

    fn prepare_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &PbrFrame<'_>,
        uniforms: &mut Frame,
        bounds: Option<Aabb>,
    ) -> Result<(Duration, usize), RenderError> {
        let distance = frame.settings.shadow_distance;
        let sun_direction = Vec4::from_array(uniforms.sun_direction).truncate();
        let illuminance = Vec4::from_array(uniforms.sun_illuminance).truncate();
        if !distance.is_finite()
            || distance <= 0.0
            || illuminance.max_element() <= 0.0
            || uniforms.sun_direction[3] <= 0.0
        {
            return Ok((Duration::ZERO, 0));
        }
        let culling_start = Instant::now();
        let cascades = || {
            fit_directional_cascades(
                frame.camera,
                sun_direction,
                distance,
                frame.settings.shadow_split_lambda,
                bounds,
                shadow::RESOLUTION,
            )
        };
        #[cfg(test)]
        let (fit, active_layers) = if self.single_cascade_reference {
            (
                crate::shadow_math::fit_directional_reference(
                    frame.camera,
                    sun_direction,
                    distance,
                    bounds,
                    shadow::RESOLUTION,
                ),
                1,
            )
        } else {
            (cascades(), CASCADE_COUNT)
        };
        #[cfg(not(test))]
        let (fit, active_layers) = (cascades(), CASCADE_COUNT);
        let Some(fit) = fit else {
            return Ok((culling_start.elapsed(), 0));
        };

        // Query every cascade from the full render candidate list. The mask
        // lets a caster reuse one object matrix and one prepared asset pair.
        let frusta = fit.cascades.each_ref().map(|cascade| cascade.frustum);
        self.shadow_visibility.cull(
            self.world_bounds.as_slice(),
            &frusta[..active_layers],
            frame.settings.parallel_culling,
        );
        let terrain_casters = self.terrain.shadow_cull(&frusta[..active_layers]);
        let shadow_culling = culling_start.elapsed();
        let mut upload = UploadContext {
            device,
            queue,
            encoder,
            material_layout: &self.layouts.material,
        };
        for visible in &self.shadow_visibility.items {
            let candidate = self.candidates.items[visible.candidate];
            let skin = (self.candidates.has_skin_columns
                && self.packing.needs_palette(visible.candidate))
            .then(|| self.candidates.picking_meta[visible.candidate].0)
            .and_then(|entity| frame.scene.render_skin_pose(entity));
            self.packing.add_shadow(
                visible.candidate,
                candidate.model,
                candidate.key.mirrored,
                visible.mask,
                skin.as_deref().map_or(&[], |pose| pose.palette()),
                |raw| prepare_pair(&mut self.cache, &mut upload, frame.assets, raw),
            )?;
        }
        uniforms.shadow_view_projections = fit
            .cascades
            .each_ref()
            .map(|cascade| cascade.view_projection.to_cols_array_2d());
        uniforms.shadow_cascade_end = std::array::from_fn(|i| fit.splits[i + 1]);
        uniforms.shadow_blend_start = fit.blend_starts;
        uniforms.shadow_bias = fit.cascades.each_ref().map(|cascade| {
            [
                cascade.texel_world_size,
                cascade.depth_scale,
                0.5 * cascade.texel_world_size * shadow::RESOLUTION as f32,
                0.0,
            ]
        });
        uniforms.shadow_view_forward = fit.forward.extend(fit.splits[0]).to_array();
        uniforms.shadow_options = [
            active_layers as u32,
            u32::from(frame.settings.shadow_debug_cascades),
            u32::from(self.packing.shadow_map_mask() | self.terrain.shadow_mask()),
            0,
        ];
        Ok((shadow_culling, terrain_casters))
    }

    fn draw_meshes(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipelines: &[wgpu::RenderPipeline; 8],
        ibl_group: &wgpu::BindGroup,
        draws: impl Iterator<Item = (DrawKey, Range<u32>)>,
    ) -> usize {
        let mut previous_pipeline = None;
        let mut calls = 0;
        for (key, instances) in draws {
            let mesh = self
                .cache
                .mesh(key.mesh)
                .expect("prepared draw's mesh is in the GPU cache");
            let material = self
                .cache
                .material(key.material)
                .expect("prepared draw's material is in the GPU cache");
            // The second pair of variants changes front-face classification
            // even without culling, so double-sided shading flips the correct normal.
            let pipeline = 4 * usize::from(mesh.skin_buffer.is_some())
                + 2 * usize::from(key.mirrored)
                + usize::from(material.double_sided);
            if previous_pipeline != Some(pipeline) {
                pass.set_pipeline(&pipelines[pipeline]);
                pass.set_bind_group(0, &self.frame_group, &[]);
                pass.set_bind_group(2, ibl_group, &[]);
                previous_pipeline = Some(pipeline);
            }
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            if let Some(skin) = &mesh.skin_buffer {
                pass.set_vertex_buffer(1, skin.slice(..));
            }
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, instances);
            calls += 1;
        }
        calls
    }

    fn collect_candidates(&mut self, scene: &Scene, assets: &AssetServer, parallel: bool) {
        self.candidates
            .collect(scene, assets, parallel, &mut self.packing);
    }

    fn select_environment<'a>(
        &mut self,
        scene: &Scene,
        assets: &'a AssetServer,
    ) -> (Handle<EnvironmentMapData>, f32, &'a EnvironmentMapData) {
        let mut selected = None;
        scene.visit_render_environments(|environment| {
            if selected.is_none() {
                selected = Some((environment.map, environment.intensity));
            } else if !self.warned_environments {
                self.warned_environments = true;
                tracing::warn!("Multiple environments; only the first in hierarchy order is used");
            }
        });
        let sky = assets.procedural_sky();
        let (handle, intensity) =
            selected.unwrap_or((sky, EnvironmentComponent::DEFAULT_INTENSITY));
        if let Some(map) = assets.environment_map(handle) {
            (handle, intensity, map)
        } else {
            let map = assets
                .environment_map(sky)
                .expect("the procedural sky is an immutable built-in asset");
            (sky, intensity, map)
        }
    }

    #[cfg(test)]
    pub(crate) fn tonemap_for_test(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &ViewportTarget,
    ) {
        let group = texture_group(device, &self.layouts.tone, source);
        self.tonemap
            .encode(device, encoder, &group, target.into(), None);
    }
}

#[derive(Clone, Copy)]
struct FrameEnvironment {
    intensity: f32,
    procedural: bool,
}

fn collect_frame(
    scene: &Scene,
    camera: ViewportCamera,
    settings: ViewportSettings,
    environment: FrameEnvironment,
    day_cycle: Option<DayCycleSample>,
    points: &mut Vec<PointData>,
    warned_directionals: &mut bool,
) -> Result<Frame, RenderError> {
    points.clear();
    let mut sun = None;
    scene.visit_render_lights(|pose, light| match light.kind {
        LightKind::Directional => {
            if sun.is_none() {
                let direction = pose.0.transform_vector3(Vec3::NEG_Z).normalize_or_zero();
                sun = Some((direction, light.color * light.intensity));
            } else if !*warned_directionals {
                *warned_directionals = true;
                tracing::warn!(
                    "Multiple directional lights; only the first in hierarchy order is used"
                );
            }
        }
        LightKind::Point { range } if range.is_finite() && range > 0.0 => {
            points.push(PointData {
                position_range: pose.0.w_axis.truncate().extend(range).to_array(),
                intensity: (light.color * light.intensity).extend(0.0).to_array(),
            });
        }
        LightKind::Point { .. } => {}
    });
    // A supplied sample belongs to the first directional light selected above.
    // Leaving the light out of the scene also removes the cycle from this frame.
    let day_cycle = sun.and(day_cycle);
    let (direction, illuminance) = day_cycle.map_or_else(
        || sun.unwrap_or((Vec3::NEG_Z, Vec3::ZERO)),
        |sample| (sample.direction, sample.color * sample.illuminance),
    );
    let [intensity, sun_weight, procedural_cycle] =
        day_cycle.map_or([environment.intensity, 0.0, 0.0], |sample| {
            [
                (environment.intensity * sample.environment).min(f32::MAX),
                sample.sun_weight,
                if environment.procedural { 1.0 } else { 0.0 },
            ]
        });
    let shadow_strength = day_cycle.map_or(1.0, |sample| sample.shadow_strength);
    let count = u32::try_from(points.len()).map_err(|_| RenderError::Capacity("point lights"))?;
    let exposure = 1.0 / (1.2 * settings.ev100.exp2());
    Ok(Frame {
        view_projection: camera.view_projection.to_cols_array_2d(),
        inverse_view_projection: camera.view_projection.inverse().to_cols_array_2d(),
        eye_exposure: camera.position.extend(exposure).to_array(),
        sun_direction: direction.extend(shadow_strength).to_array(),
        sun_illuminance: illuminance.extend(0.0).to_array(),
        environment: [
            intensity,
            IblBaker::SPECULAR_MAX_LOD,
            sun_weight,
            procedural_cycle,
        ],
        counts: [count, 0, 0, 0],
        shadow_view_projections: [Mat4::IDENTITY.to_cols_array_2d(); CASCADE_COUNT],
        shadow_cascade_end: [0.0; 4],
        shadow_blend_start: [0.0; 4],
        shadow_bias: [[0.0; 4]; CASCADE_COUNT],
        shadow_view_forward: [0.0; 4],
        shadow_options: [0; 4],
        fog_color_density: [0.0; 4],
        fog_start: [0.0; 4],
    })
}

fn prepare_pair(
    cache: &mut GpuAssetCache,
    upload: &mut UploadContext<'_>,
    assets: &AssetServer,
    raw: RawPair,
) -> Result<RawPair, RenderError> {
    let (mesh, material) = cache.prepare(upload, assets, raw.mesh, raw.material)?;
    Ok(RawPair { mesh, material })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::mem::offset_of;

    use super::*;
    use crate::cache::MaterialUniform;

    pub(crate) fn verify_shader_layout(
        source: &str,
        name: &str,
        size: usize,
        alignment: usize,
        fields: &[(&str, usize)],
    ) -> anyhow::Result<()> {
        let module = naga::front::wgsl::parse_str(source)?;
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx())?;
        let (handle, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some(name))
            .ok_or_else(|| anyhow::anyhow!("shader does not declare {name}"))?;
        let naga::TypeInner::Struct { members, .. } = &ty.inner else {
            anyhow::bail!("{name} is not a WGSL struct");
        };
        let layout = layouter[handle];
        assert_eq!(layout.size as usize, size, "{name} size");
        assert_eq!(
            Some(layout.alignment),
            naga::proc::Alignment::new(alignment as u32),
            "{name} alignment"
        );
        assert_eq!(members.len(), fields.len(), "{name} fields");
        for (member, &(field, offset)) in members.iter().zip(fields) {
            assert_eq!(member.name.as_deref(), Some(field));
            assert_eq!(member.offset as usize, offset, "{name}.{field}");
        }
        Ok(())
    }

    #[test]
    fn warmed_day_cycle_frame_preparation_does_not_allocate() -> anyhow::Result<()> {
        let mut scene = Scene::new();
        let directional = scene.spawn()?;
        scene.set_light(directional, engine_scene::LightComponent::default())?;
        scene.set_day_cycle(directional, engine_scene::DayCycle::default())?;
        for _ in 0..24 {
            let point = scene.spawn()?;
            scene.set_light(point, engine_scene::LightComponent::point())?;
        }
        scene.propagate_transforms();
        let mut points = Vec::new();
        let mut warned_directionals = false;
        let environment = FrameEnvironment {
            intensity: 400.0,
            procedural: true,
        };
        let camera = ViewportCamera {
            view_projection: Mat4::IDENTITY,
            position: Vec3::ZERO,
        };
        let mut prepare = |seconds: f64| {
            let sample = scene
                .day_cycle_sample(directional, seconds)
                .expect("fixture light has a valid day cycle");
            collect_frame(
                &scene,
                camera,
                ViewportSettings::default(),
                environment,
                Some(sample),
                &mut points,
                &mut warned_directionals,
            )
        };

        // Warm both the point-light buffer and the render entity cache.
        let _ = prepare(0.0)?;
        for minute in 0..96 {
            let (frame, counts) = crate::allocation_scope::measure(|| {
                std::hint::black_box(prepare(f64::from(minute) * 900.0))
            });
            assert_eq!(frame?.counts[0], 24);
            assert_eq!(counts, (0, 0), "warm frame at a changed clock reading");
        }
        let midnight = prepare(0.0)?;
        let noon = prepare(12.0 * 3600.0)?;
        assert!(noon.environment[0] > midnight.environment[0]);
        assert_ne!(noon.sun_direction[..3], midnight.sun_direction[..3]);
        assert_eq!(noon.environment[3], 1.0);
        Ok(())
    }

    #[test]
    fn wgsl_uniform_and_storage_layouts_match_host_types() -> anyhow::Result<()> {
        macro_rules! verify_struct {
            ($source:expr, $ty:ty, $($field:ident),+ $(,)?) => {
                verify_shader_layout($source, stringify!($ty), size_of::<$ty>(), align_of::<$ty>(), &[
                    $((stringify!($field), offset_of!($ty, $field))),+
                ])?
            };
        }
        for source in [PBR_SHADER, SKY_SHADER, shadow::SHADER] {
            verify_struct!(
                source,
                Frame,
                view_projection,
                inverse_view_projection,
                eye_exposure,
                sun_direction,
                sun_illuminance,
                environment,
                counts,
                shadow_view_projections,
                shadow_cascade_end,
                shadow_blend_start,
                shadow_bias,
                shadow_view_forward,
                shadow_options,
                fog_color_density,
                fog_start
            );
        }
        verify_struct!(PBR_SHADER, PointData, position_range, intensity);
        assert_eq!(size_of::<ObjectData>(), 96);
        for source in [PBR_SHADER, shadow::SHADER] {
            verify_struct!(
                source,
                ObjectData,
                model_rows,
                normal_x,
                palette_slot,
                normal_y,
                padding_y,
                normal_z,
                padding_z
            );
            verify_struct!(
                source,
                MaterialUniform,
                base_color,
                emissive_metallic,
                roughness_unlit,
                normal_occlusion_alpha
            );
        }
        Ok(())
    }

    #[test]
    fn instance_id_shader_arrays_have_the_host_u32_stride() -> anyhow::Result<()> {
        for source in [PBR_SHADER, shadow::SHADER] {
            let module = naga::front::wgsl::parse_str(source)?;
            let (_, storage) = module
                .global_variables
                .iter()
                .find(|(_, variable)| {
                    variable
                        .binding
                        .as_ref()
                        .is_some_and(|binding| binding.group == 0 && binding.binding == 5)
                })
                .ok_or_else(|| anyhow::anyhow!("shader is missing the instance ids binding"))?;
            let naga::TypeInner::Array { base, stride, .. } = &module.types[storage.ty].inner
            else {
                anyhow::bail!("instance ids must be a WGSL storage array");
            };
            assert_eq!(*stride as usize, size_of::<u32>());
            assert_eq!(
                module.types[*base].inner,
                naga::TypeInner::Scalar(naga::Scalar::U32)
            );
        }
        Ok(())
    }

    #[test]
    fn inverse_transpose_preserves_orthogonality_after_nonuniform_scaling() {
        let linear = Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 2.0, 5.0),
            glam::Quat::from_rotation_y(0.37),
            Vec3::ONE,
        );
        let data = ObjectData::from_model(linear, 0)
            .expect("nonzero scale has an invertible normal transform");
        let normal = Mat3::from_cols_array_2d(&[data.normal_x, data.normal_y, data.normal_z]);
        let transformed_normal = normal * Vec3::new(1.0, -1.0, 0.0);
        assert!(
            transformed_normal
                .dot(linear.transform_vector3(Vec3::new(1.0, 1.0, 0.0)))
                .abs()
                < 1e-5
        );
        assert!(ObjectData::from_model(Mat4::from_scale(Vec3::new(0.0, 1.0, 1.0)), 0).is_none());
    }

    #[test]
    fn compact_model_round_trips_affine_reflection_and_shear() {
        // A rotated child of a nonuniformly scaled parent produces shear.
        let model = Mat4::from_scale(Vec3::new(-0.7, 1.25, 2.2))
            * Mat4::from_rotation_y(0.37)
            * Mat4::from_translation(Vec3::new(2.0, -3.0, 7.0));
        let packed = ObjectData::from_model(model, 0)
            .expect("the affine reflection has an invertible normal transform");
        assert_eq!(packed.model_matrix(), model);
    }
}
