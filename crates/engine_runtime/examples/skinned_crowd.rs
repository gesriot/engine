//! Native benchmark of the shared renderer and CPU pose evaluator. No game UI,
//! physics, scripted NPC behavior, or editor overhead is included.

use std::{
    env,
    num::NonZeroUsize,
    process::ExitCode,
    sync::{
        Arc,
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use engine_assets::AssetServer;
use engine_render::{
    GpuContext, GpuContextOptions, GpuTimestampProfiler, PbrFrame, PbrRenderer, ViewportCamera,
    ViewportSettings, WindowSurface, initialize_culling_workers,
};
use engine_scene::{Animator, LightComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Quat, Vec3};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowAttributes, WindowId},
};

const SIZE: PhysicalSize<u32> = PhysicalSize::new(1920, 1080);
const SAMPLE_CAPACITY: usize = 4096;
const WARM_FRAMES: usize = 60;
const MAX_COUNT: usize = 2000;
const CLIP: &str = "walk";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    count: usize,
    frames: Option<NonZeroUsize>,
}

fn options(args: impl IntoIterator<Item = String>) -> Result<Option<Options>> {
    let (mut count, mut frames) = (None, None);
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let target = match flag.as_str() {
            "--count" => &mut count,
            "--frames" => &mut frames,
            "--help" | "-h" => return Ok(None),
            _ => bail!("unknown option {flag}"),
        };
        ensure!(target.is_none(), "duplicate {flag}");
        *target = Some(
            args.next()
                .and_then(|value| value.parse::<NonZeroUsize>().ok())
                .with_context(|| format!("{flag} needs a positive integer"))?,
        );
    }
    let count = count.map_or(50, NonZeroUsize::get);
    ensure!(count <= MAX_COUNT, "--count must be at most {MAX_COUNT}");
    Ok(Some(Options { count, frames }))
}

struct Crowd {
    assets: AssetServer,
    scene: Scene,
    eye: Vec3,
    target: Vec3,
    far: f32,
}

impl Crowd {
    fn new(count: usize) -> Result<Self> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let mut assets = AssetServer::with_root(root)?;
        let model = assets.load_gltf_model(&"models/skinned_townsfolk.glb".parse()?)?;
        let mesh = assets.load_mesh(&"models/skinned_townsfolk.glb#mesh0.0".parse()?)?;
        let material = assets.load_material(&"models/skinned_townsfolk.glb#mat0".parse()?)?;
        let duration = assets
            .gltf_model(model)
            .and_then(|data| data.clip(CLIP))
            .context("missing walk clip in generated townsfolk model")?
            .duration();
        let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
        let floor_material = assets.material_handle(&"builtin://default_material".parse()?)?;
        let mut scene = Scene::new();

        let columns = ((count as f32 * 1.7).sqrt().ceil() as usize).min(count);
        let rows = count.div_ceil(columns);
        let (width, depth) = (columns as f32 * 2.4, rows as f32 * 2.9);
        let ground = scene.spawn()?;
        scene.set_mesh(ground, MeshComponent::new(plane, floor_material))?;
        scene.set_transform(
            ground,
            Transform {
                scale: Vec3::new(width + 10.0, 1.0, depth + 10.0),
                ..Default::default()
            },
        )?;
        let sun = scene.spawn()?;
        scene.set_light(sun, LightComponent::directional())?;
        scene.set_transform(
            sun,
            Transform {
                rotation: Quat::from_rotation_y(0.65) * Quat::from_rotation_x(-0.9),
                ..Default::default()
            },
        )?;

        for i in 0..count {
            let actor = scene.spawn()?;
            scene.set_mesh(actor, MeshComponent::new(mesh, material))?;
            scene.set_transform(
                actor,
                Transform {
                    position: Vec3::new(
                        (i % columns) as f32 * 2.4 + 1.2 - width / 2.0,
                        0.77,
                        (i / columns) as f32 * 2.9 + 1.45 - depth / 2.0,
                    ),
                    rotation: Quat::from_rotation_y((i % 5) as f32 * 0.28 - 0.56),
                    ..Default::default()
                },
            )?;
            let mut animator = Animator::new(model, 0, 0);
            animator.clip = CLIP.into();
            animator.autoplay = true;
            animator.looping = true;
            animator.start_time = i as f32 * duration / count as f32;
            scene.set_animator(actor, animator)?;
        }
        scene.propagate_transforms();
        scene.update_animation_poses(&assets, 0.0, true);

        let eye = Vec3::new(0.0, depth * 0.85 + 9.0, width * 0.5 + depth * 0.55 + 3.0);
        Ok(Self {
            assets,
            scene,
            eye,
            target: Vec3::Y * 0.6,
            far: eye.length() + width.max(depth) * 2.0 + 20.0,
        })
    }

    fn camera(&self, size: [u32; 2]) -> ViewportCamera {
        ViewportCamera {
            position: self.eye,
            view_projection: Mat4::perspective_rh(
                50.0_f32.to_radians(),
                size[0] as f32 / size[1] as f32,
                0.1,
                self.far,
            ) * Mat4::look_at_rh(self.eye, self.target, Vec3::Y),
        }
    }
}

struct SampleBatch {
    frames: usize,
    elapsed: Duration,
    cpu: Duration,
    acquire: Duration,
    gpu: Option<GpuTimestampProfiler>,
}

impl SampleBatch {
    fn report(self, gpu: Option<(&wgpu::Device, &wgpu::Queue)>) {
        let elapsed_s = self.elapsed.as_secs_f64();
        let fps = self.frames as f64 / elapsed_s;
        let cpu_ms = self.cpu.as_secs_f64() * 1000.0 / self.frames as f64;
        let acquire_ms = self.acquire.as_secs_f64() * 1000.0 / self.frames as f64;
        let mut gpu_ms = None;
        let mut gpu_samples = 0;
        if let (Some(profiler), Some((device, queue))) = (self.gpu, gpu) {
            match profiler.finish(device, queue) {
                Ok(report) if !report.samples.is_empty() => {
                    gpu_samples = report.samples.len();
                    let ms: f64 = report
                        .samples
                        .iter()
                        .map(|sample| sample.frame.as_secs_f64() * 1000.0)
                        .sum();
                    gpu_ms = Some(ms / gpu_samples as f64);
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "Crowd GPU timestamp readback failed"),
            }
        }
        if let Some(gpu_ms) = gpu_ms {
            tracing::info!(
                fps,
                cpu_ms,
                gpu_ms,
                acquire_ms,
                elapsed_s,
                frames = self.frames,
                gpu_samples,
                "Skinned crowd"
            );
        } else {
            tracing::info!(
                fps,
                cpu_ms,
                gpu_ms = "unavailable",
                acquire_ms,
                elapsed_s,
                frames = self.frames,
                "Skinned crowd"
            );
        }
    }
}

struct BenchmarkWindow {
    window: Arc<Window>,
    gpu: GpuContext,
    surface: WindowSurface<Arc<Window>>,
    renderer: PbrRenderer,
    sender: Option<SyncSender<SampleBatch>>,
    worker: Option<JoinHandle<()>>,
    timestamps: Option<GpuTimestampProfiler>,
    warm_frames: usize,
    previous_tick: Option<Instant>,
    epoch: Option<Instant>,
    frames: usize,
    cpu: Duration,
    acquire: Duration,
    culling_parallel: bool,
    occluded: bool,
    reported_scene: bool,
}

impl BenchmarkWindow {
    fn new(event_loop: &ActiveEventLoop, count: usize, culling_parallel: bool) -> Result<Self> {
        let window = Arc::new(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Skinned crowd")
                    .with_inner_size(SIZE),
            )?,
        );
        let descriptor = wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        ));
        let (gpu, mut surface) = pollster::block_on(GpuContext::for_window_with_options(
            descriptor,
            window.clone(),
            |window| window.inner_size().into(),
            |formats| {
                formats
                    .iter()
                    .copied()
                    .find(wgpu::TextureFormat::is_srgb)
                    .or_else(|| formats.first().copied())
                    .context("the benchmark surface advertised no color formats")
            },
            GpuContextOptions {
                timestamp_queries: true,
                gamma_overlay: false,
            },
        ))?;
        let present = surface.prefer_low_latency(&gpu)?;
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let info = gpu.adapter.get_info();
        let (tx, rx) = mpsc::sync_channel::<SampleBatch>(1);
        let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
        let worker = thread::Builder::new()
            .name("crowd-timestamps".into())
            .spawn(move || {
                for batch in rx {
                    batch.report(Some((&device, &queue)));
                }
            })?;
        let size = window.inner_size();
        tracing::info!(count, width = size.width, height = size.height, ?present,
            adapter = %info.name, ?info.backend, driver = %info.driver, driver_info = %info.driver_info,
            "1080p skinned crowd (4x MSAA, 4 shadow cascades)");
        Ok(Self {
            window,
            gpu,
            surface,
            renderer,
            sender: Some(tx),
            worker: Some(worker),
            timestamps: None,
            warm_frames: WARM_FRAMES,
            previous_tick: None,
            epoch: None,
            frames: 0,
            cpu: Duration::ZERO,
            acquire: Duration::ZERO,
            culling_parallel,
            occluded: false,
            reported_scene: false,
        })
    }

    fn redraw(&mut self, crowd: &mut Crowd) -> Result<bool> {
        if self.occluded || !self.surface.is_drawable() {
            return Ok(false);
        }
        let now = Instant::now();
        let Some(frame) = self.surface.acquire(&self.gpu)? else {
            return Ok(false);
        };
        let acquired = Instant::now();
        let dt = self
            .previous_tick
            .replace(now)
            .map_or(Duration::ZERO, |previous| now.duration_since(previous));
        let measuring = self.warm_frames == 0;
        if measuring && self.epoch.is_none() {
            self.epoch = Some(now);
            self.timestamps =
                GpuTimestampProfiler::new(&self.gpu.device, &self.gpu.queue, SAMPLE_CAPACITY)?;
        }
        crowd.scene.update_animation_poses(
            &crowd.assets,
            dt.min(engine_core::MAX_FRAME_DELTA).as_secs_f32(),
            true,
        );
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let timestamps = self
            .timestamps
            .as_mut()
            .and_then(|probe| probe.begin_frame(&self.gpu.device, &self.gpu.queue));
        let captured = timestamps.is_some();
        let camera = crowd.camera(frame.size());
        self.renderer.encode_with_timestamps(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&frame).into(),
                scene: &crowd.scene,
                assets: &crowd.assets,
                camera,
                settings: ViewportSettings {
                    msaa: true,
                    grid: false,
                    shadow_distance: crowd.far.min(170.0),
                    parallel_culling: self.culling_parallel,
                    ..Default::default()
                },
            },
            timestamps,
        )?;
        if captured && let Some(probe) = &mut self.timestamps {
            probe.end_frame()?;
        }
        let commands = encoder.finish();
        let cpu = acquired.elapsed();
        self.window.pre_present_notify();
        self.surface.present(&self.gpu, frame, commands)?;

        if !self.reported_scene {
            let stats = self.renderer.stats();
            tracing::info!(
                visible_with_floor = stats.visible_objects,
                color_draws = stats.draw_calls,
                shadow_casters = stats.shadow_casters,
                shadow_draws = stats.shadow_draw_calls,
                "Crowd frame workload"
            );
            self.reported_scene = true;
        }

        if measuring {
            self.frames += 1;
            self.cpu += cpu;
            self.acquire += acquired.duration_since(now);
            let elapsed = self.epoch.map_or(Duration::ZERO, |start| start.elapsed());
            if elapsed >= Duration::from_secs(1) {
                self.publish(elapsed, false);
            }
        } else {
            self.warm_frames -= 1;
        }
        Ok(true)
    }

    fn publish(&mut self, elapsed: Duration, final_batch: bool) {
        if self.frames == 0 {
            return;
        }
        let batch = SampleBatch {
            frames: std::mem::take(&mut self.frames),
            elapsed,
            cpu: std::mem::take(&mut self.cpu),
            acquire: std::mem::take(&mut self.acquire),
            gpu: self.timestamps.take(),
        };
        self.epoch = None;
        if let Some(sender) = &self.sender {
            if final_batch {
                if let Err(error) = sender.send(batch) {
                    error.0.report(None);
                }
            } else if let Err(TrySendError::Full(batch) | TrySendError::Disconnected(batch)) =
                sender.try_send(batch)
            {
                // A slow GPU cannot stall the frame loop or grow the queue.
                batch.report(None);
            }
        } else {
            batch.report(None);
        }
    }
}

impl Drop for BenchmarkWindow {
    fn drop(&mut self) {
        if let Some(start) = self.epoch {
            self.publish(start.elapsed(), true);
        }
        self.sender.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("Crowd timestamp worker stopped unexpectedly");
        }
    }
}

struct App {
    options: Options,
    crowd: Crowd,
    window: Option<BenchmarkWindow>,
    serial: bool,
    presented: usize,
    error: Option<anyhow::Error>,
}

impl App {
    fn event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: WindowEvent,
    ) -> Result<()> {
        let Some(window) = self
            .window
            .as_mut()
            .filter(|window| window.window.id() == id)
        else {
            return Ok(());
        };
        match event {
            WindowEvent::CloseRequested
            | WindowEvent::KeyboardInput {
                event:
                    winit::event::KeyEvent {
                        physical_key: PhysicalKey::Code(KeyCode::Escape),
                        state: ElementState::Pressed,
                        ..
                    },
                ..
            } => event_loop.exit(),
            WindowEvent::Resized(size) => {
                #[cfg(windows)]
                // Ignore stale CW_USEDEFAULT Resized; preserve zero on minimize.
                let size = if size.width == 0 || size.height == 0 {
                    size
                } else {
                    window.window.inner_size()
                };
                window
                    .surface
                    .resize(&window.gpu, size.width, size.height)?;
            }
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded;
                if occluded {
                    window.previous_tick = None;
                }
            }
            WindowEvent::RedrawRequested if window.redraw(&mut self.crowd)? => {
                self.presented += 1;
                if self
                    .options
                    .frames
                    .is_some_and(|target| target.get() == self.presented)
                {
                    event_loop.exit();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match BenchmarkWindow::new(event_loop, self.options.count, !self.serial) {
                Ok(window) => self.window = Some(window),
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Err(error) = self.event(event_loop, id, event) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(window) = &self.window
            && !window.occluded
            && window.surface.is_drawable()
        {
            window.window.request_redraw();
        }
    }
}

fn run() -> Result<()> {
    let Some(options) = options(env::args().skip(1))? else {
        println!("Usage: skinned_crowd [--count N] [--frames N]");
        return Ok(());
    };
    engine_core::logging::install(0).context("installing logging")?;
    let serial = initialize_culling_workers().is_err();
    let mut app = App {
        crowd: Crowd::new(options.count)?,
        options,
        window: None,
        serial,
        presented: 0,
        error: None,
    };
    EventLoop::new()?.run_app(&mut app)?;
    app.window.take();
    if let Some(error) = app.error {
        return Err(error);
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("skinned_crowd: {error:#}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_defaults_to_fifty_and_rejects_bad_limits() -> Result<()> {
        assert_eq!(options([])?.context("default options")?.count, 50);
        let count = options(["--count", "7", "--frames", "72"].map(String::from))?
            .context("explicit options")?;
        assert_eq!(count.count, 7);
        assert_eq!(count.frames.map(NonZeroUsize::get), Some(72));
        for value in ["0", "-1", "2001", "seven"] {
            assert!(options(["--count", value].map(String::from)).is_err());
        }
        Ok(())
    }

    #[test]
    fn benchmark_camera_frames_fifty_distinct_animated_instances() -> Result<()> {
        let crowd = Crowd::new(50)?;
        let camera = crowd.camera([SIZE.width, SIZE.height]);
        let frustum = engine_core::Frustum::from_view_projection(camera.view_projection)
            .context("crowd camera frustum")?;
        let mut visible = 0;
        let mut different_poses = false;
        let mut first_hand = None;
        crowd
            .scene
            .visit_indexed_render_meshes(|entity, transform, _| {
                let Some(pose) = crowd.scene.render_skin_pose(entity) else {
                    return;
                };
                let bounds = pose
                    .local_bounds()
                    .and_then(|bounds| bounds.transformed(transform.0));
                if bounds.is_some_and(|bounds| frustum.intersects_aabb(bounds)) {
                    visible += 1;
                }
                if let Some(matrix) = pose
                    .palette()
                    .iter()
                    .find(|matrix| !matrix.abs_diff_eq(Mat4::IDENTITY, 1e-5))
                {
                    if let Some(first) = first_hand {
                        different_poses |= !matrix.abs_diff_eq(first, 1e-5);
                    } else {
                        first_hand = Some(*matrix);
                    }
                }
            });
        assert_eq!(visible, 50);
        assert!(different_poses);
        Ok(())
    }
}
