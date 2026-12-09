//! Proves that the pinned desktop crates use compatible types without creating an editor UI.

#[test]
fn gui_bridges_share_the_workspace_types() {
    let context = egui::Context::default();
    let _state_constructor = |event_loop: &winit::event_loop::ActiveEventLoop| {
        egui_winit::State::new(
            context.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            None,
            None,
            None,
        )
    };
    let _renderer_constructor = |device: &wgpu::Device| {
        egui_wgpu::Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8Unorm,
            egui_wgpu::RendererOptions::default(),
        )
    };
    let mut dock = egui_dock::DockState::new(vec![()]);
    let _: egui_dock::DockArea<'_, ()> = egui_dock::DockArea::new(&mut dock);
    let _gizmo: transform_gizmo_egui::Gizmo = Default::default();
}
