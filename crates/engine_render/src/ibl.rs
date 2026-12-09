//! Precompute scene-linear image-based lighting only when the environment changes.

use bytemuck::{Pod, Zeroable};
use engine_assets::EnvironmentMapData;
use wgpu::util::DeviceExt;

use crate::RenderError;

macro_rules! ibl_shader {
    ($file:literal) => {
        concat!(
            include_str!("shaders/ibl_common.wgsl"),
            "\n",
            include_str!($file)
        )
    };
}

const EQUIRECT_SHADER: &str = ibl_shader!("shaders/ibl_equirect.wgsl");
const CONVOLVE_SHADER: &str = ibl_shader!("shaders/ibl_convolve.wgsl");
const BRDF_SHADER: &str = ibl_shader!("shaders/ibl_brdf.wgsl");
const CUBE_SIZE: u32 = 512;
const DIFFUSE_SIZE: u32 = 32;
const SPECULAR_SIZE: u32 = 128;
const LUT_SIZE: u32 = 256;
const CUBE_MIPS: u32 = CUBE_SIZE.ilog2() + 1;
const SPECULAR_MIPS: u32 = SPECULAR_SIZE.ilog2() + 1;
const FACE_COUNT: u32 = 6;
const CUBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const LUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    face: u32,
    size: u32,
    lod: f32,
    roughness: f32,
}

pub(crate) struct BakedEnvironment {
    pub(crate) bind_group: wgpu::BindGroup,
    #[cfg(test)]
    cubemap: wgpu::Texture,
    #[cfg(test)]
    irradiance: wgpu::Texture,
    #[cfg(test)]
    prefiltered: wgpu::Texture,
}

#[cfg(test)]
impl BakedEnvironment {
    pub(crate) fn cubemap(&self) -> &wgpu::Texture {
        &self.cubemap
    }
    pub(crate) fn irradiance(&self) -> &wgpu::Texture {
        &self.irradiance
    }
    pub(crate) fn prefiltered(&self) -> &wgpu::Texture {
        &self.prefiltered
    }
}

pub(crate) struct IblBaker {
    pub(crate) layout: wgpu::BindGroupLayout,
    equirect_layout: wgpu::BindGroupLayout,
    cube_layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    stride: u32,
    sampler: wgpu::Sampler,
    equirect: wgpu::RenderPipeline,
    downsample: wgpu::RenderPipeline,
    diffuse: wgpu::RenderPipeline,
    specular: wgpu::RenderPipeline,
    brdf: wgpu::RenderPipeline,
    #[cfg(test)]
    lut: wgpu::Texture,
    lut_view: wgpu::TextureView,
    lut_ready: bool,
}

impl IblBaker {
    pub(crate) const SPECULAR_MAX_LOD: f32 = (SPECULAR_MIPS - 1) as f32;

    pub(crate) fn new(device: &wgpu::Device) -> Self {
        use wgpu::TextureViewDimension::{Cube, D2};
        let face_params = wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
            },
            count: None,
        };
        let make_layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let equirect_layout = make_layout(
            "IBL equirectangular source and face",
            &[texture_binding(0, D2, false), face_params],
        );
        let cube_layout = make_layout(
            "IBL sample cube and face",
            &[
                texture_binding(0, Cube, true),
                sampler_binding(1),
                face_params,
            ],
        );
        let layout = make_layout(
            "IBL runtime resources",
            &[
                texture_binding(0, Cube, true),
                texture_binding(1, Cube, true),
                texture_binding(2, D2, true),
                sampler_binding(3),
                texture_binding(4, Cube, true),
            ],
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("IBL linear clamp sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let equirect_shader = shader(device, "equirectangular to cube", EQUIRECT_SHADER);
        let convolve_shader = shader(device, "IBL cube filters", CONVOLVE_SHADER);
        let brdf_shader = shader(device, "BRDF integration", BRDF_SHADER);
        let equirect_pipe_layout =
            pipeline_layout(device, "equirectangular to cube", Some(&equirect_layout));
        let convolve_pipe_layout = pipeline_layout(device, "IBL cube filters", Some(&cube_layout));
        let brdf_pipe_layout = pipeline_layout(device, "BRDF integration", None);
        let lut = texture(device, "environment BRDF LUT", LUT_SIZE, 1, 1, LUT_FORMAT);
        let lut_view = lut.create_view(&Default::default());
        let stride = device
            .limits()
            .min_uniform_buffer_offset_alignment
            .max(size_of::<Params>() as u32);
        let params = bake_params(device, stride);
        Self {
            layout,
            equirect_layout,
            cube_layout,
            params,
            stride,
            sampler,
            equirect: pipeline(
                device,
                &equirect_pipe_layout,
                &equirect_shader,
                "fs_main",
                CUBE_FORMAT,
            ),
            downsample: pipeline(
                device,
                &convolve_pipe_layout,
                &convolve_shader,
                "fs_downsample",
                CUBE_FORMAT,
            ),
            diffuse: pipeline(
                device,
                &convolve_pipe_layout,
                &convolve_shader,
                "fs_irradiance",
                CUBE_FORMAT,
            ),
            specular: pipeline(
                device,
                &convolve_pipe_layout,
                &convolve_shader,
                "fs_specular",
                CUBE_FORMAT,
            ),
            brdf: pipeline(
                device,
                &brdf_pipe_layout,
                &brdf_shader,
                "fs_main",
                LUT_FORMAT,
            ),
            #[cfg(test)]
            lut,
            lut_view,
            lut_ready: false,
        }
    }

    /// Generate the LUT in the first submitted frame, independent of the input map.
    pub(crate) fn encode_lut(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.lut_ready {
            render(encoder, "integrate BRDF", &self.brdf, None, &self.lut_view);
            self.lut_ready = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn brdf_lut(&self) -> &wgpu::Texture {
        &self.lut
    }

    pub(crate) fn bake(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        map: &EnvironmentMapData,
    ) -> Result<BakedEnvironment, RenderError> {
        let [width, height] = map.size();
        let limit = device.limits().max_texture_dimension_2d;
        if width > limit || height > limit {
            return Err(RenderError::EnvironmentSize {
                width,
                height,
                limit,
            });
        }
        let source = upload_equirect(device, queue, map);
        let cubemap = texture(
            device,
            "environment cubemap",
            CUBE_SIZE,
            FACE_COUNT,
            CUBE_MIPS,
            CUBE_FORMAT,
        );
        let irradiance = texture(
            device,
            "diffuse irradiance",
            DIFFUSE_SIZE,
            FACE_COUNT,
            1,
            CUBE_FORMAT,
        );
        let prefiltered = texture(
            device,
            "GGX prefiltered environment",
            SPECULAR_SIZE,
            FACE_COUNT,
            SPECULAR_MIPS,
            CUBE_FORMAT,
        );
        self.encode_lut(encoder);

        let source_view = source.create_view(&Default::default());
        let equirect_group = self.bake_group(device, &source_view, false);
        self.render_faces(encoder, &self.equirect, &equirect_group, &cubemap, 0, 0);
        for mip in 1..CUBE_MIPS {
            // The source view contains only the previous mip, so reading and writing
            // different subresources of this cubemap is valid in the same pass.
            let previous_mip = cube_view(&cubemap, mip - 1, Some(1));
            let group = self.bake_group(device, &previous_mip, true);
            self.render_faces(encoder, &self.downsample, &group, &cubemap, mip, mip);
        }

        let cube_view = cube_view(&cubemap, 0, None);
        let convolution_group = self.bake_group(device, &cube_view, true);
        self.render_faces(
            encoder,
            &self.diffuse,
            &convolution_group,
            &irradiance,
            0,
            CUBE_MIPS,
        );
        for mip in 0..SPECULAR_MIPS {
            self.render_faces(
                encoder,
                &self.specular,
                &convolution_group,
                &prefiltered,
                mip,
                CUBE_MIPS + 1 + mip,
            );
        }

        // Keep all three cube views and the LUT resident via their bind group.
        let irradiance_view = irradiance.create_view(&cube_descriptor(0, None));
        let prefiltered_view = prefiltered.create_view(&cube_descriptor(0, None));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("IBL convolution and background"),
            layout: &self.layout,
            entries: &[
                view_binding(0, &irradiance_view),
                view_binding(1, &prefiltered_view),
                view_binding(2, &self.lut_view),
                sampler_entry(3, &self.sampler),
                view_binding(4, &cube_view),
            ],
        });
        Ok(BakedEnvironment {
            bind_group,
            #[cfg(test)]
            cubemap,
            #[cfg(test)]
            irradiance,
            #[cfg(test)]
            prefiltered,
        })
    }

    fn bake_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        is_cube: bool,
    ) -> wgpu::BindGroup {
        let view_entry = view_binding(0, view);
        let params_entry = wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.params,
                offset: 0,
                size: wgpu::BufferSize::new(size_of::<Params>() as u64),
            }),
        };
        let layout = if is_cube {
            &self.cube_layout
        } else {
            &self.equirect_layout
        };
        let cube_entries = [
            view_entry.clone(),
            sampler_entry(1, &self.sampler),
            params_entry.clone(),
        ];
        let equirect_entries = [view_entry, params_entry];
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("environment bake resources"),
            layout,
            entries: if is_cube {
                &cube_entries
            } else {
                &equirect_entries
            },
        })
    }

    fn render_faces(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        group: &wgpu::BindGroup,
        target: &wgpu::Texture,
        mip: u32,
        param_index: u32,
    ) {
        for face in 0..FACE_COUNT {
            let target_face = target.create_view(&wgpu::TextureViewDescriptor {
                label: Some("environment bake target face"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: mip,
                mip_level_count: Some(1),
                base_array_layer: face,
                array_layer_count: Some(1),
                ..Default::default()
            });
            let offset = (param_index * FACE_COUNT + face) * self.stride;
            render(
                encoder,
                "generate environment face",
                pipeline,
                Some((group, offset)),
                &target_face,
            );
        }
    }
}

fn bake_params(device: &wgpu::Device, stride: u32) -> wgpu::Buffer {
    let sizes = (0..CUBE_MIPS)
        .map(|mip| (CUBE_SIZE >> mip, 0.0))
        .chain(std::iter::once((DIFFUSE_SIZE, 0.0)))
        .chain((0..SPECULAR_MIPS).map(|mip| {
            (
                SPECULAR_SIZE >> mip,
                mip as f32 / (SPECULAR_MIPS - 1) as f32,
            )
        }));
    let mut bytes = vec![0; ((CUBE_MIPS + 1 + SPECULAR_MIPS) * FACE_COUNT * stride) as usize];
    for (index, (size, roughness)) in sizes.enumerate() {
        for face in 0..FACE_COUNT {
            let data = Params {
                face,
                size,
                lod: 0.0,
                roughness,
            };
            let start = (index * FACE_COUNT as usize + face as usize) * stride as usize;
            bytes[start..start + size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&data));
        }
    }
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("environment bake face parameters"),
        contents: &bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

fn shader(device: &wgpu::Device, label: &'static str, source: &'static str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn pipeline_layout(
    device: &wgpu::Device,
    label: &str,
    layout: Option<&wgpu::BindGroupLayout>,
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: if layout.is_some() {
            std::slice::from_ref(&layout)
        } else {
            &[]
        },
        immediate_size: 0,
    })
}

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fragment: &'static str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fragment),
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
            entry_point: Some(fragment),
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

fn texture_binding(
    binding: u32,
    view_dimension: wgpu::TextureViewDimension,
    filterable: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_binding(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn view_binding(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

fn sampler_entry(binding: u32, sampler: &wgpu::Sampler) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Sampler(sampler),
    }
}

fn cube_descriptor(mip: u32, levels: Option<u32>) -> wgpu::TextureViewDescriptor<'static> {
    wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        base_mip_level: mip,
        mip_level_count: levels,
        ..Default::default()
    }
}

fn cube_view(texture: &wgpu::Texture, mip: u32, levels: Option<u32>) -> wgpu::TextureView {
    texture.create_view(&cube_descriptor(mip, levels))
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    size: u32,
    layers: u32,
    mip_level_count: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    #[cfg(test)]
    let usage = usage | wgpu::TextureUsages::COPY_SRC;
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn upload_equirect(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    map: &EnvironmentMapData,
) -> wgpu::Texture {
    let [width, height] = map.size();
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("linear equirectangular source"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(map.pixels()),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 16),
            rows_per_image: Some(height),
        },
        size,
    );
    texture
}

fn render(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    group: Option<(&wgpu::BindGroup, u32)>,
    view: &wgpu::TextureView,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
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
    if let Some((group, offset)) = group {
        pass.set_bind_group(0, group, &[offset]);
    }
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn wgsl_bake_params_match_host_layout() -> anyhow::Result<()> {
        for source in [EQUIRECT_SHADER, CONVOLVE_SHADER] {
            crate::pbr::tests::verify_shader_layout(
                source,
                "Params",
                size_of::<Params>(),
                align_of::<Params>(),
                &[
                    ("face", offset_of!(Params, face)),
                    ("size", offset_of!(Params, size)),
                    ("lod", offset_of!(Params, lod)),
                    ("roughness", offset_of!(Params, roughness)),
                ],
            )?;
        }
        Ok(())
    }
}
