//! Native editor window with one docked viewport.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod asset_browser;
mod blueprint;
mod camera;
mod console;
mod dialogue;
mod dock;
mod document_files;
mod export;
mod fluent;
#[path = "../../shared/game_camera.rs"]
mod game_camera;
#[path = "../../shared/game_input.rs"]
mod game_input;
mod game_state;
#[path = "../../shared/game_ui.rs"]
mod game_ui;
mod gizmo;
mod graph_view;
mod hierarchy;
mod inspector;
mod launch;
mod layout;
mod navigation_view;
mod new_file;
mod picker;
mod placement;
mod prefab_editor;
mod state;
mod stats;
mod terrain;
mod toolbar;
#[cfg(test)]
mod typing;
mod undo;
mod waypoints;

use std::{
    env,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use camera::{CameraDrag, CameraInput, CameraZoom, EditorCamera};
use dock::{DragMode, EditorDock, ViewportInput};
use engine_core::{
    InputState, Key, Time,
    logging::{self, LogBuffer},
};
use engine_launch::{Choice, StartupMode};
use engine_project::{Project, ProjectResolution, RecentProject, resolve_project};
use engine_render::{
    GpuContext, PbrFrame, PbrRenderer, PickingRay, RenderError, RenderStats, RenderTimings,
    ViewportCamera, ViewportTarget, WindowSurface,
};
use engine_scripting::GameUiMode;
use glam::{Mat4, Vec2, Vec3};
use launch::Launch;
use layout::{Area, Layout, WindowPlace};
use state::{EditorMode, EditorState};
use toolbar::{Leave, ProjectRequest};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    platform::run_on_demand::EventLoopExtRunOnDemand as _,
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
    place: WindowPlace,
    place_changed: bool,
    egui_ctx: egui::Context,
    egui_winit: egui_winit::State,
    viewport_texture: egui::TextureId,
    dock: EditorDock,
    camera: EditorCamera,
    /// Where Stop returns the camera.
    edit_camera: Option<EditorCamera>,
    navigation_pivot: Option<Vec3>,
    last_pivot_distance: f32,
    last_pick_frame: Option<PickFrame>,
    time: Time,
    keys: InputState<KeyCode>,
    gameplay_input: InputState<Key>,
    gameplay_cursor: game_input::GameCursor,
    game_ui: game_ui::GameUi,
    /// The mouse and keyboard belong to the game. The viewport shows the game
    /// without this too.
    play_focused: bool,
    viewport_rect: Option<egui::Rect>,
    pointer_pixels: Option<egui::Pos2>,
    shift_down: bool,
    motion: Vec2,
    focused: bool,
    occluded: bool,
    flying: bool,
    cursor_grabbed: bool,
    warned_grab: bool,
}

#[derive(Clone, Copy)]
struct PickFrame {
    camera: EditorCamera,
    view_projection: Mat4,
    mode: EditorMode,
    scene_revision: u64,
}

enum WindowFailure {
    Gpu(anyhow::Error),
    Other(anyhow::Error),
}

const GPU_LOSS_ENV: &str = "ENGINE_EDITOR_SIMULATE_GPU_LOSS_SECS";

struct GpuLossSimulation {
    started: Instant,
    delay: Duration,
}

impl GpuLossSimulation {
    fn from_env() -> Option<Self> {
        let value = env::var_os(GPU_LOSS_ENV)?;
        let Some(delay) = value.to_str().and_then(parse_gpu_loss_delay) else {
            tracing::warn!("{GPU_LOSS_ENV} must be a positive integer in seconds; ignoring it");
            return None;
        };
        tracing::warn!("GPU loss will be simulated in {} s", delay.as_secs());
        Some(Self {
            started: Instant::now(),
            delay,
        })
    }
}

fn parse_gpu_loss_delay(seconds: &str) -> Option<Duration> {
    seconds
        .parse::<NonZeroU64>()
        .ok()
        .map(|value| Duration::from_secs(value.get()))
}

impl EditorWindow {
    fn open(
        event_loop: &ActiveEventLoop,
        title: String,
        asset_root: &std::path::Path,
        layout: &Layout,
    ) -> Result<Self, WindowFailure> {
        let mut attributes = WindowAttributes::default()
            .with_title(title.as_str())
            .with_inner_size(LogicalSize::new(1440.0, 900.0))
            .with_min_inner_size(LogicalSize::new(800.0, 500.0))
            .with_maximized(layout.window.maximized);
        let screens: Vec<_> = event_loop
            .available_monitors()
            .map(|monitor| Area::new(monitor.position(), monitor.size()))
            .collect();
        if let Some(area) = layout.window.restored_on(&screens) {
            attributes = attributes
                .with_position(area.position())
                .with_inner_size(area.size());
        }
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .context("creating the editor window")
                .map_err(WindowFailure::Other)?,
        );
        let descriptor =
            engine_render::window_instance_descriptor(Box::new(event_loop.owned_display_handle()));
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
        engine_launch::install_tool_theme(&egui_ctx);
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
        let game_ui = game_ui::GameUi::new(
            &window,
            event_loop,
            &gpu,
            wgpu::TextureFormat::Rgba8Unorm,
            asset_root,
        );
        Ok(Self {
            surface,
            viewport,
            renderer,
            asset_cache_revision: 0,
            egui_renderer,
            gpu,
            window,
            title,
            place: layout.window,
            place_changed: false,
            egui_ctx,
            egui_winit,
            viewport_texture,
            dock: EditorDock::with_panels(&layout.panels),
            camera: EditorCamera::default(),
            edit_camera: None,
            navigation_pivot: None,
            last_pivot_distance: camera::default_pivot_distance(),
            last_pick_frame: None,
            time: Time::default(),
            keys: InputState::default(),
            gameplay_input: InputState::default(),
            gameplay_cursor: game_input::GameCursor::default(),
            game_ui,
            play_focused: false,
            viewport_rect: None,
            pointer_pixels: None,
            shift_down: false,
            motion: Vec2::ZERO,
            focused,
            occluded: false,
            flying: false,
            cursor_grabbed: false,
            warned_grab: false,
        })
    }

    /// Ask about unsaved work before leaving. True when there is none.
    fn may_leave(&mut self, state: &mut EditorState, leave: Leave) -> bool {
        self.reset_gameplay_focus();
        self.cancel_navigation();
        if !self.dock.export_holds_window() && self.dock.request_leave(state, leave).is_some() {
            return true;
        }
        // The question is drawn in this window, which can be closed from the
        // taskbar while it is minimized.
        self.window.set_minimized(false);
        self.window.focus_window();
        self.window.request_redraw();
        false
    }

    /// Modifiers as of the latest event, which egui may not have seen yet.
    fn modifiers(&self) -> egui::Modifiers {
        self.egui_winit
            .egui_input()
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::ModifiersChanged(modifiers) => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_else(|| self.egui_ctx.input(|input| input.modifiers))
    }

    fn report_project_error(&self, error: &anyhow::Error) {
        tracing::error!(error = %format_args!("{error:#}"), "Project operation failed");
        engine_launch::show_error(
            Some(self.window.as_ref()),
            "Engine Editor",
            &format!("{error:#}"),
        );
    }

    fn reset_project(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: &EditorState,
        theme: &engine_ui::UiTheme,
        fonts: &[(String, Vec<u8>)],
        recent_projects: Vec<RecentProject>,
        parallel_culling_ready: bool,
    ) {
        self.dock = EditorDock::with_panels(&self.dock.panels());
        self.dock.set_recent_projects(recent_projects);
        if !parallel_culling_ready {
            self.dock.start_with_serial_culling();
        }
        self.renderer.clear_non_builtin();
        self.asset_cache_revision = state.asset_cache_revision();
        self.game_ui = game_ui::GameUi::new(
            &self.window,
            event_loop,
            &self.gpu,
            wgpu::TextureFormat::Rgba8Unorm,
            state.asset_browser.root(),
        );
        self.game_ui.configure(theme, fonts);
        self.keys.release_all();
        self.shift_down = false;
        self.camera = EditorCamera::default();
        self.edit_camera = None;
        self.last_pivot_distance = camera::default_pivot_distance();
        self.last_pick_frame = None;
        self.viewport_rect = None;
        self.pointer_pixels = None;
        self.title = state.title();
        self.window.set_title(&self.title);
        self.window.request_redraw();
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

    fn cancel_navigation(&mut self) {
        self.stop_flight();
        self.dock.cancel_navigation();
        self.navigation_pivot = None;
    }

    fn pick_scene_hit(
        &self,
        state: &EditorState,
        ray: PickingRay,
        has_mesh_frame: bool,
    ) -> Option<(engine_scene::Entity, f32)> {
        let mesh = has_mesh_frame
            .then(|| self.renderer.pick_last_frame_hit(ray, &state.assets))
            .flatten();
        let limit = mesh.map_or(ray.max_distance(), |(_, distance)| distance);
        let terrain = state.scene().raycast_terrain(
            &state.assets,
            ray.point_at(0.0),
            ray.direction(),
            limit,
            |_| true,
        );
        if let Some(hit) = terrain
            && mesh.is_none_or(|(_, distance)| hit.distance < distance - 1e-5)
        {
            return Some((hit.entity, hit.distance));
        }
        mesh
    }

    fn pick_navigation_pivot(&self, state: &EditorState, aspect: f32, uv: Vec2) -> Option<Vec3> {
        let frame = self.last_pick_frame.filter(|frame| {
            frame.mode == state.mode() && frame.scene_revision == state.scene_revision()
        });
        // Start from the displayed image. If an earlier wheel event in this
        // redraw already moved the eye, cast from the new pose instead.
        let view_projection = frame
            .filter(|frame| frame.camera == self.camera)
            .map_or_else(
                || EditorCamera::projection(aspect) * self.camera.view(),
                |frame| frame.view_projection,
            );
        let ray = PickingRay::from_viewport(view_projection, uv)?;
        let surface = self
            .pick_scene_hit(state, ray, frame.is_some())
            .map(|(_, distance)| ray.point_at(distance));
        Some(camera::choose_pivot(
            self.camera.position,
            ray.direction(),
            surface,
            self.last_pivot_distance,
        ))
    }

    fn advance_camera(
        &mut self,
        interaction: ViewportInput,
        state: &EditorState,
        max_dimension: u32,
    ) {
        if interaction.pixels.contains(&0) || !self.focused {
            self.cancel_navigation();
            return;
        }
        let aspect = gizmo::target_aspect(interaction.pixels, max_dimension);
        let drag = interaction.navigation.drag.and_then(|drag| {
            if let Some(uv) = drag.start_uv {
                self.navigation_pivot = self.pick_navigation_pivot(state, aspect, uv);
            }
            let pivot = self.navigation_pivot?;
            Some(match drag.mode {
                DragMode::Orbit => CameraDrag::Orbit {
                    pivot,
                    points: drag.points,
                },
                DragMode::Pan => CameraDrag::Pan {
                    pivot,
                    points: drag.points,
                    viewport_points: drag.viewport_points,
                    aspect,
                },
            })
        });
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
                mouse_motion: std::mem::take(&mut self.motion),
                drag,
                zoom: None,
            },
            self.time.delta(),
        );
        if let Some(pivot) = self.navigation_pivot {
            self.last_pivot_distance = self.camera.position.distance(pivot);
        }
        if !interaction.navigation.dragging {
            self.navigation_pivot = None;
        }
        let scroll = self.dock.take_scroll();
        if !self.flying && !interaction.navigation.blocked {
            for &dock::ViewportScroll { uv, steps } in &scroll {
                if let Some(pivot) = self.pick_navigation_pivot(state, aspect, uv) {
                    self.camera = camera::advance(
                        self.camera,
                        CameraInput {
                            zoom: Some(CameraZoom { pivot, steps }),
                            ..Default::default()
                        },
                        self.time.delta(),
                    );
                    self.last_pivot_distance = self.camera.position.distance(pivot);
                }
            }
        }
        self.dock.reuse_scroll(scroll);
    }

    fn set_gameplay_capture(&mut self, active: bool) {
        self.gameplay_cursor.set(
            &self.window,
            active,
            &mut self.keys,
            &mut self.gameplay_input,
        );
    }

    fn reset_gameplay_focus(&mut self) {
        if std::mem::take(&mut self.play_focused) {
            self.game_ui.clear(&self.window);
        }
        self.set_gameplay_capture(false);
        self.gameplay_input.reset();
    }

    fn sync_gameplay_cursor(&mut self, state: &EditorState) {
        self.set_gameplay_capture(
            self.play_focused
                && self.focused
                && state.mode() == EditorMode::Play
                && state
                    .simulation()
                    .is_some_and(|sim| sim.presentation().mode == GameUiMode::Game),
        );
    }

    fn accepts_script_input(&self, state: &EditorState) -> bool {
        self.focused
            && self.play_focused
            && state.mode() == EditorMode::Play
            && !self.game_ui.keyboard()
            && (self.gameplay_cursor.captured()
                || state
                    .simulation()
                    .is_some_and(|sim| sim.presentation().mode == GameUiMode::Menu))
    }

    fn redraw(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: &mut EditorState,
        gpu_loss: Option<&GpuLossSimulation>,
    ) -> Result<(), WindowFailure> {
        if !self.drawable() {
            return Ok(());
        }
        // Moving and maximizing send several events; look when they are over.
        if std::mem::take(&mut self.place_changed) {
            self.place.record(&self.window);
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
        let mut interaction = ViewportInput::default();
        let mut first_pass = true;
        let max_dimension = self.gpu.device.limits().max_texture_dimension_2d;
        self.dock
            .set_game_capture(self.play_focused && state.mode() == EditorMode::Play);
        let mut output = self.egui_ctx.run_ui(raw, |ui| {
            let this_pass = self.dock.show(
                ui,
                self.viewport_texture,
                state,
                self.flying,
                self.camera,
                max_dimension,
            );
            interaction.accept_pass(this_pass, first_pass);
            first_pass = false;
        });
        if let Some(request) = state.items.take_icon_request() {
            let result = request.generate(
                state.assets.root(),
                &self.gpu.adapter,
                &self.gpu.device,
                &self.gpu.queue,
            );
            if state.items.icon_finished(request, result) {
                state.asset_browser.refresh();
            }
        }
        let viewport_visible = !interaction.pixels.contains(&0);
        self.viewport_rect = interaction.rect.filter(|_| viewport_visible);
        if viewport_visible && interaction.navigation.start_flight {
            self.start_flight();
        }
        if interaction.game_view {
            self.cancel_navigation();
        }
        if viewport_visible
            && interaction.game_view
            && self.focused
            && state.mode() == EditorMode::Play
        {
            if interaction.capture_requested {
                self.play_focused = true;
                self.sync_gameplay_cursor(state);
            }
        } else {
            self.reset_gameplay_focus();
        }
        // The egui image the user clicked is the last completed viewport frame.
        // Ignore a result belonging to another loaded scene or simulation world.
        if !self.flying
            && !self.play_focused
            && !interaction.navigation.blocked
            && self.focused
            && let Some(id) = interaction.pick_waypoint
        {
            if let Err(error) = state.select_viewport(Some(id), interaction.pick_toggle) {
                tracing::error!(error = %format_args!("{error:#}"), "Could not select waypoint");
            }
        } else if !self.flying
            && !self.play_focused
            && !interaction.navigation.blocked
            && self.focused
            && let (Some(uv), Some(frame)) = (interaction.pick_uv, self.last_pick_frame)
            && frame.mode == state.mode()
            && frame.scene_revision == state.scene_revision()
            && let Some(ray) = PickingRay::from_viewport(frame.view_projection, uv)
        {
            let selection = self
                .pick_scene_hit(state, ray, true)
                .and_then(|(entity, _)| {
                    state
                        .scene()
                        .equipment_visual_owner(entity)
                        .or_else(|| state.scene().uuid(entity))
                });
            if let Err(error) = state.select_viewport(selection, interaction.pick_toggle) {
                tracing::error!(error = %format_args!("{error:#}"), "Could not change selection");
            }
        }
        if let Some((path, uv)) = self.dock.take_prefab_drop() {
            let frame = self.last_pick_frame.filter(|frame| {
                frame.mode == state.mode() && frame.scene_revision == state.scene_revision()
            });
            let aspect = gizmo::target_aspect(interaction.pixels, max_dimension);
            let view_projection = frame.map_or_else(
                || EditorCamera::projection(aspect) * self.camera.view(),
                |frame| frame.view_projection,
            );
            let position = PickingRay::from_viewport(view_projection, uv).and_then(|ray| {
                let hit = self.pick_scene_hit(state, ray, frame.is_some());
                prefab_editor::drop_position(ray, hit.map(|(_, distance)| distance))
            });
            if let Some(position) = position {
                if let Err(error) = state.instantiate_prefab(&path, None, position) {
                    tracing::error!(%path, error = %format_args!("{error:#}"), "Prefab drop failed");
                }
            } else {
                tracing::warn!(%path, "No surface or ground under the prefab drop");
            }
        }
        if !interaction.game_view {
            self.advance_camera(interaction, state, max_dimension);
        }
        if interaction.placement.drop
            && let Err(error) = state.drop_selection_to_surfaces()
        {
            tracing::error!(error = %format_args!("{error:#}"), "Could not drop selection");
        }
        if interaction.placement.frame {
            match state.selected_bounds() {
                Ok(Some(bounds)) => {
                    let aspect = gizmo::target_aspect(interaction.pixels, max_dimension);
                    self.camera = self.camera.frame_sphere(
                        bounds.center(),
                        bounds.half_extents().length(),
                        aspect,
                    );
                    self.last_pivot_distance = self.camera.position.distance(bounds.center());
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(error = %format_args!("{error:#}"), "Could not frame selection")
                }
            }
        }

        if state.mode() != EditorMode::Play {
            state.assets.poll_terrain_changes();
            state.assets.poll_marker_changes();
        }
        let watch_files = !self.play_focused;
        if let Some(simulation) = state.simulation_mut() {
            simulation.set_watch_files(watch_files);
        }
        let simulation_timings = state.update_scene(self.time.raw_delta(), &mut self.gameplay_input)
            .unwrap_or_else(|error| {
                tracing::error!(error = %format_args!("{error:#}"), "Simulation error; Play paused");
                Default::default()
            });
        self.gameplay_input.end_frame();
        camera::keep_for_edit(
            &mut self.camera,
            &mut self.edit_camera,
            state.mode() == EditorMode::Edit,
        );
        if state.mode() != EditorMode::Play {
            self.reset_gameplay_focus();
        } else {
            self.sync_gameplay_cursor(state);
        }
        let title = state.title();
        if self.title != title {
            self.window.set_title(&title);
            self.title = title;
        }
        if self.flying || self.gameplay_cursor.captured() {
            // The integration must not re-show the cursor while it is grabbed.
            output.platform_output.cursor_icon = egui::CursorIcon::None;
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
            let aspect = width as f32 / height as f32;
            let game_camera = interaction
                .game_view
                .then(|| {
                    game_camera::camera_with_preference(
                        state.scene(),
                        aspect,
                        state
                            .simulation()
                            .and_then(engine_game::Simulation::preferred_camera),
                    )
                    .ok()
                })
                .flatten();
            let view_projection = EditorCamera::projection(aspect) * self.camera.view();
            let mut settings = self.dock.viewport_settings();
            settings.overlay = state.mode() == EditorMode::Edit;
            if let Some(triangles) = self.dock.take_navigation_triangles()
                && let Err(error) = self.renderer.set_overlay(&self.gpu.device, &triangles)
            {
                tracing::error!(%error, "Could not show the navigation map");
            }
            let (camera, post_process) = if let Some((camera, exposure, post)) = game_camera {
                settings.ev100 = exposure;
                settings.grid = false;
                (camera, post)
            } else {
                let post = (state.mode() == EditorMode::Edit && self.dock.preview_post())
                    .then(|| {
                        game_camera::post_process(
                            state.scene(),
                            state.scene().first_render_camera_uuid(),
                        )
                    })
                    .flatten();
                (
                    ViewportCamera {
                        view_projection,
                        position: self.camera.position,
                    },
                    post,
                )
            };
            let day_cycle = if let Some(simulation) = state.simulation() {
                simulation.day_cycle_sample()
            } else {
                state.day_cycle_preview().and_then(|(_, minute)| {
                    state.scene().active_day_cycle(f64::from(minute) * 60.0)
                })
            };
            let encoded = self.renderer.encode(
                &self.gpu.device,
                &self.gpu.queue,
                &mut encoder,
                PbrFrame {
                    target: (&self.viewport).into(),
                    scene: state.scene(),
                    assets: &state.assets,
                    camera,
                    settings,
                    post_process,
                    day_cycle,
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
            if game_camera.is_some()
                && let Some(rect) = self.viewport_rect
                && let Some(simulation) = state.simulation_mut()
            {
                self.game_ui.draw(
                    game_ui::Overlay {
                        window: &self.window,
                        event_loop,
                        gpu: &self.gpu,
                        view: self.viewport.color_view(),
                        size: [width, height],
                        origin_pixels: rect.min.to_vec2() * self.egui_ctx.pixels_per_point(),
                        encoder: &mut encoder,
                        input: self.play_focused,
                    },
                    simulation.presentation_mut(),
                );
                if self.game_ui.keyboard() {
                    self.keys.reset();
                    self.gameplay_input.reset();
                }
            }
            self.last_pick_frame = game_camera.is_none().then_some(PickFrame {
                camera: self.camera,
                view_projection,
                mode: state.mode(),
                scene_revision: state.scene_revision(),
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
        if gpu_loss.is_some_and(|simulation| simulation.started.elapsed() >= simulation.delay) {
            // Present and egui cleanup are complete. Take the normal error path
            // before any queued event can touch the destroyed device.
            self.gpu.simulate_device_loss();
            self.gpu.check_device().map_err(WindowFailure::Gpu)?;
        }
        Ok(())
    }
}

struct EditorApp {
    state: EditorState,
    ui_theme: engine_ui::UiTheme,
    ui_fonts: Vec<(String, Vec<u8>)>,
    recent_projects: Vec<RecentProject>,
    window: Option<EditorWindow>,
    error: Option<anyhow::Error>,
    /// Unsaved work was saved or knowingly dropped.
    settled: bool,
    parallel_culling_ready: bool,
    gpu_loss: Option<GpuLossSimulation>,
    config_dir: PathBuf,
}

impl EditorApp {
    fn project_action(&mut self, event_loop: &ActiveEventLoop, request: ProjectRequest) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        let result = (|| -> Result<()> {
            let parent = Some(window.window.as_ref());
            let project = match request {
                ProjectRequest::OpenFolder => engine_launch::pick_project_folder(parent)
                    .as_deref()
                    .map(launch::open_project)
                    .transpose()?,
                ProjectRequest::NewProject => engine_launch::create_project(parent)?,
                ProjectRequest::Recent(root) => Some(launch::open_project(&root)?),
            };
            let Some(project) = project else {
                return Ok(());
            };
            if self
                .state
                .project()
                .is_some_and(|open| open.root() == project.root())
            {
                return Ok(());
            }

            // Keep the old project active if the replacement cannot be read.
            let (state, ui_theme, ui_fonts) = load_editor(project, self.state.logs.clone())?;
            self.state.stop();
            self.state = state;
            self.ui_theme = ui_theme;
            self.ui_fonts = ui_fonts;
            self.recent_projects = remember_open_project(&self.state);
            window.reset_project(
                event_loop,
                &self.state,
                &self.ui_theme,
                &self.ui_fonts,
                self.recent_projects.clone(),
                self.parallel_culling_ready,
            );
            Ok(())
        })();
        if let Err(error) = result {
            window.report_project_error(&error);
        }
    }

    fn export_game(&mut self) {
        let (Some(window), Some(project)) = (self.window.as_mut(), self.state.project()) else {
            return;
        };
        match engine_launch::program_path() {
            Ok(editor) => window
                .dock
                .export_game(project, &editor, &self.config_dir, |last| {
                    engine_launch::pick_export_folder(Some(window.window.as_ref()), last)
                }),
            Err(error) => window.report_project_error(
                &anyhow::Error::from(error).context("locating the editor executable"),
            ),
        }
    }

    /// Close the editor after unsaved work has been settled.
    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        self.settled = true;
        event_loop.exit();
    }

    fn recover_scene(&mut self) {
        let root = self.state.asset_browser.root().to_owned();
        match self.state.recover_scene(&root) {
            Ok(Some(path)) => {
                tracing::warn!(path = %path.display(), "Saved scene recovery copy");
                eprintln!(
                    "engine_editor: saved scene recovery copy to {}",
                    path.display()
                );
            }
            Ok(None) => tracing::info!("No unsaved scene changes; no recovery copy needed"),
            Err(error) => {
                tracing::error!(error = %format_args!("{error:#}"), "Could not save scene recovery copy");
                eprintln!("engine_editor: could not save scene recovery copy: {error:#}");
            }
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, failure: WindowFailure) {
        if self.error.is_some() {
            return;
        }
        let error = match failure {
            WindowFailure::Other(error) => error,
            WindowFailure::Gpu(error) => {
                self.recover_scene();
                error
            }
        };
        if let Some(window) = &mut self.window {
            window.cancel_navigation();
        }
        tracing::error!(error = %format_args!("{error:#}"), "Editor stopped");
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for EditorApp {
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // macOS can end the application from the Dock or at logout without
        // asking the window first.
        if !self.settled && self.error.is_none() {
            self.recover_scene();
        }
        if let Some(window) = &self.window
            && let Err(error) =
                Layout::new(window.place, window.dock.panels()).save(&self.config_dir)
        {
            tracing::warn!(error = %format_args!("{error:#}"), "Could not save the layout");
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match EditorWindow::open(
                event_loop,
                self.state.title(),
                self.state.asset_browser.root(),
                &Layout::load(&self.config_dir),
            ) {
                Ok(mut window) => {
                    window.game_ui.configure(&self.ui_theme, &self.ui_fonts);
                    window
                        .dock
                        .set_recent_projects(self.recent_projects.clone());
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
            window.reset_gameplay_focus();
            window.cancel_navigation();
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

        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            window.shift_down = modifiers.state().shift_key();
        }
        if let WindowEvent::CursorMoved { position, .. } = &event {
            window.pointer_pixels = Some(egui::pos2(position.x as f32, position.y as f32));
        } else if matches!(event, WindowEvent::CursorLeft { .. }) {
            window.pointer_pixels = None;
        }
        if window.play_focused
            && window.shift_down
            && matches!(&event, WindowEvent::KeyboardInput { event, is_synthetic: false, .. }
                if event.state == ElementState::Pressed && !event.repeat
                    // F1 needs Fn on a Mac keyboard.
                    && matches!(event.physical_key, PhysicalKey::Code(KeyCode::Escape | KeyCode::F1)))
        {
            if let Some(sim) = self.state.simulation_mut() {
                sim.presentation_mut().cancel_rebind();
            }
            window.reset_gameplay_focus();
            return;
        }
        let viewport_pointer =
            window
                .viewport_rect
                .zip(window.pointer_pixels)
                .is_some_and(|(rect, p)| {
                    rect.contains(
                        egui::Pos2::ZERO + p.to_vec2() / window.egui_ctx.pixels_per_point(),
                    )
                });
        let pointer_control = matches!(
            event,
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::Touch(_)
        );
        let keyboard_control = matches!(
            event,
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_)
        );
        if window.play_focused
            && (!pointer_control || viewport_pointer)
            && let Some(binding) = game_ui::pressed_binding(&event)
            && self
                .state
                .simulation_mut()
                .is_some_and(|sim| sim.capture_player_binding(binding))
        {
            return;
        }
        if window.play_focused
            && (!pointer_control
                || viewport_pointer
                || matches!(
                    event,
                    WindowEvent::MouseInput {
                        state: ElementState::Released,
                        ..
                    }
                ))
        {
            window.game_ui.event(&window.window, &event);
        }
        if !window.play_focused
            || (!keyboard_control
                && (!pointer_control || (!viewport_pointer && !window.gameplay_cursor.captured())))
        {
            let _ = window.egui_winit.on_window_event(&window.window, &event);
        }
        match event {
            WindowEvent::CloseRequested => {
                if window.may_leave(&mut self.state, Leave::Quit) {
                    self.quit(event_loop);
                }
            }
            WindowEvent::Destroyed => event_loop.exit(),
            WindowEvent::Moved(_) => window.place_changed = true,
            WindowEvent::Resized(size) => {
                window.place_changed = true;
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
                    window.reset_gameplay_focus();
                    window.cancel_navigation();
                }
            }
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded;
                if occluded {
                    window.reset_gameplay_focus();
                    window.cancel_navigation();
                } else if window.drawable() {
                    window.window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                window.focused = focused;
                if focused {
                    if let Err(error) = self.state.files_may_have_changed() {
                        tracing::error!(%error, "Could not reload returned models");
                    }
                } else {
                    window.keys.release_all();
                    window.shift_down = false;
                    if let Some(sim) = self.state.simulation_mut() {
                        sim.presentation_mut().cancel_rebind();
                    }
                    window.reset_gameplay_focus();
                    window.cancel_navigation();
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    // The usual application menu is off: its Quit ends the
                    // process without asking about unsaved work.
                    #[cfg(target_os = "macos")]
                    if event.state == ElementState::Pressed && window.modifiers().mac_cmd {
                        use winit::platform::macos::ActiveEventLoopExtMacOS as _;
                        match key {
                            KeyCode::KeyQ => {
                                if window.may_leave(&mut self.state, Leave::Quit) {
                                    self.quit(event_loop);
                                }
                                return;
                            }
                            KeyCode::KeyH => {
                                event_loop.hide_application();
                                return;
                            }
                            _ => {}
                        }
                    }
                    // egui-winit may not emit a key for OS clipboard shortcuts.
                    // Preserve this key for the separate scene clipboard.
                    if event.state == ElementState::Pressed
                        && !event.repeat
                        && !window.play_focused
                        && !window.egui_ctx.text_edit_focused()
                        && let Some(key) = match key {
                            KeyCode::KeyC => Some(egui::Key::C),
                            KeyCode::KeyV => Some(egui::Key::V),
                            _ => None,
                        }
                    {
                        let modifiers = window.modifiers();
                        if modifiers.command {
                            let raw = window.egui_winit.egui_input_mut();
                            raw.events.push(egui::Event::Key {
                                key,
                                physical_key: Some(key),
                                pressed: true,
                                repeat: false,
                                modifiers,
                            });
                        }
                    }
                    let logical = game_input::map_key(key);
                    match event.state {
                        ElementState::Pressed => {
                            window.keys.press(key);
                            if let Some(logical) = logical
                                && window.accepts_script_input(&self.state)
                                && !event.repeat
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
            WindowEvent::MouseInput { state, button, .. } => {
                if window.accepts_script_input(&self.state)
                    && (window.gameplay_cursor.captured()
                        || viewport_pointer
                        || state == ElementState::Released)
                {
                    let button = game_input::map_mouse(button);
                    if state == ElementState::Pressed {
                        window.gameplay_input.press_mouse(button);
                    } else {
                        window.gameplay_input.release_mouse(button);
                    }
                } else if button == MouseButton::Right && state == ElementState::Released {
                    window.stop_flight();
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if window.accepts_script_input(&self.state)
                    && (window.gameplay_cursor.captured() || viewport_pointer) =>
            {
                window
                    .gameplay_input
                    .add_mouse_wheel(game_input::wheel_lines(delta, window.window.scale_factor()));
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) =
                    window.redraw(event_loop, &mut self.state, self.gpu_loss.as_ref())
                {
                    self.fail(event_loop, error);
                } else {
                    match window.dock.continue_leaving(&mut self.state) {
                        Some(Leave::Quit) => self.quit(event_loop),
                        Some(Leave::Open(request)) => self.project_action(event_loop, request),
                        Some(Leave::Export) => self.export_game(),
                        None => {}
                    }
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
            } else if window.accepts_script_input(&self.state)
                && (window.gameplay_cursor.captured()
                    || window.viewport_rect.zip(window.pointer_pixels).is_some_and(
                        |(rect, pointer)| {
                            rect.contains(pointer / window.egui_ctx.pixels_per_point())
                        },
                    ))
            {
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

fn log_project_open(project: &Project) {
    tracing::info!(
        project_root = %project.root().display(),
        user_data_dir = %project.data_dir().display(),
        user_config_dir = %project.config_dir().display(),
        "Opening project"
    );
}

type EditorProject = (EditorState, engine_ui::UiTheme, Vec<(String, Vec<u8>)>);

fn load_editor(project: Project, logs: LogBuffer) -> Result<EditorProject> {
    log_project_open(&project);
    let ui_report = engine_localization::validate_project_ui(
        project.root(),
        project.languages(),
        project.default_language(),
    );
    game_ui::log_report(&ui_report);
    for problem in engine_game::validate_terrain_project(&project) {
        tracing::error!(%problem, "Terrain validation");
    }
    let (ui_theme, ui_fonts, _) = engine_localization::load_theme(project.root());
    let mut state = EditorState::open_project(project, logs)?;
    state.enable_audio();
    Ok((state, ui_theme, ui_fonts))
}

fn recent_projects() -> Vec<RecentProject> {
    engine_project::load_recent_projects().unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read recent projects");
        Vec::new()
    })
}

fn remember_open_project(state: &EditorState) -> Vec<RecentProject> {
    if let Some(project) = state.project()
        && let Err(error) = engine_project::remember_project(project)
    {
        tracing::warn!(%error, "Could not update recent projects");
    }
    recent_projects()
}

fn open_startup_project(
    launch: Launch,
    executable: &Path,
    recents: &[RecentProject],
    event_loop: &mut EventLoop<()>,
) -> Result<Option<Project>> {
    match launch {
        Launch::NewProject {
            directory,
            name,
            id,
        } => return Ok(Some(Project::create(directory, &name, id.as_deref())?)),
        Launch::Project(path) => return Ok(Some(launch::open_project(&path)?)),
        Launch::Auto => {}
        // These actions return before the event loop is created.
        Launch::Help | Launch::GenerateItemIcon { .. } => {
            unreachable!("headless launches do not open the startup chooser")
        }
    }
    let packaged = match resolve_project(None, executable, recents) {
        ProjectResolution::Explicit(path)
        | ProjectResolution::Adjacent(path)
        | ProjectResolution::Checkout(path)
        | ProjectResolution::Recent(path) => return Ok(Some(launch::open_project(&path)?)),
        ProjectResolution::Packaged(paths) => paths,
        ProjectResolution::Choose => Vec::new(),
    };
    let packaged: Vec<_> = packaged
        .into_iter()
        .map(|root| {
            let label = Project::open(&root).map_or_else(
                |_| root.display().to_string(),
                |project| project.name().into(),
            );
            Choice { root, label }
        })
        .collect();
    let recent: Vec<_> = recents
        .iter()
        .map(|item| Choice {
            root: item.root.clone(),
            label: item.name.clone(),
        })
        .collect();
    engine_launch::choose_project(event_loop, StartupMode::Editor, &packaged, &recent)
        .context("selecting an editor project")
}

fn run(log_path: &mut Option<PathBuf>, console: bool) -> Result<()> {
    let launch = Launch::parse(env::args_os().skip(1))?;
    if launch == Launch::Help {
        println!("{}", launch::USAGE);
        return Ok(());
    }
    let log_dir = engine_project::engine_config_dir().context("locating engine settings")?;
    *log_path = Some(log_dir.join("editor.log"));
    let file = engine_launch::open_rotating_log(&log_dir, "editor")
        .context("opening the editor log file")?;
    let log_buffer =
        logging::install_file_and_console(512, file, console).context("installing tracing")?;
    let executable = engine_launch::program_path().context("locating the editor executable")?;
    let recents = recent_projects();
    if let Launch::GenerateItemIcon { project, id } = launch {
        let project =
            launch::open_for_icon(resolve_project(project.as_deref(), &executable, &recents))?;
        log_project_open(&project);
        return inspector::items::generate_cli(&project, &id);
    }

    let mut events = EventLoop::builder();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS as _;
        events.with_default_menu(false);
    }
    let mut event_loop = events.build().context("creating the window event loop")?;
    let Some(project) = open_startup_project(launch, &executable, &recents, &mut event_loop)?
    else {
        tracing::info!("Project selection cancelled");
        return Ok(());
    };
    let (state, ui_theme, ui_fonts) = load_editor(project, log_buffer)?;
    let recent_projects = remember_open_project(&state);
    let gpu_loss = GpuLossSimulation::from_env();
    let parallel_culling_ready = match engine_render::initialize_culling_workers() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "Could not register the editor thread as a Rayon worker; starting with serial culling");
            false
        }
    };
    let mut app = EditorApp {
        state,
        ui_theme,
        ui_fonts,
        recent_projects,
        window: None,
        error: None,
        settled: false,
        parallel_culling_ready,
        gpu_loss,
        config_dir: log_dir,
    };
    event_loop
        .run_app_on_demand(&mut app)
        .context("running the window loop")?;
    if let Some(error) = app.error {
        return Err(error);
    }
    tracing::info!("Editor closed");
    Ok(())
}

fn main() -> ExitCode {
    let console = engine_launch::attach_parent_console();
    let mut log_path = None;
    match run(&mut log_path, console) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %format_args!("{error:#}"), "Engine Editor stopped");
            eprintln!("engine_editor: {error:#}");
            if !console {
                let log = log_path.map_or_else(
                    || "Editor log unavailable".to_owned(),
                    |path| format!("Editor log: {}", path.display()),
                );
                engine_launch::show_error(None, "Engine Editor", &format!("{error:#}\n\n{log}"));
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_loss_delay_requires_positive_integer_seconds() {
        assert_eq!(parse_gpu_loss_delay("5"), Some(Duration::from_secs(5)));
        assert_eq!(
            parse_gpu_loss_delay("18446744073709551615"),
            Some(Duration::from_secs(u64::MAX))
        );
        for invalid in ["0", "nonsense", "", "-5", "1.5", "18446744073709551616"] {
            assert_eq!(parse_gpu_loss_delay(invalid), None, "{invalid:?}");
        }
    }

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
