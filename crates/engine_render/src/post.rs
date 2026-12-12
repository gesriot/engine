//! Cached HDR bright-pass pyramid and camera grading. The unstylized tone map
//! never enters this code path, and neither path draws the game UI.

use std::{collections::HashMap, mem::size_of};

use crate::{
    GpuTimestampFrame,
    pbr::{HDR, PbrTarget},
    post_plan::{PostPlan, PostUniform, Pyramid},
};

const SHADER: &str = concat!(
    include_str!("shaders/color.wgsl"),
    "\n",
    include_str!("shaders/tonemap.wgsl"),
    "\n",
    include_str!("shaders/post.wgsl"),
);

#[derive(Default)]
pub(crate) struct PostTargets {
    grading_only: Option<wgpu::BindGroup>,
    bloom: Option<BloomTargets>,
}

struct BloomTargets {
    down: Vec<Step>,
    up: Vec<Step>,
    output: wgpu::BindGroup,
}

struct Step {
    target: wgpu::TextureView,
    input: wgpu::BindGroup,
}

pub(crate) struct StyledFrame<'a> {
    pub(crate) hdr: &'a wgpu::TextureView,
    pub(crate) target: PbrTarget<'a>,
    pub(crate) plan: PostPlan,
    pub(crate) timestamps: Option<GpuTimestampFrame<'a>>,
}

pub(crate) struct PostEffects {
    group_layout: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    extract: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    tone: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    params: wgpu::Buffer,
    last_params: Option<PostUniform>,
    sampler: wgpu::Sampler,
}

impl PostEffects {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: fragment,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post-process textures and settings"),
            entries: &[
                texture(0),
                texture(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: fragment,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<PostUniform>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post-process pipeline layout"),
            bind_group_layouts: &[Some(&group_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom and camera grading"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let extract = make_pipeline(device, &layout, &shader, "fs_extract", HDR);
        let down = make_pipeline(device, &layout, &shader, "fs_down", HDR);
        let up = make_pipeline(device, &layout, &shader, "fs_up", HDR);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear clamp (bloom)"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post-process frame settings"),
            size: size_of::<PostUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            group_layout,
            layout,
            shader,
            extract,
            down,
            up,
            tone: HashMap::new(),
            params,
            last_params: None,
            sampler,
        }
    }

    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        cache: &mut PostTargets,
        frame: StyledFrame<'_>,
    ) {
        let plan = frame.plan;
        if self.last_params != Some(plan.uniforms) {
            queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&plan.uniforms));
            self.last_params = Some(plan.uniforms);
        }
        let prepared = self.prepare(device, cache, frame.hdr, frame.target.format, plan.pyramid);
        prepared.visit(frame.target.view, |step| {
            let time = frame.timestamps.and_then(|frame| {
                (step.first || step.last).then(|| frame.tonemap_boundary(step.first, step.last))
            });
            draw(
                encoder,
                step.label,
                step.pipeline,
                step.input,
                step.target,
                time,
            );
        });
    }

    fn prepare<'a>(
        &'a mut self,
        device: &wgpu::Device,
        cache: &'a mut PostTargets,
        hdr: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        pyramid: Pyramid,
    ) -> PreparedPost<'a> {
        let bloom = if pyramid.levels().is_empty() {
            None
        } else {
            // The cache belongs to the resolved HDR target. When it changes
            // size, the views and their bindings are rebuilt once, not per frame.
            Some(
                &*cache
                    .bloom
                    .get_or_insert_with(|| self.allocate_pyramid(device, hdr, pyramid)),
            )
        };
        let group = if let Some(bloom) = bloom {
            &bloom.output
        } else {
            cache
                .grading_only
                .get_or_insert_with(|| self.bind(device, hdr, hdr))
        };
        let tone = self.tone.entry(format).or_insert_with(|| {
            let fragment = if format.is_srgb() {
                "fs_styled_srgb"
            } else {
                "fs_styled_gamma"
            };
            make_pipeline(device, &self.layout, &self.shader, fragment, format)
        });
        PreparedPost {
            pyramid,
            bloom,
            extract: &self.extract,
            down: &self.down,
            up: &self.up,
            tone,
            group,
        }
    }

    fn allocate_pyramid(
        &self,
        device: &wgpu::Device,
        hdr: &wgpu::TextureView,
        plan: Pyramid,
    ) -> BloomTargets {
        let mut down: Vec<Step> = Vec::with_capacity(plan.levels().len());
        for &size in plan.levels() {
            let source = down.last().map_or(hdr, |step| &step.target);
            down.push(Step {
                target: level_texture(device, size),
                input: self.bind(device, source, source),
            });
        }
        let deepest = &down
            .last()
            .expect("an active bloom plan has at least one level")
            .target;
        let mut up: Vec<Step> = Vec::with_capacity(down.len() - 1);
        for index in plan.up() {
            let coarse = up.last().map_or(deepest, |step| &step.target);
            up.push(Step {
                target: level_texture(device, plan.levels()[index]),
                input: self.bind(device, &down[index].target, coarse),
            });
        }
        let bloom = up.last().map_or(deepest, |step| &step.target);
        let output = self.bind(device, hdr, bloom);
        BloomTargets { down, up, output }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        base: &wgpu::TextureView,
        coarse: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post-process input"),
            layout: &self.group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(base),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(coarse),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.params.as_entire_binding(),
                },
            ],
        })
    }
}

struct PreparedPost<'a> {
    pyramid: Pyramid,
    bloom: Option<&'a BloomTargets>,
    extract: &'a wgpu::RenderPipeline,
    down: &'a wgpu::RenderPipeline,
    up: &'a wgpu::RenderPipeline,
    tone: &'a wgpu::RenderPipeline,
    group: &'a wgpu::BindGroup,
}

struct Pass<'a> {
    label: &'static str,
    pipeline: &'a wgpu::RenderPipeline,
    input: &'a wgpu::BindGroup,
    target: &'a wgpu::TextureView,
    first: bool,
    last: bool,
}

impl PreparedPost<'_> {
    fn visit(&self, output: &wgpu::TextureView, mut visit: impl FnMut(Pass<'_>)) {
        if let Some(bloom) = self.bloom {
            for index in self.pyramid.down() {
                let step = &bloom.down[index];
                visit(Pass {
                    label: "bloom down",
                    pipeline: if index == 0 { self.extract } else { self.down },
                    input: &step.input,
                    target: &step.target,
                    first: index == 0,
                    last: false,
                });
            }
            for (step, _) in bloom.up.iter().zip(self.pyramid.up()) {
                visit(Pass {
                    label: "bloom up",
                    pipeline: self.up,
                    input: &step.input,
                    target: &step.target,
                    first: false,
                    last: false,
                });
            }
        }
        visit(Pass {
            label: "styled tone map",
            pipeline: self.tone,
            input: self.group,
            target: output,
            first: self.bloom.is_none(),
            last: true,
        });
    }
}

fn level_texture(device: &wgpu::Device, size: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("HDR bloom level"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn draw(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    target: &wgpu::TextureView,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes,
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
#[path = "../tests/support/allocation_scope.rs"]
mod allocation_scope;

#[cfg(test)]
mod tests {
    use std::mem::{align_of, offset_of};

    use super::*;
    use crate::pbr::tests::verify_shader_layout;

    #[test]
    fn post_uniform_matches_wgsl() -> anyhow::Result<()> {
        verify_shader_layout(
            SHADER,
            "PostUniform",
            size_of::<PostUniform>(),
            align_of::<PostUniform>(),
            &[
                ("bloom", offset_of!(PostUniform, bloom)),
                ("grading", offset_of!(PostUniform, grading)),
                ("viewport", offset_of!(PostUniform, viewport)),
            ],
        )
    }
    #[test]
    #[ignore = "requires a native graphics adapter, not a display server"]
    fn warmed_post_pass_cache_and_dispatch_do_not_allocate() -> anyhow::Result<()> {
        use crate::render_tests::test_gpu;
        use engine_scene::{Bloom, ColorGrading, Fog, PostProcess};
        use std::hint::black_box;

        let gpu = test_gpu("warmed_post_pass_cache_and_dispatch_do_not_allocate")?;
        let size = [191, 131];
        let source = level_texture(&gpu.device, size);
        let mut output = crate::ViewportTarget::new(&gpu.device);
        output.resize(&gpu.device, size);
        let mut effects = PostEffects::new(&gpu.device);
        let mut cache = PostTargets::default();
        let mut settings = PostProcess {
            bloom: Some(Bloom::default()),
            grading: Some(ColorGrading {
                temperature: 0.2,
                ..Default::default()
            }),
            fog: Some(Fog::default()),
        };
        let bloom = settings.bloom;
        let mut prepare_and_visit = |settings, expected_passes| {
            let plan = PostPlan::new(Some(settings), size);
            let dispatch = effects.prepare(
                &gpu.device,
                &mut cache,
                &source,
                wgpu::TextureFormat::Rgba8Unorm,
                plan.pyramid,
            );
            let mut passes = 0;
            dispatch.visit(output.color_view(), |pass| {
                assert_eq!(pass.first, passes == 0);
                assert_eq!(pass.last, passes + 1 == expected_passes);
                passes += 1;
                // Keep the real wgpu objects live, without counting wgpu's
                // own command allocations in the engine allocation budget.
                black_box(pass.pipeline);
                black_box(pass.input);
                black_box(pass.target);
            });
            assert_eq!(passes, expected_passes);
        };
        // Exercise both binding combinations first, as when the runtime
        // changes cameras. Each combination must remain cached.
        prepare_and_visit(settings, 10);
        settings.bloom = None;
        prepare_and_visit(settings, 1);
        for frame in 0..64 {
            let enabled = frame % 2 == 0;
            settings.bloom = if enabled { bloom } else { None };
            let (_, counts) = allocation_scope::measure(|| {
                prepare_and_visit(black_box(settings), if enabled { 10 } else { 1 });
            });
            assert_eq!(counts, (0, 0), "warm post-process resources, frame {frame}");
        }
        Ok(())
    }
}
