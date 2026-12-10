//! Native editor window with one docked viewport.

mod asset_browser;
mod blueprint;
mod camera;
mod console;
mod dock;
#[path = "../../shared/game_input.rs"]
mod game_input;
mod gizmo;
mod hierarchy;
mod inspector;
mod state;
mod stats;
mod toolbar;
mod undo;

use std::{process::ExitCode, sync::Arc, time::Instant};

use anyhow::{Context, Result};
use camera::{CameraInput, EditorCamera};
use dock::{EditorDock, ViewportInput};
use engine_core::{InputState, Key, Time, logging};
use engine_render::{
    GpuContext, PbrFrame, PbrRenderer, PickingRay, RenderError, RenderStats, RenderTimings,
    ViewportCamera, ViewportTarget, WindowSurface,
};
use glam::{Mat4, Vec2, Vec3};
use state::{EditorMode, EditorState};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowAttributes, WindowId},
};

fn choose_window_format(formats: &[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat> {
    Ok(egui_wgpu::preferred_framebuffer_format(formats)?)
}

struct EditorWindow {
    // Release surface and render resources before dropping their device/window.
    surface: WindowSurface<Arc<Window>>,
    viewport: ViewportTarget,
    renderer: PbrRenderer,
    asset_cache_revision: u64,
    egui_renderer: egui_wgpu::Renderer,
    gpu: GpuContext,
    window: Arc<Window>,
    title: String,
    egui_ctx: egui::Context,
    egui_winit: egui_winit::State,
    viewport_texture: egui::TextureId,
    dock: EditorDock,
    camera: EditorCamera,
    last_pick_frame: Option<PickFrame>,
    time: Time,
    keys: InputState<KeyCode>,
    gameplay_input: InputState<Key>,
    gameplay_focused: bool,
    motion: Vec2,
    focused: bool,
    occluded: bool,
    flying: bool,
    cursor_grabbed: bool,
    warned_grab: bool,
    zoom_scroll_active: bool,
}

#[derive(Clone, Copy)]
struct PickFrame {
    view_projection: Mat4,
    mode: EditorMode,
    asset_revision: u64,
}

enum WindowFailure {
    Gpu(anyhow::Error),
    Other(anyhow::Error),
}

impl EditorWindow {
    fn open(event_loop: &ActiveEventLoop) -> Result<Self, WindowFailure> {
        let window = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("Engine Editor")
                        .with_inner_size(LogicalSize::new(1100.0, 720.0)),
                )
                .context("creating the editor window")
                .map_err(WindowFailure::Other)?,
        );
        let descriptor = wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        ));
        let (gpu, surface) = pollster::block_on(GpuContext::for_window(
            descriptor,
            window.clone(),
            |window| window.inner_size().into(),
            choose_window_format,
        ))
        .context("initializing wgpu for the editor")
        .map_err(WindowFailure::Gpu)?;

        tracing::info!(format = ?surface.format(), "Editor framebuffer selected");
        let egui_ctx = egui::Context::default();
        let egui_winit = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let viewport = ViewportTarget::new(&gpu.device);
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let mut egui_renderer = egui_wgpu::Renderer::new(
            &gpu.device,
            surface.format(),
            egui_wgpu::RendererOptions {
                dithering: false,
                ..Default::default()
            },
        );
        let viewport_texture = egui_renderer.register_native_texture(
            &gpu.device,
            viewport.color_view(),
            wgpu::FilterMode::Linear,
        );
        let focused = window.has_focus();
        Ok(Self {
            surface,
            viewport,
            renderer,
            asset_cache_revision: 0,
            egui_renderer,
            gpu,
            window,
            title: "Engine Editor".into(),
            egui_ctx,
            egui_winit,
            viewport_texture,
            dock: EditorDock::default(),
            camera: EditorCamera::default(),
            last_pick_frame: None,
            time: Time::default(),
            keys: InputState::default(),
            gameplay_input: InputState::default(),
            gameplay_focused: false,
            motion: Vec2::ZERO,
            focused,
            occluded: false,
            flying: false,
            cursor_grabbed: false,
            warned_grab: false,
            zoom_scroll_active: false,
        })
    }

    fn drawable(&self) -> bool {
        !self.occluded && self.window.is_minimized() != Some(true) && self.surface.is_drawable()
    }

    fn start_flight(&mut self) {
        if self.flying || !self.focused {
            return;
        }
        self.flying = true;
        self.reset_gameplay_focus();
        self.motion = Vec2::ZERO;
        self.egui_ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        let locked = self.window.set_cursor_grab(CursorGrabMode::Locked);
        self.cursor_grabbed = if let Err(locked_error) = locked {
            match self.window.set_cursor_grab(CursorGrabMode::Confined) {
                Ok(()) => true,
                Err(confined_error) => {
                    if !self.warned_grab {
                        tracing::warn!(%locked_error, %confined_error, "Camera flying without cursor grab");
                        self.warned_grab = true;
                    }
                    false
                }
            }
        } else {
            true
        };
        self.window.set_cursor_visible(false);
    }

    fn stop_flight(&mut self) {
        if !self.flying {
            return;
        }
        self.flying = false;
        self.motion = Vec2::ZERO;
        if self.cursor_grabbed {
            self.cursor_grabbed = false;
            if let Err(error) = self.window.set_cursor_grab(CursorGrabMode::None) {
                tracing::warn!(%error, "Could not release the camera cursor grab");
            }
        }
        self.window.set_cursor_visible(true);
    }

    fn reset_gameplay_focus(&mut self) {
        self.gameplay_focused = false;
        self.gameplay_input.release_all();
        self.gameplay_input.end_frame();
    }

    fn redraw(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: &mut EditorState,
    ) -> Result<(), WindowFailure> {
        if !self.drawable() {
            return Ok(());
        }
        let Some(frame) = self
            .surface
            .acquire(&self.gpu)
            .map_err(WindowFailure::Gpu)?
        else {
            return Ok(());
        };

        self.time.update(Instant::now());
        let raw = self.egui_winit.take_egui_input(&self.window);
        let wheel_event = raw
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::MouseWheel { .. }));
        let mut interaction = ViewportInput::default();
        let mut first_pass = true;
        let max_dimension = self.gpu.device.limits().max_texture_dimension_2d;
        let mut output = self.egui_ctx.run_ui(raw, |ui| {
            let this_pass = self.dock.show(
                ui,
                self.viewport_texture,
                state,
                self.flying,
                self.camera,
                max_dimension,
            );
            interaction.pixels = this_pass.pixels;
            interaction.hovered = this_pass.hovered;
            interaction.game_focus = this_pass.game_focus;
            if first_pass {
                interaction.start_flight = this_pass.start_flight;
                interaction.scroll_points = this_pass.scroll_points;
                interaction.pick_uv = this_pass.pick_uv;
                first_pass = false;
            }
        });
        let viewport_visible = !interaction.pixels.contains(&0);
        if viewport_visible && interaction.start_flight {
            self.start_flight();
        }
        if viewport_visible
            && interaction.game_focus
            && self.focused
            && !self.flying
            && state.mode() == EditorMode::Play
        {
            self.gameplay_focused = true;
        } else {
            self.reset_gameplay_focus();
        }
        // The egui image the user clicked is the last completed viewport frame.
        // Ignore a result belonging to another loaded scene or simulation world.
        if !self.flying
            && self.focused
            && let (Some(uv), Some(frame)) = (interaction.pick_uv, self.last_pick_frame)
            && frame.mode == state.mode()
            && frame.asset_revision == state.asset_cache_revision()
            && let Some(ray) = PickingRay::from_viewport(frame.view_projection, uv)
        {
            let selection = self
                .renderer
                .pick_last_frame(ray, &state.assets)
                .and_then(|entity| state.scene().uuid(entity));
            if let Err(error) = state.select_from_viewport(selection) {
                tracing::error!(error = %format_args!("{error:#}"), "Could not change selection");
            }
        }
        let simulation_timings = state.update_scene(self.time.raw_delta(), &mut self.gameplay_input)
            .unwrap_or_else(|error| {
                tracing::error!(error = %format_args!("{error:#}"), "Simulation error; Play paused");
                Default::default()
            });
        self.gameplay_input.end_frame();
        let title = state.title();
        if self.title != title {
            self.window.set_title(&title);
            self.title = title;
        }
        if self.flying {
            // The integration must not re-show the cursor while it is grabbed.
            output.platform_output.cursor_icon = egui::CursorIcon::None;
        }
        // Keep egui's normalized smoothing within the viewport that received the
        // wheel event; moving in from a different panel cannot inherit its scroll.
        if !interaction.hovered || !self.focused || self.flying {
            self.zoom_scroll_active = false;
        } else if wheel_event {
            self.zoom_scroll_active = true;
        }
        self.egui_winit.handle_platform_output_with_event_loop(
            &self.window,
            event_loop,
            output.platform_output,
        );

        if self.viewport.resize(&self.gpu.device, interaction.pixels) {
            self.egui_renderer.update_egui_texture_from_wgpu_texture(
                &self.gpu.device,
                self.viewport.color_view(),
                wgpu::FilterMode::Linear,
                self.viewport_texture,
            );
        }

        let motion = std::mem::take(&mut self.motion);
        if viewport_visible {
            let held = |key| if self.keys.is_down(key) { 1.0 } else { 0.0 };
            self.camera = camera::advance(
                self.camera,
                CameraInput {
                    flying: self.flying,
                    movement: Vec3::new(
                        held(KeyCode::KeyD) - held(KeyCode::KeyA),
                        held(KeyCode::KeyE) - held(KeyCode::KeyQ),
                        held(KeyCode::KeyW) - held(KeyCode::KeyS),
                    ),
                    mouse_motion: motion,
                    scroll_points: if self.zoom_scroll_active {
                        interaction.scroll_points
                    } else {
                        0.0
                    },
                },
                self.time.delta(),
            );
        } else {
            self.stop_flight();
        }
        if state.asset_cache_revision() != self.asset_cache_revision {
            self.renderer.clear_non_builtin();
            self.asset_cache_revision = state.asset_cache_revision();
        }

        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in deltas {
                self.egui_renderer
                    .update_texture(&self.gpu.device, &self.gpu.queue, id, &delta);
            }
        }
        let free_after_present = std::mem::take(&mut output.textures_delta.free);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: frame.size(),
            pixels_per_point: output.pixels_per_point,
        };
        let jobs = self
            .egui_ctx
            .tessellate(output.shapes, screen.pixels_per_point);
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("3D viewport then editor GUI"),
            });
        let (render_stats, render_timings) = if viewport_visible {
            let [width, height] = self.viewport.size();
            let projection = EditorCamera::projection(width as f32 / height as f32);
            let view_projection = projection * self.camera.view();
            let encoded = self.renderer.encode(
                &self.gpu.device,
                &self.gpu.queue,
                &mut encoder,
                PbrFrame {
                    target: (&self.viewport).into(),
                    scene: state.scene(),
                    assets: &state.assets,
                    camera: ViewportCamera {
                        view_projection,
                        position: self.camera.position,
                    },
                    settings: self.dock.viewport_settings(),
                },
            );
            if let Err(error) = encoded {
                // A failed encoder can return before surface.present checks the
                // callback flag. Keep the original encode error in the report.
                return Err(
                    if matches!(error, RenderError::Staging(_)) || self.gpu.check_device().is_err()
                    {
                        WindowFailure::Gpu(error.into())
                    } else {
                        WindowFailure::Other(error.into())
                    },
                );
            }
            self.last_pick_frame = Some(PickFrame {
                view_projection,
                mode: state.mode(),
                asset_revision: state.asset_cache_revision(),
            });
            (self.renderer.stats(), self.renderer.cpu_timings())
        } else {
            self.last_pick_frame = None;
            (RenderStats::default(), RenderTimings::default())
        };
        self.dock.record_stats(
            self.time.raw_delta(),
            simulation_timings,
            render_timings,
            render_stats,
            state.scene().entity_count(),
        );
        let callbacks = self.egui_renderer.update_buffers(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            &jobs,
            &screen,
        );
        debug_assert!(
            callbacks.is_empty(),
            "the editor dock does not register egui paint callbacks"
        );
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("editor GUI"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: frame.view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.egui_renderer.render(&mut pass, &jobs, &screen);
        }
        self.window.pre_present_notify();
        self.surface
            .present(&self.gpu, frame, encoder.finish())
            .map_err(WindowFailure::Gpu)?;
        self.keys.end_frame();
        for id in &free_after_present {
            self.egui_renderer.free_texture(id);
        }
        Ok(())
    }
}

struct EditorApp {
    state: EditorState,
    window: Option<EditorWindow>,
    error: Option<anyhow::Error>,
    parallel_culling_ready: bool,
}

impl EditorApp {
    fn fail(&mut self, event_loop: &ActiveEventLoop, failure: WindowFailure) {
        if self.error.is_some() {
            return;
        }
        let error = match failure {
            WindowFailure::Other(error) => error,
            WindowFailure::Gpu(error) => {
                let root = self.state.asset_browser.root().to_owned();
                match self.state.recover_scene(&root) {
                    Ok(Some(path)) => {
                        tracing::warn!(path = %path.display(), "Saved scene recovery copy");
                        eprintln!(
                            "engine_editor: saved scene recovery copy to {}",
                            path.display()
                        );
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::error!(error = %format_args!("{error:#}"), "Could not save scene recovery copy");
                        eprintln!("engine_editor: could not save scene recovery copy: {error:#}");
                    }
                }
                error
            }
        };
        if let Some(window) = &mut self.window {
            window.stop_flight();
        }
        tracing::error!(error = %format_args!("{error:#}"), "Editor stopped");
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for EditorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match EditorWindow::open(event_loop) {
                Ok(mut window) => {
                    if !self.parallel_culling_ready {
                        window.dock.start_with_serial_culling();
                    }
                    window.window.request_redraw();
                    self.window = Some(window);
                }
                Err(error) => self.fail(event_loop, error),
            }
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(mut window) = self.window.take() {
            window.stop_flight();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        if window.window.id() != window_id {
            return;
        }

        let _ = window.egui_winit.on_window_event(&window.window, &event);
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                window.stop_flight();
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
                    self.fail(event_loop, WindowFailure::Gpu(error));
                } else if window.drawable() {
                    window.window.request_redraw();
                } else {
                    window.stop_flight();
                }
            }
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded;
                if occluded {
                    window.reset_gameplay_focus();
                    window.zoom_scroll_active = false;
                    window.stop_flight();
                } else if window.drawable() {
                    window.window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                window.focused = focused;
                if !focused {
                    window.keys.release_all();
                    window.reset_gameplay_focus();
                    window.zoom_scroll_active = false;
                    window.stop_flight();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    let logical = game_input::map_key(key);
                    match event.state {
                        ElementState::Pressed => {
                            window.keys.press(key);
                            if let Some(logical) = logical
                                && window.gameplay_focused
                            {
                                window.gameplay_input.press(logical);
                            }
                        }
                        ElementState::Released => {
                            window.keys.release(key);
                            if let Some(logical) = logical
                                && !game_input::alias_still_down(key, &window.keys)
                            {
                                window.gameplay_input.release(logical);
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => {
                window.stop_flight();
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = window.redraw(event_loop, &mut self.state) {
                    self.fail(event_loop, error);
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
            && let DeviceEvent::MouseMotion { delta } = event
        {
            let motion = Vec2::new(delta.0 as f32, delta.1 as f32);
            if window.flying {
                window.motion += motion;
            } else if window.gameplay_focused {
                window.gameplay_input.add_mouse_delta(motion);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            // Handle a reported device loss even if the window is occluded.
            if let Err(error) = window.gpu.check_device() {
                self.fail(event_loop, WindowFailure::Gpu(error));
            } else if window.drawable() {
                window.window.request_redraw();
            }
        }
    }
}

fn run() -> Result<()> {
    let log_buffer = logging::install(512).context("installing tracing")?;
    let parallel_culling_ready = match engine_render::initialize_culling_workers() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "Could not register the editor thread as a Rayon worker; starting with serial culling");
            false
        }
    };
    let event_loop = EventLoop::new().context("creating the window event loop")?;
    let mut app = EditorApp {
        state: EditorState::new(log_buffer)?,
        window: None,
        error: None,
        parallel_culling_ready,
    };
    event_loop
        .run_app(&mut app)
        .context("running the window loop")?;
    if let Some(error) = app.error {
        return Err(error);
    }
    tracing::info!("Editor closed");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("engine_editor: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_gamma_8_bit_targets_and_otherwise_preserves_surface_order() -> Result<()> {
        use wgpu::TextureFormat::*;
        assert_eq!(
            choose_window_format(&[Bgra8UnormSrgb, Bgra8Unorm])?,
            Bgra8Unorm
        );
        assert_eq!(
            choose_window_format(&[Rgba8UnormSrgb, Rgba16Float])?,
            Rgba8UnormSrgb
        );
        assert_eq!(choose_window_format(&[Rgba8UnormSrgb])?, Rgba8UnormSrgb);
        assert!(choose_window_format(&[]).is_err());
        Ok(())
    }
}
