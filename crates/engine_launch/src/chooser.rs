use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use engine_project::Project;
use engine_render::{GpuContext, GpuContextOptions, WindowSurface};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::run_on_demand::EventLoopExtRunOnDemand as _,
    window::{Window, WindowAttributes, WindowId},
};

use crate::{LaunchError, native};

#[derive(Clone, Debug)]
pub struct Choice {
    pub root: PathBuf,
    pub label: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupMode {
    Editor,
    Runtime,
}

/// Run the launcher, returning the chosen project or `None` on cancellation.
/// No launcher window or GPU resources survive this call. Reuse the supplied
/// event loop for the main application rather than creating a second one.
pub fn choose_project(
    event_loop: &mut EventLoop<()>,
    mode: StartupMode,
    packaged: &[Choice],
    recent: &[Choice],
) -> Result<Option<Project>, LaunchError> {
    let native_picker = native::has_folder_picker();
    if mode == StartupMode::Runtime && packaged.is_empty() && recent.is_empty() && native_picker {
        return native::pick_project_folder(None)
            .map(Project::open)
            .transpose()
            .map_err(Into::into);
    }

    let mut app = Chooser {
        content: Content {
            mode,
            packaged,
            recent,
            native_picker,
            path_input: String::new(),
            new_project: None,
            message: None,
        },
        window: None,
        result: Ok(None),
    };
    let result = event_loop.run_app_on_demand(&mut app);
    // Do not leave the main application using the chooser's repaint deadline.
    event_loop.set_control_flow(ControlFlow::Wait);
    result?;
    app.result
}

struct Chooser<'a> {
    content: Content<'a>,
    window: Option<ChooserWindow>,
    result: Result<Option<Project>, LaunchError>,
}

struct Content<'a> {
    mode: StartupMode,
    packaged: &'a [Choice],
    recent: &'a [Choice],
    native_picker: bool,
    path_input: String,
    new_project: Option<NewProject>,
    message: Option<String>,
}

#[derive(Default)]
struct NewProject {
    folder: Option<PathBuf>,
    path_input: String,
    name: String,
    id: String,
}

enum Action {
    Close,
    Browse,
    Open(PathBuf),
    BrowseNew,
    Create,
}

impl Content<'_> {
    fn draw(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        egui::CentralPanel::default().show(ui, |ui| {
            let title = match self.mode {
                StartupMode::Editor => "Engine Editor",
                StartupMode::Runtime => "Engine Runtime",
            };
            ui.heading(title);
            ui.label("Choose a project");
            ui.add_space(6.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some(form) = &mut self.new_project {
                    ui.heading("New Project");
                    ui.label("Create a project in a folder without replacing existing files.");
                    if self.native_picker {
                        ui.horizontal(|ui| {
                            if ui.button("Browse…").clicked() {
                                action = Some(Action::BrowseNew);
                            }
                            if let Some(path) = &form.folder {
                                ui.label(path.display().to_string());
                            }
                        });
                    } else {
                        ui.label("Project folder");
                        ui.text_edit_singleline(&mut form.path_input);
                    }
                    ui.label("Project name");
                    ui.text_edit_singleline(&mut form.name);
                    ui.label("Project ID (optional)");
                    ui.text_edit_singleline(&mut form.id);
                    ui.add_space(6.0);
                    let valid = form.path().is_some() && !form.name.trim().is_empty();
                    ui.horizontal(|ui| {
                        if ui.add_enabled(valid, egui::Button::new("Create")).clicked() {
                            action = Some(Action::Create);
                        }
                        if ui.button("Back").clicked() {
                            self.new_project = None;
                            self.message = None;
                        }
                    });
                } else {
                    if !self.packaged.is_empty() {
                        ui.heading("Included Projects");
                        if let Some(path) = project_rows(ui, self.packaged) {
                            action = Some(Action::Open(path));
                        }
                        ui.add_space(6.0);
                    }
                    if !self.recent.is_empty() {
                        ui.heading("Recent Projects");
                        if let Some(path) = project_rows(ui, self.recent) {
                            action = Some(Action::Open(path));
                        }
                        ui.add_space(6.0);
                    }
                    if !self.native_picker {
                        ui.label("Path to a project folder or project.ron");
                        ui.text_edit_singleline(&mut self.path_input);
                    }
                    ui.horizontal(|ui| {
                        if self.native_picker {
                            if ui.button("Open Folder…").clicked() {
                                action = Some(Action::Browse);
                            }
                        } else {
                            let path = self.path_input.trim();
                            if ui
                                .add_enabled(!path.is_empty(), egui::Button::new("Open Folder"))
                                .clicked()
                            {
                                action = Some(Action::Open(PathBuf::from(path)));
                            }
                        }
                        if self.mode == StartupMode::Editor && ui.button("New Project…").clicked()
                        {
                            self.new_project = Some(NewProject::default());
                            self.message = None;
                        }
                        if ui.button("Cancel").clicked() {
                            action = Some(Action::Close);
                        }
                    });
                }
                if let Some(message) = &self.message {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(message).color(ui.visuals().error_fg_color));
                }
            });
        });
        action
    }

    fn select_project(
        &mut self,
        window: &Window,
        action: Action,
    ) -> Result<Option<Project>, LaunchError> {
        let project = match action {
            Action::Close => return Ok(None),
            Action::Browse => {
                let Some(folder) = native::pick_project_folder(Some(window)) else {
                    return Ok(None);
                };
                Project::open(folder)?
            }
            Action::Open(path) => Project::open(path)?,
            Action::BrowseNew => {
                if let (Some(form), Some(folder)) = (
                    &mut self.new_project,
                    native::pick_new_project_folder(Some(window)),
                ) {
                    if form.name.is_empty() {
                        form.name = native::folder_name(&folder).unwrap_or_default().to_owned();
                    }
                    form.folder = Some(folder);
                }
                return Ok(None);
            }
            Action::Create => {
                let Some((folder, form)) = self
                    .new_project
                    .as_ref()
                    .and_then(|form| form.path().map(|path| (path, form)))
                else {
                    return Ok(None);
                };
                let id = form.id.trim();
                Project::create(folder, &form.name, (!id.is_empty()).then_some(id))?
            }
        };
        Ok(Some(project))
    }
}

impl NewProject {
    fn path(&self) -> Option<&Path> {
        self.folder.as_deref().or_else(|| {
            let path = self.path_input.trim();
            (!path.is_empty()).then(|| Path::new(path))
        })
    }
}

fn project_rows(ui: &mut egui::Ui, choices: &[Choice]) -> Option<PathBuf> {
    let mut selected = None;
    for choice in choices {
        let size = egui::vec2(ui.available_width(), 40.0);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let visuals = ui.style().interact(&response);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
        let text = |content: String, style: egui::TextStyle, color| {
            let mut job =
                egui::text::LayoutJob::simple_singleline(content, style.resolve(ui.style()), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 20.0);
            painter.layout_job(job)
        };
        let color = visuals.text_color();
        let name = text(choice.label.clone(), egui::TextStyle::Body, color);
        let path = text(
            choice.root.display().to_string(),
            egui::TextStyle::Small,
            ui.visuals().weak_text_color(),
        );
        painter.galley(rect.min + egui::vec2(10.0, 4.0), name, color);
        painter.galley(rect.min + egui::vec2(10.0, 22.0), path, color);
        if response.clicked() {
            selected = Some(choice.root.clone());
        }
        response.on_hover_text(choice.root.display().to_string());
    }
    selected
}

impl ApplicationHandler for Chooser<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match ChooserWindow::new(event_loop) {
                Ok(window) => {
                    window.window.request_redraw();
                    self.window = Some(window);
                }
                Err(error) => self.fail(event_loop, error),
            }
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. })
            && let Some(window) = &self.window
        {
            event_loop.set_control_flow(ControlFlow::Wait);
            window.window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = &mut self.window else {
            return;
        };
        if id != window.window.id() {
            return;
        }
        let response = window.input.on_window_event(&window.window, &event);
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            // The editor runs without the system menu that would handle this.
            #[cfg(target_os = "macos")]
            WindowEvent::KeyboardInput { event: key, .. }
                if key.physical_key == winit::keyboard::KeyCode::KeyQ
                    && window.context.input(|input| input.modifiers.mac_cmd) =>
            {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                // The startup WM_SIZE on Windows can be queued with the
                // default extent, before the requested client size is applied.
                #[cfg(windows)]
                let size = if size.width > 0 && size.height > 0 {
                    window.window.inner_size()
                } else {
                    size
                };
                if let Err(error) = window.surface.resize(&window.gpu, size.width, size.height) {
                    self.fail(
                        event_loop,
                        LaunchError::Graphics(error.into_boxed_dyn_error()),
                    );
                } else {
                    window.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => match window.draw(event_loop, &mut self.content) {
                Ok(Some(Action::Close)) => event_loop.exit(),
                Ok(Some(action)) => match self.content.select_project(&window.window, action) {
                    Ok(Some(project)) => {
                        self.result = Ok(Some(project));
                        event_loop.exit();
                    }
                    Ok(None) => window.window.request_redraw(),
                    Err(error) => {
                        self.content.message = Some(format!("{error:#}"));
                        window.window.request_redraw();
                    }
                },
                Ok(None) => {}
                Err(error) => self.fail(event_loop, error),
            },
            _ if response.repaint => window.window.request_redraw(),
            _ => {}
        }
    }
}

impl Chooser<'_> {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: LaunchError) {
        self.result = Err(error);
        event_loop.exit();
    }
}

struct ChooserWindow {
    renderer: egui_wgpu::Renderer,
    input: egui_winit::State,
    context: egui::Context,
    surface: WindowSurface<Arc<Window>>,
    gpu: GpuContext,
    window: Arc<Window>,
}

impl ChooserWindow {
    fn new(event_loop: &ActiveEventLoop) -> Result<Self, LaunchError> {
        let window = Arc::new(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Choose a Project")
                    .with_inner_size(LogicalSize::new(600.0, 440.0))
                    .with_min_inner_size(LogicalSize::new(380.0, 260.0)),
            )?,
        );
        let descriptor =
            engine_render::window_instance_descriptor(Box::new(event_loop.owned_display_handle()));
        let (gpu, surface) = pollster::block_on(GpuContext::for_window_with_options(
            descriptor,
            window.clone(),
            |window| window.inner_size().into(),
            |formats| Ok(egui_wgpu::preferred_framebuffer_format(formats)?),
            GpuContextOptions {
                gamma_overlay: true,
                ..Default::default()
            },
        ))
        .map_err(|error| LaunchError::Graphics(error.into_boxed_dyn_error()))?;
        let context = egui::Context::default();
        crate::install_tool_theme(&context);
        let input = egui_winit::State::new(
            context.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let renderer = egui_wgpu::Renderer::new(
            &gpu.device,
            surface.format().remove_srgb_suffix(),
            egui_wgpu::RendererOptions {
                dithering: false,
                ..Default::default()
            },
        );
        Ok(Self {
            renderer,
            input,
            context,
            surface,
            gpu,
            window,
        })
    }

    fn draw(
        &mut self,
        event_loop: &ActiveEventLoop,
        content: &mut Content<'_>,
    ) -> Result<Option<Action>, LaunchError> {
        let Some(frame) = self
            .surface
            .acquire(&self.gpu)
            .map_err(|error| LaunchError::Graphics(error.into_boxed_dyn_error()))?
        else {
            let flow = if self.surface.is_drawable() {
                ControlFlow::wait_duration(Duration::from_millis(16))
            } else {
                ControlFlow::Wait
            };
            event_loop.set_control_flow(flow);
            return Ok(None);
        };

        let raw_input = self.input.take_egui_input(&self.window);
        let mut action = None;
        let mut output = self.context.run_ui(raw_input, |ui| {
            // egui can run layout more than once in one frame.
            action = content.draw(ui).or(action.take());
        });
        self.input.handle_platform_output_with_event_loop(
            &self.window,
            event_loop,
            output.platform_output,
        );
        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in deltas {
                self.renderer
                    .update_texture(&self.gpu.device, &self.gpu.queue, id, &delta);
            }
        }

        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: frame.size(),
            pixels_per_point: output.pixels_per_point,
        };
        let jobs = self
            .context
            .tessellate(output.shapes, screen.pixels_per_point);
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("project chooser"),
            });
        let callbacks = self.renderer.update_buffers(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            &jobs,
            &screen,
        );
        debug_assert!(callbacks.is_empty(), "chooser has no egui paint callbacks");
        {
            let raw_view = frame.gamma_overlay_view();
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("project chooser"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: raw_view.as_ref().unwrap_or_else(|| frame.view()),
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
            self.renderer.render(&mut pass, &jobs, &screen);
        }
        self.window.pre_present_notify();
        self.surface
            .present(&self.gpu, frame, encoder.finish())
            .map_err(|error| LaunchError::Graphics(error.into_boxed_dyn_error()))?;
        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }

        let repaint = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .and_then(|viewport| Instant::now().checked_add(viewport.repaint_delay));
        event_loop.set_control_flow(repaint.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        Ok(action)
    }
}
