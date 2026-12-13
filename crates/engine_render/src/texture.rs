//! Upload RGBA8 textures and build their mip chains with cached GPU passes.

use engine_assets::TextureData;

pub(crate) struct MipGenerator {
    source_layout: wgpu::BindGroupLayout,
    linear_pipeline: wgpu::RenderPipeline,
    srgb_pipeline: wgpu::RenderPipeline,
}

impl MipGenerator {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let source_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mipmap source layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mipmap pipeline layout"),
            bind_group_layouts: &[Some(&source_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mipmap shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/mipmap.wgsl").into()),
        });
        let make_pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("RGBA8 mipmap pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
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
        };
        Self {
            source_layout,
            linear_pipeline: make_pipeline(wgpu::TextureFormat::Rgba8Unorm),
            srgb_pipeline: make_pipeline(wgpu::TextureFormat::Rgba8UnormSrgb),
        }
    }

    /// The caller has checked `data.size()` against the device limits.
    /// `srgb` comes from the material slot, not from the source image alone:
    /// a single glTF image may feed both a color slot and a data slot.
    pub(crate) fn upload(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        data: &TextureData,
        srgb: bool,
    ) -> wgpu::Texture {
        let [width, height] = data.size();
        let mip_level_count = mip_count([width, height]);
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let (format, pipeline) = if srgb {
            (wgpu::TextureFormat::Rgba8UnormSrgb, &self.srgb_pipeline)
        } else {
            (wgpu::TextureFormat::Rgba8Unorm, &self.linear_pipeline)
        };
        let usage = wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING;
        #[cfg(test)]
        let usage = usage | wgpu::TextureUsages::COPY_SRC;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("material texture with mipmaps"),
            size,
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            data.pixels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            size,
        );

        self.generate_mips(encoder, device, &texture, pipeline, 0);
        texture
    }

    /// Build a tiled terrain texture array; every layer has the same extent.
    /// Input bytes are layer-major, with tightly packed RGBA8 rows.
    pub(crate) fn upload_array(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        size: wgpu::Extent3d,
        rgba: &[u8],
        srgb: bool,
    ) -> wgpu::Texture {
        let (format, pipeline) = if srgb {
            (wgpu::TextureFormat::Rgba8UnormSrgb, &self.srgb_pipeline)
        } else {
            (wgpu::TextureFormat::Rgba8Unorm, &self.linear_pipeline)
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain layer texture array"),
            size,
            mip_level_count: mip_count([size.width, size.height]),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        for layer in 0..size.depth_or_array_layers {
            self.generate_mips(encoder, device, &texture, pipeline, layer);
        }
        texture
    }

    fn generate_mips(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        device: &wgpu::Device,
        texture: &wgpu::Texture,
        pipeline: &wgpu::RenderPipeline,
        layer: u32,
    ) {
        let level_view = |level| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        for level in 1..texture.mip_level_count() {
            let source = level_view(level - 1);
            let target = level_view(level);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("single mip source"),
                layout: &self.source_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("RGBA8 mipmap pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn mip_count([width, height]: [u32; 2]) -> u32 {
    // TextureData has strictly positive dimensions.
    u32::BITS - width.max(height).leading_zeros()
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use image::RgbaImage;

    use super::*;
    use crate::{
        GpuContext,
        render_tests::{read_rgba8, save_png, test_gpu},
    };

    #[test]
    fn mip_chain_uses_the_larger_dimension() {
        assert_eq!(mip_count([1, 1]), 1);
        assert_eq!(mip_count([2, 2]), 2);
        assert_eq!(mip_count([1, 16]), 5);
        assert_eq!(mip_count([13, 3]), 4);
    }

    fn smallest_mip(
        gpu: &GpuContext,
        generator: &MipGenerator,
        data: &TextureData,
        srgb: bool,
    ) -> Result<RgbaImage> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let source = generator.upload(&gpu.device, &gpu.queue, &mut encoder, data, srgb);
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("smallest mip readback"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: source.format(),
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: source.mip_level_count() - 1,
                ..source.as_image_copy()
            },
            target.as_image_copy(),
            size,
        );
        assert_eq!(
            source.format(),
            if srgb {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            },
        );
        read_rgba8(gpu, encoder, &target)
    }

    fn assert_pixel(image: &RgbaImage, expected: [u8; 4]) {
        let pixel = image.get_pixel(0, 0).0;
        assert!(
            pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
            "actual {pixel:?}, expected {expected:?} (±1)"
        );
    }

    #[test]
    #[ignore = "requires a working native graphics adapter, but not a display server"]
    fn mipmaps_average_srgb_in_linear_light_without_losing_npot_edges() -> Result<()> {
        let name = "mipmaps_average_srgb_in_linear_light_without_losing_npot_edges";
        let gpu = test_gpu(name)?;
        let generator = MipGenerator::new(&gpu.device);
        let checker = TextureData::new(
            2,
            2,
            [
                0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0,
            ]
            .to_vec(),
        )?;
        let srgb = smallest_mip(&gpu, &generator, &checker, true)?;
        let linear = smallest_mip(&gpu, &generator, &checker, false)?;
        save_png(name, &srgb)?;
        assert_pixel(&srgb, [188, 188, 188, 128]);
        assert_pixel(&linear, [128, 128, 128, 128]);

        // The last column must contribute a fifth of the total for an
        // odd-width image. Ignoring odd edges would turn this mip black.
        let odd = TextureData::new(
            5,
            3,
            [
                0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ]
            .repeat(3),
        )?;
        let odd = smallest_mip(&gpu, &generator, &odd, false)?;
        assert_pixel(&odd, [51, 51, 51, 255]);
        Ok(())
    }
}
