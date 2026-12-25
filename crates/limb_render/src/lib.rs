//! The shared native wgpu context. No windowing or editor dependency.

use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};

#[cfg(test)]
#[path = "../tests/support/allocation_scope.rs"]
mod allocation_scope;
mod batch;
mod benchmark_support;
mod cache;
mod candidates;
#[cfg(test)]
mod collider_tests;
mod collider_wire;
mod culling;
#[cfg(test)]
mod culling_tests;
#[cfg(test)]
mod day_cycle_tests;
mod frame_packing;
#[cfg(test)]
mod gltf_tests;
mod ibl;
#[cfg(test)]
mod ibl_tests;
mod item_icon;
#[cfg(test)]
mod mirrored_tests;
#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod particle_tests;
mod particles;
mod pbr;
mod picking;
mod post;
mod post_plan;
#[cfg(test)]
mod post_tests;
#[cfg(test)]
mod render_tests;
mod shadow;
mod shadow_math;
#[cfg(test)]
mod shadow_tests;
#[cfg(test)]
mod skinning_tests;
mod staging;
mod terrain;
#[cfg(test)]
mod terrain_tests;
mod texture;
mod timestamp;
mod viewport;

#[doc(hidden)]
pub use benchmark_support::{
    CandidateCollectionFixture, CullingFixture, CullingFixtureError, CullingSample,
    WorldBoundsSample,
};
pub use culling::initialize_culling_workers;
#[doc(hidden)]
pub use frame_packing::{PackingCandidate, PackingFixture, PackingSample, PackingSortFixture};
pub use item_icon::{ITEM_ICON_SIZE, render_item_icon};
pub use pbr::{
    BufferPreparationTimings, OverlayVertex, PbrFrame, PbrRenderer, PbrTarget, RenderError,
    RenderStats, RenderTimings, ViewportCamera, ViewportSettings,
};
pub use picking::PickingRay;
pub use timestamp::{
    GpuTimestampDiscard, GpuTimestampError, GpuTimestampFrame, GpuTimestampPass,
    GpuTimestampProfiler, GpuTimestampReport, GpuTimestampSample,
};
pub use viewport::ViewportTarget;

/// Optional capabilities requested when opening a window.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuContextOptions {
    /// Enable render-pass timestamp queries when the adapter supports them.
    /// This does not require timestamp writes inside passes or encoders.
    pub timestamp_queries: bool,
    /// Expose the non-sRGB format of a native sRGB image for gamma UI blending.
    pub gamma_overlay: bool,
}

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
    required_present_mode: Option<wgpu::PresentMode>,
}

/// A single acquired surface image. Consume it with `WindowSurface::present`
/// after encoding all passes for the frame.
pub struct WindowFrame {
    view: wgpu::TextureView,
    texture: wgpu::SurfaceTexture,
    suboptimal: bool,
}

/// CPU wall time spent in the queue calls (not time on the GPU).
#[derive(Clone, Copy, Debug, Default)]
pub struct PresentationTimings {
    pub submit: Duration,
    pub present: Duration,
}

impl WindowFrame {
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.texture.texture.format()
    }

    /// A raw view of the same encoded bytes. Requires `gamma_overlay` when
    /// creating the surface. An already non-sRGB frame needs no second view.
    pub fn gamma_overlay_view(&self) -> Option<wgpu::TextureView> {
        self.format().is_srgb().then(|| {
            self.texture
                .texture
                .create_view(&wgpu::TextureViewDescriptor {
                    label: Some("gamma game UI surface view"),
                    format: Some(self.format().remove_srgb_suffix()),
                    ..Default::default()
                })
        })
    }

    pub fn size(&self) -> [u32; 2] {
        let size = self.texture.texture.size();
        [size.width, size.height]
    }
}

/// Options for an instance that draws to a window. `WGPU_BACKEND` still selects
/// any backend.
pub fn window_instance_descriptor(
    display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>,
) -> wgpu::InstanceDescriptor {
    let mut descriptor = wgpu::InstanceDescriptor::new_with_display_handle_from_env(display);
    // The OpenGL backend keeps a hidden window on a thread that never reads its
    // messages. Windows waits for every window when the keyboard layout
    // changes, so the whole application could hang.
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        descriptor.backends.remove(wgpu::Backends::GL);
    }
    descriptor
}

impl GpuContext {
    pub async fn for_window<W>(
        descriptor: wgpu::InstanceDescriptor,
        window: W,
        physical_size: impl FnOnce(&W) -> [u32; 2],
        choose_format: impl FnOnce(&[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat>,
    ) -> Result<(Self, WindowSurface<W>)>
    where
        W: wgpu::DisplayAndWindowHandle + Clone + 'static,
    {
        Self::for_window_with_options(
            descriptor,
            window,
            physical_size,
            choose_format,
            GpuContextOptions::default(),
        )
        .await
    }

    pub async fn for_window_with_options<W>(
        descriptor: wgpu::InstanceDescriptor,
        window: W,
        physical_size: impl FnOnce(&W) -> [u32; 2],
        choose_format: impl FnOnce(&[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat>,
        options: GpuContextOptions,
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
        let required_features = if options.timestamp_queries {
            adapter.features() & wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("engine device"),
                required_features,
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

        let mut config = surface
            .get_default_config(&adapter, 1, 1)
            .context("graphics adapter does not support the window surface")?;
        let caps = surface.get_capabilities(&adapter);
        config.format =
            choose_format(&caps.formats).context("choosing the window surface format")?;
        ensure!(
            caps.formats.contains(&config.format),
            "chosen window surface format is not supported"
        );

        if options.gamma_overlay && config.format.is_srgb() {
            let raw_format = config.format.remove_srgb_suffix();
            if adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS)
            {
                config.view_formats.push(raw_format);
            } else {
                // Some older swapchains cannot expose both views. The
                // tonemapper already outputs encoded bytes to a UNORM target.
                ensure!(
                    caps.formats.contains(&raw_format),
                    "surface does not provide a non-sRGB game UI view"
                );
                config.format = raw_format;
            }
        }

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
            required_present_mode: None,
        };
        // Adapter and device creation can outlast the initial client rect.
        // Read the live physical extent only once the swapchain can be configured.
        let [width, height] = physical_size(&window_surface.window);
        window_surface.resize(&gpu, width, height)?;
        Ok((gpu, window_surface))
    }

    /// Debug aid: destroy the device and set the same flag as an unexpected loss.
    /// Call only once rendering for the current frame has finished.
    pub fn simulate_device_loss(&self) {
        tracing::error!("GPU device lost (simulated)");
        self.device.destroy();
        self.failed.store(true, Ordering::Release);
    }

    /// Check the device callbacks' failure flag without calling into wgpu.
    pub fn check_device(&self) -> Result<()> {
        ensure!(
            !self.failed.load(Ordering::Acquire),
            "GPU failed; see preceding wgpu error"
        );
        Ok(())
    }
}

fn ensure_present_mode(mode: wgpu::PresentMode, available: &[wgpu::PresentMode]) -> Result<()> {
    ensure!(
        available.contains(&mode),
        "present mode {mode:?} is not supported; available modes: {available:?}"
    );
    Ok(())
}

impl<W> WindowSurface<W>
where
    W: wgpu::DisplayAndWindowHandle + Clone + 'static,
{
    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    /// Benchmarking requires an exact mode, not an automatic pacing fallback.
    pub fn require_present_mode(
        &mut self,
        gpu: &GpuContext,
        mode: wgpu::PresentMode,
    ) -> Result<()> {
        let caps = self.surface.get_capabilities(&gpu.adapter);
        ensure_present_mode(mode, &caps.present_modes)?;
        if mode != self.config.present_mode {
            self.config.present_mode = mode;
            self.configure(gpu)?;
        }
        self.required_present_mode = Some(mode);
        Ok(())
    }

    /// Choose an explicit low-latency mode when the window system exposes one.
    /// Ordinary editor and runtime windows keep their default pacing.
    pub fn prefer_low_latency(&mut self, gpu: &GpuContext) -> Result<wgpu::PresentMode> {
        if let Some(required) = self.required_present_mode {
            return Ok(required);
        }
        let caps = self.surface.get_capabilities(&gpu.adapter);
        let preferred = [wgpu::PresentMode::Immediate, wgpu::PresentMode::Mailbox]
            .into_iter()
            .find(|mode| caps.present_modes.contains(mode))
            .unwrap_or(self.config.present_mode);
        if preferred != self.config.present_mode {
            self.config.present_mode = preferred;
            self.configure(gpu)?;
        }
        Ok(preferred)
    }

    pub fn is_drawable(&self) -> bool {
        self.size.is_some()
    }

    /// A zero-sized/minimized surface is not configured or rendered.
    pub fn resize(&mut self, gpu: &GpuContext, width: u32, height: u32) -> Result<()> {
        let new_size = SurfaceSize::new(width, height);
        if self.size == new_size {
            return gpu.check_device();
        }
        self.size = new_size;
        self.configure(gpu)
    }

    fn configure(&mut self, gpu: &GpuContext) -> Result<()> {
        gpu.check_device()?;
        if let Some(size) = self.size {
            let limit = gpu.device.limits().max_texture_dimension_2d;
            self.config.width = size.width.get().min(limit);
            self.config.height = size.height.get().min(limit);
            self.surface.configure(&gpu.device, &self.config);
        }
        gpu.check_device()
    }

    /// Acquire a frame, or skip if hidden, temporarily unavailable, or recovering.
    pub fn acquire(&mut self, gpu: &GpuContext) -> Result<Option<WindowFrame>> {
        self.acquire_impl(gpu, None)
    }

    /// Acquire a frame and measure only the call to `get_current_texture`.
    /// Returns the wait even when the swapchain timed out or skipped an image.
    pub fn acquire_profiled(
        &mut self,
        gpu: &GpuContext,
    ) -> Result<(Option<WindowFrame>, Duration)> {
        let mut wait = Duration::ZERO;
        let frame = self.acquire_impl(gpu, Some(&mut wait))?;
        Ok((frame, wait))
    }

    fn acquire_impl(
        &mut self,
        gpu: &GpuContext,
        wait: Option<&mut Duration>,
    ) -> Result<Option<WindowFrame>> {
        gpu.check_device()?;
        let Some(size) = self.size else {
            return Ok(None);
        };
        let result = if let Some(wait) = wait {
            let start = Instant::now();
            let result = self.surface.get_current_texture();
            *wait = start.elapsed();
            result
        } else {
            self.surface.get_current_texture()
        };
        let (texture, suboptimal) = match result {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(None);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.configure(gpu)?;
                return Ok(None);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                gpu.check_device()?;
                let surface = gpu
                    .instance
                    .create_surface(self.window.clone())
                    .context("recreating a lost surface")?;
                let mut config = surface
                    .get_default_config(&gpu.adapter, size.width.get(), size.height.get())
                    .context("graphics adapter does not support the recreated surface")?;
                let caps = surface.get_capabilities(&gpu.adapter);
                ensure!(
                    caps.formats.contains(&self.config.format),
                    "recreated surface no longer supports the chosen framebuffer format"
                );
                config.format = self.config.format;
                config.view_formats.clone_from(&self.config.view_formats);
                if let Some(required) = self.required_present_mode {
                    ensure_present_mode(required, &caps.present_modes)?;
                    config.present_mode = required;
                } else if caps.present_modes.contains(&self.config.present_mode) {
                    config.present_mode = self.config.present_mode;
                }
                self.config = config;
                self.surface = surface;
                self.configure(gpu)?;
                return Ok(None);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                anyhow::bail!("wgpu rejected the window surface texture");
            }
        };
        let view = texture.texture.create_view(&Default::default());
        gpu.check_device()?;
        Ok(Some(WindowFrame {
            texture,
            view,
            suboptimal,
        }))
    }

    /// Submit and present one frame, releasing its resources before reconfiguring.
    pub fn present(
        &mut self,
        gpu: &GpuContext,
        frame: WindowFrame,
        command_buffer: wgpu::CommandBuffer,
    ) -> Result<()> {
        self.present_impl(gpu, frame, command_buffer, None)
    }

    /// Measure submission and presentation separately, excluding surface
    /// reconfiguration if the image was already marked suboptimal.
    pub fn present_profiled(
        &mut self,
        gpu: &GpuContext,
        frame: WindowFrame,
        command_buffer: wgpu::CommandBuffer,
    ) -> Result<PresentationTimings> {
        let mut timings = PresentationTimings::default();
        self.present_impl(gpu, frame, command_buffer, Some(&mut timings))?;
        Ok(timings)
    }

    fn present_impl(
        &mut self,
        gpu: &GpuContext,
        frame: WindowFrame,
        command_buffer: wgpu::CommandBuffer,
        timings: Option<&mut PresentationTimings>,
    ) -> Result<()> {
        gpu.check_device()?;
        let WindowFrame {
            texture,
            view,
            suboptimal,
        } = frame;
        drop(view);
        if let Some(timings) = timings {
            let start = Instant::now();
            gpu.queue.submit([command_buffer]);
            let submitted = Instant::now();
            gpu.queue.present(texture);
            let present = submitted.elapsed();
            timings.submit = submitted - start;
            timings.present = present;
        } else {
            gpu.queue.submit([command_buffer]);
            gpu.queue.present(texture);
        }
        if suboptimal {
            self.configure(gpu)?;
        }
        gpu.check_device()
    }
}

#[cfg(test)]
mod tests {
    use super::{SurfaceSize, ensure_present_mode};

    #[test]
    fn required_present_mode_rejects_unsupported_pacing() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};

        assert!(ensure_present_mode(Fifo, &[Fifo, Mailbox]).is_ok());
        let error = ensure_present_mode(Immediate, &[Fifo, Mailbox])
            .expect_err("an explicit unsupported mode cannot fall back");
        assert_eq!(
            error.to_string(),
            "present mode Immediate is not supported; available modes: [Fifo, Mailbox]"
        );
    }

    #[test]
    fn never_configures_a_zero_dimension() {
        assert!(SurfaceSize::new(0, 0).is_none());
        assert!(SurfaceSize::new(0, 600).is_none());
        assert!(SurfaceSize::new(800, 0).is_none());
        let restored = SurfaceSize::new(800, 600).expect("nonzero test dimensions");
        assert_eq!((restored.width.get(), restored.height.get()), (800, 600));
    }
}
