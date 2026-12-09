//! The shared native wgpu context. No windowing or editor dependency.

use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, ensure};
pub use wgpu::{Color, InstanceDescriptor};

/// Owns the device independently of any individual swapchain.
pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    failed: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceSize {
    width: NonZeroU32,
    height: NonZeroU32,
}

impl SurfaceSize {
    fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self {
            width: NonZeroU32::new(width)?,
            height: NonZeroU32::new(height)?,
        })
    }
}

/// Owns a window handle so the surface can be recreated after it is lost.
/// The type is independent of the windowing library.
pub struct WindowSurface<W> {
    surface: wgpu::Surface<'static>,
    window: W,
    config: wgpu::SurfaceConfiguration,
    size: Option<SurfaceSize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    Presented,
    Skipped,
}

impl GpuContext {
    pub async fn for_window<W>(
        descriptor: wgpu::InstanceDescriptor,
        window: W,
        width: u32,
        height: u32,
    ) -> Result<(Self, WindowSurface<W>)>
    where
        W: wgpu::DisplayAndWindowHandle + Clone + 'static,
    {
        let instance = wgpu::Instance::new(descriptor);
        let surface = instance
            .create_surface(window.clone())
            .context("creating the window surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .context("no compatible graphics adapter for the window")?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("engine device"),
                ..Default::default()
            })
            .await
            .context("creating the GPU device and queue")?;

        let failed = Arc::new(AtomicBool::new(false));
        let validation_failed = failed.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            tracing::error!(%error, "Uncaptured wgpu error");
            validation_failed.store(true, Ordering::Release);
        }));
        let device_failed = failed.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                tracing::error!(?reason, %message, "GPU device lost");
                device_failed.store(true, Ordering::Release);
            }
        });

        let config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .context("graphics adapter does not support the window surface")?;
        let info = adapter.get_info();
        tracing::info!(
            adapter = %info.name,
            backend = ?info.backend,
            device_type = ?info.device_type,
            "GPU initialized"
        );
        let gpu = Self {
            instance,
            adapter,
            device,
            queue,
            failed,
        };
        let mut window_surface = WindowSurface {
            surface,
            window,
            config,
            size: None,
        };
        window_surface.resize(&gpu, width, height);
        Ok((gpu, window_surface))
    }

    fn check_device(&self) -> Result<()> {
        ensure!(
            !self.failed.load(Ordering::Acquire),
            "GPU failed; see preceding wgpu error"
        );
        Ok(())
    }
}

impl<W> WindowSurface<W>
where
    W: wgpu::DisplayAndWindowHandle + Clone + 'static,
{
    pub fn is_drawable(&self) -> bool {
        self.size.is_some()
    }

    /// A zero-sized/minimized surface is not configured or rendered.
    pub fn resize(&mut self, gpu: &GpuContext, width: u32, height: u32) {
        let new_size = SurfaceSize::new(width, height);
        if self.size == new_size {
            return;
        }
        self.size = new_size;
        self.configure(gpu);
    }

    fn configure(&mut self, gpu: &GpuContext) {
        if let Some(size) = self.size {
            let limit = gpu.device.limits().max_texture_dimension_2d;
            self.config.width = size.width.get().min(limit);
            self.config.height = size.height.get().min(limit);
            self.surface.configure(&gpu.device, &self.config);
        }
    }

    pub fn clear(&mut self, gpu: &GpuContext, color: Color) -> Result<FrameStatus> {
        gpu.check_device()?;
        let Some(size) = self.size else {
            return Ok(FrameStatus::Skipped);
        };
        let (frame, suboptimal) = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(FrameStatus::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.configure(gpu);
                return Ok(FrameStatus::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                gpu.check_device()?;
                let surface = gpu
                    .instance
                    .create_surface(self.window.clone())
                    .context("recreating a lost surface")?;
                self.config = surface
                    .get_default_config(&gpu.adapter, size.width.get(), size.height.get())
                    .context("graphics adapter does not support the recreated surface")?;
                self.surface = surface;
                self.configure(gpu);
                return Ok(FrameStatus::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                anyhow::bail!("wgpu rejected the window surface texture");
            }
        };
        {
            let view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("editor clear encoder"),
                });
            encode_clear_pass(&mut encoder, &view, color);
            gpu.queue.submit([encoder.finish()]);
        }
        gpu.queue.present(frame);
        if suboptimal {
            self.configure(gpu);
        }
        gpu.check_device()?;
        Ok(FrameStatus::Presented)
    }
}

fn encode_clear_pass(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, color: Color) {
    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(color),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
}

#[cfg(test)]
mod tests {
    use super::{Color, SurfaceSize, encode_clear_pass};
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn never_configures_a_zero_dimension() {
        assert!(SurfaceSize::new(0, 0).is_none());
        assert!(SurfaceSize::new(0, 600).is_none());
        assert!(SurfaceSize::new(800, 0).is_none());
        let restored = SurfaceSize::new(800, 600).expect("nonzero test dimensions");
        assert_eq!((restored.width.get(), restored.height.get()), (800, 600));
    }

    #[test]
    #[ignore = "requires a working native graphics adapter, but not a display server"]
    fn clear_pass_writes_expected_pixel() -> anyhow::Result<()> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        eprintln!("testing clear pass on {:?}", adapter.get_info());
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("clear test pixel"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clear test readback"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        encode_clear_pass(
            &mut encoder,
            &view,
            Color {
                r: 1.0,
                g: 0.0,
                b: 1.0,
                a: 1.0,
            },
        );
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout::default(),
            },
            size,
        );
        let index = queue.submit([encoder.finish()]);
        let (tx, rx) = mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: Some(Duration::from_secs(5)),
        })?;
        rx.recv_timeout(Duration::from_secs(5))??;
        let pixels = readback.get_mapped_range(..)?;
        assert_eq!(&*pixels, &[255, 0, 255, 255]);
        drop(pixels);
        readback.unmap();
        Ok(())
    }
}
