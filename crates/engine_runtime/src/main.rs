#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

//! Standalone native game window. It uses the same simulation and renderer
//! as Editor Play Mode, but tone maps directly into the window surface.

mod cli;
#[path = "../../shared/game_camera.rs"]
mod game_camera;
#[path = "../../shared/game_input.rs"]
mod game_input;
#[path = "../../shared/game_ui.rs"]
mod game_ui;
#[cfg(test)]
mod game_ui_blending;
mod live_stats;
mod profile;
mod stress;

use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key, Time, logging};
use engine_game::{Simulation, SimulationTimings};
use engine_launch::{Choice, StartupMode, choose_project, open_rotating_log};
use engine_project::{
    Project, ProjectResolution, engine_config_dir, exported_project, load_recent_projects,
    remember_project, resolve_project,
};
use engine_render::{
    GpuContext, GpuContextOptions, GpuTimestampProfiler, GpuTimestampReport, PbrFrame, PbrRenderer,
    ViewportSettings, WindowSurface, initialize_culling_workers,
};
use engine_scene::{ComponentRegistry, DeserializeContext, Scene, SceneFile, Uuid};
use engine_scripting::GameUiMode;
use glam::Vec2;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalSize, Size},
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    platform::run_on_demand::EventLoopExtRunOnDemand as _,
    window::{Fullscreen, Window, WindowAttributes, WindowId},
};

use cli::{BenchmarkWindow, Options};
use live_stats::{LiveStats, WARMUP_FRAMES};
use profile::{FrameSample, Profile};
use stress::StressScene;

enum GameWorld {
    Game(Box<Simulation>),
    Stress(Box<StressScene>),
}

impl GameWorld {
    fn scene(&self) -> &Scene {
        match self {
            Self::Game(simulation) => simulation.scene(),
            Self::Stress(stress) => &stress.scene,
        }
    }

    fn preferred_camera(&self) -> Option<Uuid> {
        match self {
            Self::Game(simulation) => simulation.preferred_camera(),
            Self::Stress(_) => None,
        }
    }

    fn game(&self) -> Option<&Simulation> {
        match self {
            Self::Game(game) => Some(game),
            Self::Stress(_) => None,
        }
    }

    fn game_mut(&mut self) -> Option<&mut Simulation> {
        match self {
            Self::Game(game) => Some(game),
            Self::Stress(_) => None,
        }
    }

    fn menu_visible(&self) -> bool {
        self.game()
            .is_some_and(|game| game.presentation().mode == GameUiMode::Menu)
    }

    fn is_stress(&self) -> bool {
        matches!(self, Self::Stress(_))
    }

    fn tick(
        &mut self,
        raw_dt: Duration,
        assets: &mut AssetServer,
        input: &mut InputState<Key>,
    ) -> Result<SimulationTimings> {
        match self {
            Self::Game(simulation) => {
                simulation
                    .tick_project_with_input(raw_dt, assets, input)
                    .context("advancing the game simulation")?;
                Ok(simulation.timings())
            }
            Self::Stress(stress) => {
                input.end_frame();
                Ok(SimulationTimings {
                    hierarchy: stress.advance().context("animating the stress scene")?,
                    ..Default::default()
                })
            }
        }
    }
}

struct LiveMode {
    warmup: usize,
    collect_totals: bool,
}

struct WindowLaunch {
    stress: bool,
    hot_reload: bool,
    benchmark: BenchmarkWindow,
    culling_workers_available: bool,
    gpu_sample_capacity: usize,
    live_mode: Option<LiveMode>,
}

fn window_size(stress: bool, benchmark: BenchmarkWindow) -> Size {
    if let Some(size) = benchmark.size {
        Size::Physical(size)
    } else if stress {
        Size::Physical(PhysicalSize::new(stress::WIDTH, stress::HEIGHT))
    } else {
        Size::Logical(LogicalSize::new(1280.0, 720.0))
    }
}

struct GameWindow {
    surface: WindowSurface<Arc<Window>>,
    renderer: PbrRenderer,
    gpu: GpuContext,
    window: Arc<Window>,
    time: Option<Time>,
    previous_present: Option<Instant>,
    pending_acquire: Duration,
    keys: InputState<KeyCode>,
    input: InputState<Key>,
    cursor: game_input::GameCursor,
    ui: Option<game_ui::GameUi>,
    fallback_menu: bool,
    focused: bool,
    /// Set from gaining the focus to the next frame. A press in between is the
    /// click that focused the window, not an action in the game.
    focus_click: bool,
    title: String,
    occluded: bool,
    stress_reported: bool,
    culling_workers_available: bool,
    /// Off in an exported game. Its files do not change, and looking for
    /// changes costs a player whole frames.
    hot_reload: bool,
    gpu_timestamps: Option<GpuTimestampProfiler>,
    live_stats: Option<LiveStats>,
    live_totals: Option<mpsc::Receiver<GpuTimestampReport>>,
    stats_workload: Option<([u32; 2], wgpu::PresentMode, bool)>,
}

impl GameWindow {
    fn open(
        event_loop: &ActiveEventLoop,
        project_name: &str,
        asset_root: &std::path::Path,
        launch: WindowLaunch,
    ) -> Result<Self> {
        let WindowLaunch {
            stress,
            hot_reload,
            benchmark,
            culling_workers_available,
            gpu_sample_capacity,
            live_mode,
        } = launch;
        let title = if stress {
            "Engine Stress"
        } else {
            project_name
        };
        let size = window_size(stress, benchmark);
        let window = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title(title)
                        .with_inner_size(size)
                        .with_fullscreen(
                            benchmark.fullscreen.then_some(Fullscreen::Borderless(None)),
                        ),
                )
                .context("creating the runtime window")?,
        );
        let descriptor =
            engine_render::window_instance_descriptor(Box::new(event_loop.owned_display_handle()));
        let (gpu, mut surface) = pollster::block_on(GpuContext::for_window_with_options(
            descriptor,
            window.clone(),
            |window| window.inner_size().into(),
            surface_format,
            GpuContextOptions {
                timestamp_queries: gpu_sample_capacity > 0 || live_mode.is_some(),
                gamma_overlay: !stress,
            },
        ))
        .context("initializing the runtime GPU and surface")?;
        if let Some(mode) = benchmark.present {
            surface.require_present_mode(&gpu, mode)?;
        } else if stress || benchmark.fullscreen {
            surface
                .prefer_low_latency(&gpu)
                .context("selecting a low-latency stress present mode")?;
        }
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let gpu_timestamps = if gpu_sample_capacity == 0 || live_mode.is_some() {
            None
        } else {
            match GpuTimestampProfiler::new(&gpu.device, &gpu.queue, gpu_sample_capacity) {
                Ok(profiler) => profiler,
                Err(error) => {
                    eprintln!("warning: GPU timestamp profiler unavailable: {error}");
                    None
                }
            }
        };
        let mut live_totals = None;
        let live_stats = live_mode
            .map(|mode| {
                let totals = mode.collect_totals.then(|| {
                    let (tx, rx) = mpsc::channel();
                    live_totals = Some(rx);
                    tx
                });
                LiveStats::new(&gpu, "Runtime frame statistics", mode.warmup, totals)
            })
            .transpose()?;
        let focused = window.has_focus();
        let ui = (!stress).then(|| {
            game_ui::GameUi::new(
                &window,
                event_loop,
                &gpu,
                surface.format().remove_srgb_suffix(),
                asset_root,
            )
        });
        Ok(Self {
            surface,
            renderer,
            gpu,
            window,
            time: None,
            previous_present: None,
            pending_acquire: Duration::ZERO,
            keys: InputState::default(),
            input: InputState::default(),
            cursor: game_input::GameCursor::default(),
            ui,
            fallback_menu: false,
            focus_click: false,
            focused,
            title: title.to_owned(),
            occluded: false,
            stress_reported: false,
            culling_workers_available,
            hot_reload,
            gpu_timestamps,
            live_stats,
            live_totals,
            stats_workload: None,
        })
    }

    fn drawable(&self) -> bool {
        !self.occluded && self.window.is_minimized() != Some(true) && self.surface.is_drawable()
    }

    fn capture(&mut self, active: bool) {
        self.cursor
            .set(&self.window, active, &mut self.keys, &mut self.input);
    }

    fn sync_cursor(&mut self, world: &GameWorld) {
        self.capture(
            self.focused
                && self.drawable()
                && !self.fallback_menu
                && world
                    .game()
                    .is_some_and(|game| game.presentation().mode == GameUiMode::Game),
        );
    }

    fn accepts_script_input(&self, menu_visible: bool) -> bool {
        self.focused
            && self.drawable()
            && !self.fallback_menu
            && (self.cursor.captured() || menu_visible)
            && !self.ui.as_ref().is_some_and(game_ui::GameUi::keyboard)
    }

    fn release_input(&mut self) {
        self.capture(false);
        self.keys.reset();
        self.input.reset();
        if let Some(ui) = &mut self.ui {
            ui.clear(&self.window);
        }
    }

    fn pause_presenting(&mut self) {
        self.release_input();
        self.time = None;
        self.previous_present = None;
        self.pending_acquire = Duration::ZERO;
        if let Some(stats) = &mut self.live_stats {
            stats.pause();
        }
    }

    fn key_event(&mut self, code: KeyCode, state: ElementState, repeat: bool, menu_visible: bool) {
        if !self.accepts_script_input(menu_visible) {
            return;
        }
        match state {
            ElementState::Pressed if !repeat && self.focused && self.drawable() => {
                self.keys.press(code);
                if let Some(key) = game_input::map_key(code) {
                    self.input.press(key);
                }
            }
            ElementState::Released => {
                self.keys.release(code);
                if let Some(key) = game_input::map_key(code)
                    && !game_input::alias_still_down(code, &self.keys)
                {
                    self.input.release(key);
                }
            }
            _ => {}
        }
        // Only held state, not edges, is used for physical aliases.
        self.keys.end_frame();
    }

    fn mouse_event(&mut self, button: MouseButton, state: ElementState, menu_visible: bool) {
        if !self.focused || !self.drawable() {
            return;
        }
        if self.fallback_menu && state == ElementState::Pressed {
            // The click that re-enters the game isn't a gameplay action.
            self.fallback_menu = false;
            self.capture(true);
            return;
        }
        if !self.accepts_script_input(menu_visible)
            || self.focus_click && state == ElementState::Pressed
        {
            return;
        }
        let button = game_input::map_mouse(button);
        if state == ElementState::Pressed {
            self.input.press_mouse(button);
        } else {
            self.input.release_mouse(button);
        }
    }

    fn redraw(
        &mut self,
        world: &mut GameWorld,
        event_loop: &ActiveEventLoop,
        assets: &mut AssetServer,
        profiling: bool,
        time_gpu_frame: bool,
    ) -> Result<Option<FrameSample>> {
        if !self.drawable() {
            return Ok(None);
        }
        let begin = Instant::now();
        let acquired = if profiling || self.live_stats.is_some() {
            let (frame, wait) = self.surface.acquire_profiled(&self.gpu)?;
            // A frame interval can span failed attempts to acquire an image.
            // Count their wait towards the next successful presentation too.
            self.pending_acquire = self.pending_acquire.saturating_add(wait);
            frame
        } else {
            self.surface.acquire(&self.gpu)?
        };
        let Some(surface_frame) = acquired else {
            return Ok(None);
        };
        let cpu_start = self.live_stats.as_ref().map(|_| Instant::now());
        // Skip time the window spent suspended, hidden, or at zero size.
        let time = self.time.get_or_insert_with(|| Time::new(begin));
        time.update(begin);
        let dt = time.raw_delta();
        self.sync_cursor(world);
        let menu_requested = world.game().is_some_and(|game| {
            game.actions()
                .action_just_pressed(&self.input, "menu")
                .unwrap_or(false)
        });

        if let Some(game) = world.game_mut() {
            // Hot reload is for people who edit the project next to the game.
            game.set_watch_files(self.hot_reload && !self.cursor.captured());
        }
        let simulation = world.tick(dt, assets, &mut self.input)?;
        if menu_requested && world.game().is_some_and(|game| !game.presentation().has_ui) {
            self.fallback_menu = true;
        }
        self.sync_cursor(world);
        if let Some(title) = world
            .game()
            .and_then(|game| game.presentation().game_title())
            && title != self.title
        {
            self.window.set_title(title);
            title.clone_into(&mut self.title);
        }
        let [width, height] = surface_frame.size();
        let (camera, ev100, post_process) = game_camera::camera_with_preference(
            world.scene(),
            width as f32 / height as f32,
            world.preferred_camera(),
        )?;
        let mut settings = ViewportSettings {
            ev100,
            grid: false,
            ..Default::default()
        };
        settings.parallel_culling &= self.culling_workers_available;
        if let GameWorld::Stress(stress) = &*world {
            settings.msaa = true;
            settings.shadow_distance = stress.shadow_distance;
        }
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let mut profiler = if let Some(stats) = &mut self.live_stats {
            stats.probe(&self.gpu)
        } else if time_gpu_frame {
            self.gpu_timestamps.as_mut()
        } else {
            None
        };
        let timestamps = profiler
            .as_deref_mut()
            .and_then(|profiler| profiler.begin_frame(&self.gpu.device, &self.gpu.queue));
        let captured_gpu = timestamps.is_some();
        let day_cycle = world.game().and_then(Simulation::day_cycle_sample);
        self.renderer.encode_with_timestamps(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&surface_frame).into(),
                scene: world.scene(),
                assets,
                camera,
                settings,
                post_process,
                day_cycle,
            },
            timestamps,
        )?;
        if captured_gpu
            && let Some(profiler) = profiler
            && let Err(error) = profiler.end_frame()
        {
            tracing::warn!(%error, "GPU timestamp capture disabled");
            if let Some(stats) = &mut self.live_stats {
                stats.disable_probe();
            } else {
                self.gpu_timestamps = None;
            }
        }
        if let (Some(ui), Some(game)) = (&mut self.ui, world.game_mut()) {
            let gamma_view = surface_frame.gamma_overlay_view();
            ui.draw(
                game_ui::Overlay {
                    window: &self.window,
                    event_loop,
                    gpu: &self.gpu,
                    view: gamma_view.as_ref().unwrap_or_else(|| surface_frame.view()),
                    size: [width, height],
                    origin_pixels: egui::Vec2::ZERO,
                    encoder: &mut encoder,
                    input: true,
                },
                game.presentation_mut(),
            );
            if ui.keyboard() {
                self.keys.reset();
                self.input.reset();
            }
        }
        let commands = encoder.finish();
        let cpu = cpu_start.map(|start| start.elapsed());
        self.window.pre_present_notify();
        let presentation = if profiling {
            self.surface
                .present_profiled(&self.gpu, surface_frame, commands)
                .context("presenting the game frame")?
        } else {
            self.surface
                .present(&self.gpu, surface_frame, commands)
                .context("presenting the game frame")?;
            Default::default()
        };
        let presented = Instant::now();
        if !self.stress_reported
            && let GameWorld::Stress(stress) = &*world
        {
            let info = self.gpu.adapter.get_info();
            let culling = if settings.parallel_culling {
                "rayon"
            } else {
                "single"
            };
            println!(
                "Stress: {} instances | Actual surface: {width}×{height} | MSAA: {}x | Culling: {culling} | Present mode: {:?}",
                stress.instances,
                self.renderer.sample_count(),
                self.surface.present_mode(),
            );
            println!(
                "Adapter: {} | Backend: {:?} | Driver: {} ({})",
                info.name, info.backend, info.driver, info.driver_info,
            );
            self.stress_reported = true;
        }
        let acquire = std::mem::take(&mut self.pending_acquire);
        if profiling || self.live_stats.is_some() || world.is_stress() {
            let present = self.surface.present_mode();
            let fullscreen = self.window.fullscreen().is_some();
            let workload = ([width, height], present, fullscreen);
            if self.stats_workload != Some(workload) {
                let info = self.gpu.adapter.get_info();
                tracing::info!(
                    width, height, msaa = self.renderer.sample_count(), ?present, fullscreen,
                    adapter = %info.name, ?info.backend, driver = %info.driver, driver_info = %info.driver_info,
                    "Runtime frame workload"
                );
                self.stats_workload = Some(workload);
            }
        }
        if let (Some(stats), Some(cpu)) = (&mut self.live_stats, cpu) {
            stats.record(begin, presented, cpu, acquire);
        }
        if !profiling {
            return Ok(None);
        }
        let previous = self.previous_present.replace(presented).unwrap_or(begin);
        Ok(Some(FrameSample {
            interval: presented.saturating_duration_since(previous),
            acquire,
            presentation,
            simulation,
            rendering: self.renderer.cpu_timings(),
            counters: self.renderer.stats(),
            entities: world.scene().entity_count(),
        }))
    }

    fn collect_live_gpu_samples(&self, profile: &mut Profile) {
        if let Some(totals) = &self.live_totals {
            for samples in totals.try_iter() {
                profile.add_gpu_samples(samples);
            }
        }
    }

    fn drain_gpu_samples(&mut self, profile: &mut Profile) {
        if let Some(stats) = &mut self.live_stats {
            stats.finish();
        }
        self.collect_live_gpu_samples(profile);
        if let Some(profiler) = self.gpu_timestamps.take() {
            match profiler.finish(&self.gpu.device, &self.gpu.queue) {
                Ok(samples) => profile.add_gpu_samples(samples),
                Err(error) => eprintln!("warning: GPU timestamp readback unavailable: {error}"),
            }
        }
    }
}

fn surface_format(formats: &[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat> {
    formats
        .iter()
        .copied()
        .find(wgpu::TextureFormat::is_srgb)
        .or_else(|| formats.first().copied())
        .context("the runtime surface advertised no color formats")
}

struct RuntimeApp {
    project_name: String,
    exported: bool,
    ui_theme: engine_ui::UiTheme,
    ui_fonts: Vec<(String, Vec<u8>)>,
    assets: AssetServer,
    world: GameWorld,
    window: Option<GameWindow>,
    profile: Option<Profile>,
    live_stats: bool,
    benchmark_window: BenchmarkWindow,
    culling_workers_available: bool,
    error: Option<anyhow::Error>,
}

impl RuntimeApp {
    fn stop_with_error(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for RuntimeApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match GameWindow::open(
                event_loop,
                self.world
                    .game()
                    .and_then(|game| game.presentation().game_title())
                    .unwrap_or(&self.project_name),
                self.assets.root(),
                WindowLaunch {
                    stress: self.world.is_stress(),
                    hot_reload: !self.exported,
                    benchmark: self.benchmark_window,
                    culling_workers_available: self.culling_workers_available,
                    gpu_sample_capacity: self
                        .profile
                        .as_ref()
                        .map_or(0, Profile::remaining_gpu_samples),
                    live_mode: self.live_stats.then(|| LiveMode {
                        warmup: self
                            .profile
                            .as_ref()
                            .map_or(WARMUP_FRAMES, Profile::remaining_warmup),
                        collect_totals: self.profile.is_some(),
                    }),
                },
            ) {
                Ok(mut window) => {
                    if let Some(ui) = &mut window.ui {
                        ui.configure(&self.ui_theme, &self.ui_fonts);
                    }
                    window.sync_cursor(&self.world);
                    window.window.request_redraw();
                    self.window = Some(window);
                }
                Err(error) => self.stop_with_error(event_loop, error),
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(mut window) = self.window.take() {
            window.release_input();
            if let Some(profile) = &mut self.profile {
                window.drain_gpu_samples(profile);
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = &mut self.window else {
            return;
        };
        if window.window.id() != window_id {
            return;
        }

        if window.focused
            && let Some(binding) = game_ui::pressed_binding(&event)
            && self
                .world
                .game_mut()
                .is_some_and(|game| game.capture_player_binding(binding))
        {
            return;
        }
        if let Some(ui) = &mut window.ui {
            ui.event(&window.window, &event);
        }
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                window.release_input();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                // A queued Win32 WM_SIZE can describe a client rect that has
                // already changed. Keep the zero-size minimize signal, but use
                // the current physical extent for nonzero configurations.
                #[cfg(target_os = "windows")]
                let size = if size.width == 0 || size.height == 0 {
                    size
                } else {
                    window.window.inner_size()
                };
                if let Err(error) = window.surface.resize(&window.gpu, size.width, size.height) {
                    self.stop_with_error(event_loop, error.context("resizing the game surface"));
                } else if window.drawable() {
                    window.window.request_redraw();
                } else {
                    window.pause_presenting();
                }
            }
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded;
                if occluded {
                    window.pause_presenting();
                } else if window.drawable() {
                    window.window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                let left = window.focused && !focused;
                window.focused = focused;
                window.focus_click = focused;
                if focused {
                    window.sync_cursor(&self.world);
                } else {
                    if let Some(game) = self.world.game_mut() {
                        let presentation = game.presentation_mut();
                        presentation.cancel_rebind();
                        presentation.focus_lost |= left;
                    }
                    window.release_input();
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    window.key_event(code, event.state, event.repeat, self.world.menu_visible());
                }
            }
            WindowEvent::MouseInput { state, button, .. } if !self.world.is_stress() => {
                window.mouse_event(button, state, self.world.menu_visible());
            }
            WindowEvent::MouseWheel { delta, .. }
                if window.accepts_script_input(self.world.menu_visible()) =>
            {
                window
                    .input
                    .add_mouse_wheel(game_input::wheel_lines(delta, window.window.scale_factor()));
            }
            WindowEvent::RedrawRequested => {
                window.focus_click = false;
                let time_gpu_frame = self
                    .profile
                    .as_ref()
                    .is_some_and(Profile::time_next_gpu_frame);
                match window.redraw(
                    &mut self.world,
                    event_loop,
                    &mut self.assets,
                    self.profile.is_some(),
                    time_gpu_frame,
                ) {
                    Ok(Some(sample)) => {
                        if let Some(profile) = &mut self.profile {
                            window.collect_live_gpu_samples(profile);
                        }
                        if self
                            .profile
                            .as_mut()
                            .is_some_and(|profile| profile.record(sample))
                            && let Some(mut profile) = self.profile.take()
                        {
                            window.drain_gpu_samples(&mut profile);
                            profile.report();
                            let packed = window.renderer.packing_stats();
                            println!(
                                "Final packing: {} prepared pairs | {} object rows ({} bytes) | {}/{} camera/shadow instances ({} index bytes)",
                                packed.prepare_calls,
                                packed.objects,
                                packed.object_bytes,
                                packed.camera_instances,
                                packed.shadow_instances,
                                packed.instance_bytes,
                            );
                            event_loop.exit();
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.stop_with_error(event_loop, error);
                        return;
                    }
                }
                if self
                    .world
                    .game()
                    .is_some_and(|game| game.presentation().quit)
                {
                    window.release_input();
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        if let Some(window) = &mut self.window
            && window.accepts_script_input(self.world.menu_visible())
            && let DeviceEvent::MouseMotion { delta } = event
        {
            window
                .input
                .add_mouse_delta(Vec2::new(delta.0 as f32, delta.1 as f32));
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window
            && window.drawable()
        {
            window.window.request_redraw();
        }
    }
}

fn load_world(project: &Project, options: &Options) -> Result<(AssetServer, GameWorld)> {
    let assets_root = options
        .assets
        .as_deref()
        .unwrap_or_else(|| project.assets_root());
    let mut assets = AssetServer::with_root(assets_root)
        .with_context(|| format!("initializing assets at {}", assets_root.display()))?;
    let world = if let Some(count) = options.stress {
        let stress = StressScene::new(count, &mut assets)
            .with_context(|| format!("constructing stress scene with {count} instances"))?;
        game_camera::camera_with_preference(
            &stress.scene,
            stress::WIDTH as f32 / stress::HEIGHT as f32,
            None,
        )
        .context("validating the stress camera")?;
        GameWorld::Stress(Box::new(stress))
    } else {
        let scene_path = match &options.scene {
            // Preserve the old cwd-based positional scene with --assets.
            Some(path) if options.assets.is_some() => path.clone(),
            Some(path) => project.resolve_scene(path)?,
            None => project.startup_scene_path().to_owned(),
        };
        let scene = SceneFile::read(&scene_path)
            .with_context(|| format!("reading scene {}", scene_path.display()))?
            .into_scene(
                &mut DeserializeContext::new(&mut assets),
                &ComponentRegistry::new(),
            )
            .with_context(|| format!("loading scene {}", scene_path.display()))?;
        let active = std::fs::canonicalize(&scene_path)
            .ok()
            .zip(std::fs::canonicalize(assets_root).ok())
            .and_then(|(scene, root)| scene.strip_prefix(root).ok()?.to_str()?.parse().ok())
            .or_else(|| {
                // The legacy --assets launch can keep the old positional path
                // outside the asset root. Save its live scene, not that path.
                options.assets.as_ref().and_then(|_| {
                    let name = scene_path.file_name()?.to_str()?;
                    format!("scenes/{name}").parse().ok()
                })
            });
        let mut simulation = Simulation::for_project(scene, project, active);
        simulation.require_runtime_camera();
        game_camera::camera_with_preference(simulation.scene(), 1.0, None)
            .with_context(|| format!("starting scene {}", scene_path.display()))?;
        simulation.enable_audio(assets.root());
        GameWorld::Game(Box::new(simulation))
    };
    Ok((assets, world))
}

fn report_project(project: &Project) {
    tracing::info!(
        project_root = %project.root().display(),
        user_data_dir = %project.data_dir().display(),
        user_config_dir = %project.config_dir().display(),
        "Opening project"
    );
}

fn check_project(project: &Project) -> Result<()> {
    let report = engine_localization::validate_project_ui(
        project.root(),
        project.languages(),
        project.default_language(),
    );
    game_ui::log_report(&report);
    let dialogue_problems = engine_game::validate_dialogue_project(project);
    for problem in &dialogue_problems {
        tracing::error!(%problem, "Dialogue validation");
    }
    let navigation_problems = engine_game::validate_navigation_project(project);
    for problem in &navigation_problems {
        tracing::error!(%problem, "Navigation validation");
    }
    let terrain_problems = engine_game::validate_terrain_project(project);
    for problem in &terrain_problems {
        tracing::error!(%problem, "Terrain validation");
    }
    let marker_problems = engine_game::validate_clip_markers(project);
    for problem in &marker_problems {
        tracing::error!(%problem, "Clip marker validation");
    }
    let scene_problems = engine_game::validate_scenes_and_scripts(project);
    for problem in &scene_problems {
        tracing::error!(%problem, "Scene and script validation");
    }
    let item_problems = engine_game::validate_item_project(project);
    for problem in &item_problems {
        tracing::error!(%problem, "Item validation");
    }
    anyhow::ensure!(report.is_ok(), "Project UI validation failed");
    anyhow::ensure!(
        dialogue_problems.is_empty(),
        "Project dialogue validation failed"
    );
    anyhow::ensure!(
        navigation_problems.is_empty(),
        "Project navigation validation failed"
    );
    anyhow::ensure!(
        terrain_problems.is_empty(),
        "Project terrain validation failed"
    );
    anyhow::ensure!(
        marker_problems.is_empty(),
        "Project clip marker validation failed"
    );
    anyhow::ensure!(item_problems.is_empty(), "Project item validation failed");
    anyhow::ensure!(
        scene_problems.is_empty(),
        "Project scene or script validation failed"
    );
    Ok(())
}

struct Startup {
    console: bool,
    log: Option<PathBuf>,
}

impl Startup {
    fn log_to(&mut self, directory: &Path) -> Result<()> {
        let path = directory.join("runtime.log");
        let file = open_rotating_log(directory, "runtime")
            .with_context(|| format!("opening {}", path.display()))?;
        self.log = Some(path);
        logging::install_file_and_console(0, file, self.console)
            .context("initializing runtime logging")?;
        Ok(())
    }

    fn report_failure(&mut self, error: &anyhow::Error) {
        tracing::error!(error = %format_args!("{error:#}"), "Runtime failed");
        eprintln!("engine_runtime: {error:#}");
        if !self.console {
            // Project resolution may fail before we have a project data directory.
            if self.log.is_none()
                && let Ok(directory) = engine_config_dir()
                && let Ok(mut file) = open_rotating_log(&directory, "runtime")
            {
                let _ = writeln!(file, "engine_runtime: {error:#}");
                self.log = Some(directory.join("runtime.log"));
            }
            let path = self.log.as_ref().map_or_else(
                || "Log file could not be created.".into(),
                |path| format!("Log: {}", path.display()),
            );
            engine_launch::show_error(None, "Engine Runtime", &format!("{error:#}\n\n{path}"));
        }
    }
}

fn run(startup: &mut Startup) -> Result<()> {
    let Some(options) = Options::parse(env::args_os().skip(1)).context(cli::USAGE)? else {
        println!("{}", cli::USAGE);
        return Ok(());
    };
    let executable = env::current_exe().context("locating the runtime executable")?;
    let exported = exported_project(&executable);
    let explicit = options.project.as_deref().or(exported.as_deref());
    let recent = if explicit.is_none() {
        load_recent_projects().unwrap_or_else(|error| {
            eprintln!("warning: could not read recent projects: {error}");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let resolution = resolve_project(explicit, &executable, &recent);
    if options.check {
        let paths = match resolution {
            ProjectResolution::Explicit(path)
            | ProjectResolution::Adjacent(path)
            | ProjectResolution::Checkout(path)
            | ProjectResolution::Recent(path) => vec![path],
            ProjectResolution::Packaged(paths) => paths,
            ProjectResolution::Choose => anyhow::bail!(
                "No project found. Pass --project PATH or put a project next to the executable."
            ),
        };
        if exported.is_some() {
            let project = Project::open(&paths[0]).context("opening the exported project")?;
            startup.log_to(project.data_dir())?;
        } else if startup.console {
            logging::install(0).context("initializing console logging")?;
        } else {
            startup.log_to(&engine_config_dir()?)?;
        }
        let mut failed = Vec::new();
        for path in paths {
            let result = Project::open(&path)
                .map_err(anyhow::Error::from)
                .and_then(|project| {
                    report_project(&project);
                    check_project(&project)?;
                    if exported.is_some() {
                        tracing::info!("Project check passed: {}", project.name());
                    }
                    println!("Project check passed: {}", project.name());
                    Ok(())
                });
            if let Err(error) = result {
                tracing::error!(project = %path.display(), %error, "Project check failed");
                failed.push(format!("{}: {error:#}", path.display()));
            }
        }
        anyhow::ensure!(failed.is_empty(), "{}", failed.join("\n"));
        return Ok(());
    }
    let mut event_loop = None;
    let project = match resolution {
        ProjectResolution::Explicit(path)
        | ProjectResolution::Adjacent(path)
        | ProjectResolution::Checkout(path)
        | ProjectResolution::Recent(path) => {
            Project::open(path).context("opening the runtime project")?
        }
        ProjectResolution::Packaged(mut paths) if paths.len() == 1 => {
            Project::open(paths.remove(0)).context("opening the packaged project")?
        }
        ProjectResolution::Packaged(paths) => {
            let choices: Vec<Choice> = paths
                .into_iter()
                .map(|root| {
                    let label = Project::open(&root).map_or_else(
                        |_| {
                            root.file_name()
                                .unwrap_or(root.as_os_str())
                                .to_string_lossy()
                                .into_owned()
                        },
                        |project| project.name().to_owned(),
                    );
                    Choice { root, label }
                })
                .collect();
            let events =
                event_loop.insert(EventLoop::new().context("creating the runtime event loop")?);
            let Some(project) = choose_project(events, StartupMode::Runtime, &choices, &[])? else {
                return Ok(());
            };
            project
        }
        ProjectResolution::Choose => {
            let events =
                event_loop.insert(EventLoop::new().context("creating the runtime event loop")?);
            let Some(project) = choose_project(events, StartupMode::Runtime, &[], &[])? else {
                return Ok(());
            };
            project
        }
    };
    startup.log_to(project.data_dir())?;
    report_project(&project);
    let (ui_theme, ui_fonts, theme_report) = engine_localization::load_theme(project.root());
    game_ui::log_report(&theme_report);
    // The native main thread will also drive winit and submit culling.
    let culling_workers_available = match initialize_culling_workers() {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "warning: culling worker initialization failed; using serial culling: {error}"
            );
            false
        }
    };
    let (assets, world) = load_world(&project, &options)?;
    // A player's exported game is not a project of the engine tools.
    if exported.is_none()
        && let Err(error) = remember_project(&project)
    {
        tracing::warn!(%error, "Could not remember project");
    }
    let mut app = RuntimeApp {
        project_name: project.name().to_owned(),
        exported: exported.is_some(),
        ui_theme,
        ui_fonts,
        assets,
        world,
        window: None,
        profile: options.frames.map(Profile::new).transpose()?,
        live_stats: options.stats,
        benchmark_window: options.benchmark_window,
        culling_workers_available,
        error: None,
    };

    let mut event_loop = match event_loop {
        Some(events) => events,
        None => EventLoop::new().context("creating the runtime event loop")?,
    };
    event_loop.run_app_on_demand(&mut app)?;
    if let Some(error) = app.error {
        return Err(error);
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut startup = Startup {
        console: engine_launch::attach_parent_console(),
        log: None,
    };
    match run(&mut startup) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            startup.report_failure(&error);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat::{Bgra8Unorm, Rgba8UnormSrgb};

    #[test]
    fn relocated_unicode_project_loads_its_scene_and_module_headlessly() -> Result<()> {
        use std::fs;

        use engine_scene::{ScriptComponent, SerializeContext};
        use glam::Vec3;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Лесная деревня");
        let project = Project::create(&root, "Лесная деревня", Some("forest-village"))?;
        let assets_root = project.assets_root();
        fs::create_dir_all(assets_root.join("scripts"))?;
        fs::create_dir_all(assets_root.join("data"))?;
        fs::write(
            assets_root.join("scripts/actor.luau"),
            r#"
            local movement = require("data/movement")
            return {
              on_update = function(self)
                self.entity:translate(movement.step, 0, 0)
              end,
            }
            "#,
        )?;
        fs::write(assets_root.join("data/movement.luau"), "return {step = 2}")?;

        let mut assets = AssetServer::with_root(assets_root)?;
        let registry = ComponentRegistry::new();
        let mut scene = SceneFile::read(project.startup_scene_path())?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let actor = scene.spawn()?;
        let actor_id = scene
            .uuid(actor)
            .context("fixture actor must have a UUID")?;
        scene.set_script(actor, ScriptComponent::new("scripts/actor.luau"))?;
        SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?
            .write_atomic(project.startup_scene_path())?;

        let options = Options::parse(["--project".into(), root.into_os_string()])?
            .context("project launch requested")?;
        let project = Project::open(options.project.as_ref().context("project flag")?)?;
        let (assets, world) = load_world(&project, &options)?;
        assert_eq!(assets.root(), project.assets_root());
        let GameWorld::Game(mut simulation) = world else {
            anyhow::bail!("project should load a scene, not the stress generator");
        };
        for _ in 0..3 {
            simulation.tick(Duration::from_millis(16), &assets)?;
        }
        assert!(!simulation.is_script_faulted(actor_id));
        let scene = simulation.scene();
        let entity = scene
            .entity_by_uuid(actor_id)
            .context("reloaded fixture actor")?;
        assert_eq!(
            scene.world_position_now(entity),
            Some(Vec3::new(6.0, 0.0, 0.0))
        );
        println!("User data directory: {}", project.data_dir().display());
        Ok(())
    }

    #[test]
    fn legacy_assets_flag_keeps_explicit_scene_paths() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("project"), "Demo", None)?;
        let override_assets = temp.path().join("legacy-root");
        std::fs::create_dir(&override_assets)?;
        let scene = temp.path().join("old scene location.ron");
        std::fs::copy(project.startup_scene_path(), &scene)?;
        let options = Options::parse([
            scene.into_os_string(),
            "--assets".into(),
            override_assets.clone().into_os_string(),
        ])?
        .context("legacy launch requested")?;
        let (assets, world) = load_world(&project, &options)?;
        assert_eq!(assets.root(), override_assets);
        assert!(matches!(world, GameWorld::Game(_)));
        Ok(())
    }

    #[test]
    fn benchmark_window_size_is_physical_without_changing_the_game_default() {
        let override_window = BenchmarkWindow {
            size: Some(PhysicalSize::new(1920, 1080)),
            ..BenchmarkWindow::default()
        };
        for stress in [false, true] {
            assert_eq!(
                window_size(stress, override_window),
                Size::Physical(PhysicalSize::new(1920, 1080))
            );
        }
        assert_eq!(
            window_size(false, BenchmarkWindow::default()),
            Size::Logical(LogicalSize::new(1280.0, 720.0))
        );
        assert_eq!(
            window_size(true, BenchmarkWindow::default()),
            Size::Physical(PhysicalSize::new(stress::WIDTH, stress::HEIGHT))
        );
    }

    #[test]
    fn game_surface_prefers_srgb_and_requires_a_supported_format() -> Result<()> {
        assert_eq!(
            surface_format(&[Bgra8Unorm, Rgba8UnormSrgb])?,
            Rgba8UnormSrgb
        );
        assert_eq!(surface_format(&[Bgra8Unorm])?, Bgra8Unorm);
        assert!(surface_format(&[]).is_err());
        Ok(())
    }
}
