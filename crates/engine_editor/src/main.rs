//! Phase 0 window and clear pass. TODO(Phase 1): editor UI.

use std::{process::ExitCode, sync::Arc, time::Instant};

use anyhow::{Context, Result};
use engine_core::{InputState, Time, logging};
use engine_render::{Color, FrameStatus, GpuContext, InstanceDescriptor, WindowSurface};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowAttributes, WindowId},
};

const CLEAR_COLOR: Color = Color {
    r: 0.045,
    g: 0.07,
    b: 0.125,
    a: 1.0,
};

struct EditorWindow {
    // Drop the surface before its device. Its owned handle keeps the window alive.
    surface: WindowSurface<Arc<Window>>,
    gpu: GpuContext,
    window: Arc<Window>,
    time: Time,
    input: InputState<KeyCode>,
    occluded: bool,
    first_frame: bool,
}

impl EditorWindow {
    fn open(event_loop: &ActiveEventLoop) -> Result<Self> {
        let window = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("Engine Editor")
                        .with_inner_size(LogicalSize::new(960.0, 540.0)),
                )
                .context("creating the editor window")?,
        );
        let size = window.inner_size();
        let descriptor = InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        ));
        let (gpu, surface) = pollster::block_on(GpuContext::for_window(
            descriptor,
            window.clone(),
            size.width,
            size.height,
        ))
        .context("initializing wgpu for the editor")?;
        Ok(Self {
            surface,
            gpu,
            window,
            time: Time::default(),
            input: InputState::default(),
            occluded: false,
            first_frame: true,
        })
    }

    fn drawable(&self) -> bool {
        !self.occluded && self.surface.is_drawable()
    }

    fn redraw(&mut self) -> Result<()> {
        if !self.drawable() {
            return Ok(());
        }
        self.time.update(Instant::now());
        let submitted = self.surface.clear(&self.gpu, CLEAR_COLOR)?;
        self.input.end_frame();
        if self.first_frame && submitted == FrameStatus::Presented {
            self.first_frame = false;
            tracing::info!("First clear frame presented");
        }
        Ok(())
    }
}

#[derive(Default)]
struct EditorApp {
    window: Option<EditorWindow>,
    error: Option<anyhow::Error>,
}

impl EditorApp {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        tracing::error!(error = %format_args!("{error:#}"), "Editor stopped");
        self.error = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for EditorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match EditorWindow::open(event_loop) {
                Ok(window) => {
                    window.window.request_redraw();
                    self.window = Some(window);
                }
                Err(error) => self.fail(event_loop, error),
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
        let Some(window) = self.window.as_mut() else {
            return;
        };
        if window.window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => event_loop.exit(),
            WindowEvent::Resized(size) => {
                window.surface.resize(&window.gpu, size.width, size.height);
                if window.drawable() {
                    window.window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded;
                if window.drawable() {
                    window.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => window.input.release_all(),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    match event.state {
                        ElementState::Pressed => {
                            window.input.press(key);
                            if key == KeyCode::Escape {
                                event_loop.exit();
                            }
                        }
                        ElementState::Released => window.input.release(key),
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = window.redraw() {
                    self.fail(event_loop, error);
                }
            }
            _ => {}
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
    let _log_buffer = logging::install(512).context("installing tracing")?;
    let event_loop = EventLoop::new().context("creating the window event loop")?;
    let mut app = EditorApp::default();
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
