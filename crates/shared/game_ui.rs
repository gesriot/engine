//! Shared native bridge for the isolated game context. The editor renders to
//! its viewport texture, and standalone renders to the presented surface.

use std::path::Path;

use engine_render::GpuContext;
use engine_scripting::{GamePresentation, GameUiMode};
use engine_ui_egui::UiHost;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::Window};

pub(crate) struct GameUi {
    host: UiHost,
    native: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    keyboard: bool,
}

impl GameUi {
    pub(crate) fn new(
        window: &Window,
        event_loop: &ActiveEventLoop,
        gpu: &GpuContext,
        format: wgpu::TextureFormat,
        assets: &Path,
    ) -> Self {
        let host = UiHost::new(assets);
        let native = egui_winit::State::new(
            host.context().clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        Self {
            host,
            native,
            renderer: overlay_renderer(&gpu.device, format),
            keyboard: false,
        }
    }

    pub(crate) fn configure(&mut self, theme: &engine_ui::UiTheme, fonts: &[(String, Vec<u8>)]) {
        self.host.configure(theme, fonts);
    }

    pub(crate) fn event(&mut self, window: &Window, event: &WindowEvent) {
        let _ = self.native.on_window_event(window, event);
    }

    pub(crate) fn keyboard(&self) -> bool {
        self.keyboard
    }

    pub(crate) fn clear(&mut self, window: &Window) {
        let _ = self.native.take_egui_input(window);
        self.host.clear_focus();
        self.keyboard = false;
        window.set_ime_allowed(false);
    }

    pub(crate) fn draw(&mut self, frame: Overlay<'_>, game: &mut GamePresentation) {
        let Overlay {
            window,
            event_loop,
            gpu,
            view,
            size,
            origin_pixels,
            encoder,
            input,
        } = frame;
        let mut raw = self.native.take_egui_input(window);
        raw.focused = input && window.has_focus();
        let ppp = window.scale_factor() as f32;
        let viewport = egui::Rect::from_min_size(
            (origin_pixels / ppp).to_pos2(),
            egui::vec2(size[0] as f32, size[1] as f32) / ppp,
        );
        engine_ui_egui::localize_input(&mut raw, viewport);
        let scale = engine_ui_egui::fitting_scale(viewport.size(), game.ui_scale());
        let accepts_input = raw.focused && (game.mode == GameUiMode::Menu || self.keyboard);
        let engine_ui_egui::UiOutput {
            mut output,
            events,
            capture,
        } = self.host.run(raw, &game.model, scale, accepts_input);
        game.events = events;
        self.keyboard = accepts_input && capture.keyboard;
        if game.mode == GameUiMode::Game {
            output.platform_output.cursor_icon = egui::CursorIcon::None;
        }
        if let Some(ime) = output.platform_output.ime.as_mut() {
            // egui-winit knows native DPI, not the extra per-game scale.
            let ratio = output.pixels_per_point / ppp;
            let offset = origin_pixels / ppp;
            let native_rect = |rect: egui::Rect| {
                egui::Rect::from_min_max(
                    (rect.min.to_vec2() * ratio + offset).to_pos2(),
                    (rect.max.to_vec2() * ratio + offset).to_pos2(),
                )
            };
            ime.rect = native_rect(ime.rect);
            ime.cursor_rect = native_rect(ime.cursor_rect);
        }
        let platform_output = std::mem::take(&mut output.platform_output);
        // Without input the cursor and the clipboard belong to the editor.
        if input {
            self.native
                .handle_platform_output_with_event_loop(window, event_loop, platform_output);
        }
        paint_overlay(
            &gpu.device,
            &gpu.queue,
            encoder,
            view,
            size,
            (&mut self.renderer, self.host.context()),
            output,
        );
    }
}

pub(crate) fn overlay_renderer(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> egui_wgpu::Renderer {
    debug_assert!(
        !format.is_srgb(),
        "egui coverage is composited in gamma space"
    );
    egui_wgpu::Renderer::new(
        device,
        format,
        egui_wgpu::RendererOptions {
            dithering: false,
            ..Default::default()
        },
    )
}

pub(crate) fn paint_overlay(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    size: [u32; 2],
    (renderer, context): (&mut egui_wgpu::Renderer, &egui::Context),
    mut output: egui::FullOutput,
) {
    for (id, deltas) in output.textures_delta.set.drain() {
        for delta in deltas {
            renderer.update_texture(device, queue, id, &delta);
        }
    }
    if !output.shapes.is_empty() {
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: size,
            pixels_per_point: output.pixels_per_point,
        };
        let jobs = context.tessellate(output.shapes, screen.pixels_per_point);
        let callbacks = renderer.update_buffers(device, queue, encoder, &jobs, &screen);
        debug_assert!(
            callbacks.is_empty(),
            "game widgets do not register paint callbacks"
        );
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Game UI after tonemapping"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
    }
    for id in output.textures_delta.free.drain() {
        renderer.free_texture(&id);
    }
}

pub(crate) struct Overlay<'a> {
    pub(crate) window: &'a Window,
    pub(crate) event_loop: &'a ActiveEventLoop,
    pub(crate) gpu: &'a GpuContext,
    pub(crate) view: &'a wgpu::TextureView,
    pub(crate) size: [u32; 2],
    pub(crate) origin_pixels: egui::Vec2,
    pub(crate) encoder: &'a mut wgpu::CommandEncoder,
    /// Whether the mouse and keyboard belong to the game.
    pub(crate) input: bool,
}

pub(crate) fn log_report(report: &engine_localization::ProjectUiReport) {
    for issue in report.diagnostics() {
        match issue.severity {
            engine_localization::Severity::Warning => tracing::warn!("{issue}"),
            engine_localization::Severity::Error => tracing::error!("{issue}"),
        }
    }
}

/// Rebind intercepts a fresh physical press before egui or either gameplay API.
pub(crate) fn pressed_binding(event: &WindowEvent) -> Option<engine_core::ButtonBinding> {
    use engine_core::ButtonBinding;
    use winit::{event::ElementState, keyboard::PhysicalKey};
    match event {
        WindowEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } if event.state == ElementState::Pressed && !event.repeat => {
            let PhysicalKey::Code(code) = event.physical_key else {
                return None;
            };
            crate::game_input::map_key(code).map(ButtonBinding::Key)
        }
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button,
            ..
        } => Some(ButtonBinding::Mouse(crate::game_input::map_mouse(*button))),
        _ => None,
    }
}
