//! Standalone native game window. It uses the same simulation and renderer
//! as Editor Play Mode, but tone maps directly into the window surface.

mod cli;
mod game_camera;
#[path = "../../shared/game_input.rs"]
mod game_input;
mod profile;

use std::{env, process::ExitCode, sync::Arc, time::Instant};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key, Time, logging};
use engine_game::Simulation;
use engine_render::{GpuContext, PbrFrame, PbrRenderer, ViewportSettings, WindowSurface};
use engine_scene::{ComponentRegistry, DeserializeContext, Entity, SceneFile};
use glam::Vec2;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{DeviceEvent, DeviceId, ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowAttributes, WindowId},
};

use cli::Options;
use profile::{FrameSample, Profile};

struct GameWindow {
    surface: WindowSurface<Arc<Window>>,
    renderer: PbrRenderer,
    gpu: GpuContext,
    window: Arc<Window>,
    camera_walk: Vec<Entity>,
    time: Option<Time>,
    previous_present: Option<Instant>,
    keys: InputState<KeyCode>,
    input: InputState<Key>,
    focused: bool,
    occluded: bool,
}

impl GameWindow {
    fn open(event_loop: &ActiveEventLoop) -> Result<Self> {
        let window = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("Engine Runtime")
                        .with_inner_size(LogicalSize::new(1280.0, 720.0)),
                )
                .context("creating the runtime window")?,
        );
        let size = window.inner_size();
        let descriptor = wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        ));
        let (gpu, surface) = pollster::block_on(GpuContext::for_window(
            descriptor,
            window.clone(),
            size.width,
            size.height,
            surface_format,
        ))
        .context("initializing the runtime GPU and surface")?;
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let focused = window.has_focus();
        Ok(Self {
            surface,
            renderer,
            gpu,
            window,
            camera_walk: Vec::new(),
            time: None,
            previous_present: None,
            keys: InputState::default(),
            input: InputState::default(),
            focused,
            occluded: false,
        })
    }

    fn drawable(&self) -> bool {
        !self.occluded && self.window.is_minimized() != Some(true) && self.surface.is_drawable()
    }

    fn release_input(&mut self) {
        self.keys.release_all();
        self.keys.end_frame();
        self.input.release_all();
    }

    fn pause_presenting(&mut self) {
        self.release_input();
        self.time = None;
        self.previous_present = None;
    }

    fn key_event(&mut self, code: KeyCode, state: ElementState) {
        match state {
            ElementState::Pressed if self.focused && self.drawable() => {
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

    fn redraw(
        &mut self,
        simulation: &mut Simulation,
        assets: &AssetServer,
        profiling: bool,
    ) -> Result<Option<FrameSample>> {
        if !self.drawable() {
            return Ok(None);
        }
        let begin = Instant::now();
        let Some(surface_frame) = self.surface.acquire(&self.gpu)? else {
            return Ok(None);
        };
        // Skip time the window spent suspended, hidden, or at zero size.
        let time = self.time.get_or_insert_with(|| Time::new(begin));
        time.update(begin);
        simulation
            .tick_with_input(time.raw_delta(), assets, &mut self.input)
            .context("advancing the game simulation")?;
        let [width, height] = surface_frame.size();
        let (camera, ev100) = game_camera::active_camera(
            simulation.scene(),
            &mut self.camera_walk,
            width as f32 / height as f32,
        )?;
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.renderer.encode(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&surface_frame).into(),
                scene: simulation.scene(),
                assets,
                camera,
                settings: ViewportSettings {
                    ev100,
                    grid: false,
                    ..Default::default()
                },
            },
        )?;
        self.window.pre_present_notify();
        self.surface
            .present(&self.gpu, surface_frame, encoder.finish())
            .context("presenting the game frame")?;
        if !profiling {
            return Ok(None);
        }
        let presented = Instant::now();
        let previous = self.previous_present.replace(presented).unwrap_or(begin);
        Ok(Some(FrameSample {
            interval: presented.saturating_duration_since(previous),
            simulation: simulation.timings(),
            rendering: self.renderer.cpu_timings(),
            counters: self.renderer.stats(),
            entities: simulation.scene().entity_count(),
        }))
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
    assets: AssetServer,
    simulation: Simulation,
    window: Option<GameWindow>,
    profile: Option<Profile>,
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
            match GameWindow::open(event_loop) {
                Ok(window) => {
                    window.window.request_redraw();
                    self.window = Some(window);
                }
                Err(error) => self.stop_with_error(event_loop, error),
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.window = None;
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

        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => event_loop.exit(),
            WindowEvent::Resized(size) => {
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
                window.focused = focused;
                if !focused {
                    window.release_input();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    window.key_event(code, event.state);
                }
            }
            WindowEvent::RedrawRequested => {
                match window.redraw(&mut self.simulation, &self.assets, self.profile.is_some()) {
                    Ok(Some(sample)) => {
                        if self
                            .profile
                            .as_mut()
                            .is_some_and(|profile| profile.record(sample))
                            && let Some(profile) = self.profile.take()
                        {
                            profile.report();
                            event_loop.exit();
                        }
                    }
                    Ok(None) => {}
                    Err(error) => self.stop_with_error(event_loop, error),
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
            && window.focused
            && window.drawable()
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

fn run() -> Result<()> {
    let Some(options) = Options::parse(env::args_os().skip(1)).context(cli::USAGE)? else {
        println!("{}", cli::USAGE);
        return Ok(());
    };
    let _log_buffer = logging::install(0).context("initializing logging")?;
    let mut assets = AssetServer::with_root(options.assets.as_path())
        .with_context(|| format!("initializing assets at {}", options.assets.display()))?;
    let scene = SceneFile::read(&options.scene)
        .with_context(|| format!("reading scene {}", options.scene.display()))?
        .into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )
        .with_context(|| format!("loading scene {}", options.scene.display()))?;
    let simulation = Simulation::new(scene);
    game_camera::active_camera(simulation.scene(), &mut Vec::new(), 1.0)
        .with_context(|| format!("starting scene {}", options.scene.display()))?;
    let mut app = RuntimeApp {
        assets,
        simulation,
        window: None,
        profile: options.frames.map(Profile::new).transpose()?,
        error: None,
    };

    let event_loop = EventLoop::new().context("creating the runtime event loop")?;
    event_loop.run_app(&mut app)?;
    if let Some(error) = app.error {
        return Err(error);
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("engine_runtime: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat::{Bgra8Unorm, Rgba8UnormSrgb};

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
