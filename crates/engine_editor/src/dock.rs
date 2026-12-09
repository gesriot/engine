use std::time::Duration;

use egui::{Id, PointerButton, Rect, Sense, TextureId, Ui, WidgetText};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use engine_game::SimulationTimings;
use engine_render::{RenderStats, RenderTimings, ViewportSettings};
use glam::Vec2;

use crate::{
    asset_browser::AssetAction,
    blueprint::{BlueprintEditor, OpenRequest},
    camera::EditorCamera,
    gizmo::{HandleViewport, ViewportGizmo, target_aspect},
    hierarchy::Hierarchy,
    inspector,
    state::{EditorMode, EditorState},
    stats::StatsPanel,
    toolbar::Toolbar,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Viewport,
    Hierarchy,
    Inspector,
    Console,
    Assets,
    Blueprint,
    Stats,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Self::Viewport => "Viewport",
            Self::Hierarchy => "Hierarchy",
            Self::Inspector => "Inspector",
            Self::Console => "Console",
            Self::Assets => "Asset Browser",
            Self::Blueprint => "Blueprint",
            Self::Stats => "Stats",
        }
    }
}

pub struct EditorDock {
    state: DockState<Tab>,
    hierarchy: Hierarchy,
    toolbar: Toolbar,
    gizmo: ViewportGizmo,
    viewport_settings: ViewportSettings,
    render_stats: RenderStats,
    stats_panel: StatsPanel,
    blueprint: BlueprintEditor,
}

#[derive(Default, Clone, Copy)]
pub struct ViewportInput {
    pub pixels: [u32; 2],
    pub hovered: bool,
    pub game_focus: bool,
    pub start_flight: bool,
    pub scroll_points: f32,
    pub pick_uv: Option<Vec2>,
}

impl Default for EditorDock {
    fn default() -> Self {
        let mut state = DockState::new(vec![Tab::Viewport]);
        let tree = state.main_surface_mut();
        let [top, _] = tree.split_below(
            NodeIndex::root(),
            0.74,
            vec![Tab::Console, Tab::Assets, Tab::Blueprint, Tab::Stats],
        );
        let [center, _] = tree.split_left(top, 0.19, vec![Tab::Hierarchy]);
        tree.split_right(center, 0.75, vec![Tab::Inspector]);
        Self {
            state,
            hierarchy: Hierarchy::default(),
            toolbar: Toolbar::default(),
            gizmo: ViewportGizmo::default(),
            viewport_settings: ViewportSettings::default(),
            render_stats: RenderStats::default(),
            stats_panel: StatsPanel::default(),
            blueprint: BlueprintEditor::default(),
        }
    }
}

impl EditorDock {
    pub(crate) fn viewport_settings(&self) -> ViewportSettings {
        self.viewport_settings
    }

    pub(crate) fn start_with_serial_culling(&mut self) {
        self.viewport_settings.parallel_culling = false;
    }

    pub(crate) fn record_stats(
        &mut self,
        frame: Duration,
        simulation: SimulationTimings,
        render: RenderTimings,
        stats: RenderStats,
        entities: usize,
    ) {
        self.render_stats = stats;
        self.stats_panel
            .record(frame, simulation, render, stats, entities);
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        viewport_texture: TextureId,
        editor: &mut EditorState,
        flying: bool,
        camera: EditorCamera,
        max_target_dimension: u32,
    ) -> ViewportInput {
        editor.reconcile_selection();
        if editor.mode() == EditorMode::Edit
            && !self.toolbar.modal_open()
            && !self.gizmo.dragging()
            && let Some(redo) = history_shortcut(ui.ctx(), flying)
        {
            let _ = editor.undo_or_redo(redo);
        }
        let action = egui::Panel::top(Id::new("toolbar"))
            .show(ui, |ui| {
                self.toolbar
                    .buttons(ui, editor, &mut self.viewport_settings.collider_wireframe)
            })
            .inner;
        let mut viewer = Viewer {
            viewport_texture,
            input: ViewportInput::default(),
            editor,
            hierarchy: &mut self.hierarchy,
            gizmo: &mut self.gizmo,
            inspector_visible: false,
            camera,
            max_target_dimension,
            flying,
            input_allowed: !self.toolbar.modal_open() && ui.input(|input| input.focused),
            settings: &mut self.viewport_settings,
            stats: self.render_stats,
            stats_panel: &self.stats_panel,
            blueprint: &mut self.blueprint,
            focus_blueprint: false,
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                DockArea::new(&mut self.state)
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_inside(ui, &mut viewer);
            });
        if viewer.focus_blueprint
            && let Some(tab) = self.state.find_tab(&Tab::Blueprint)
            && let Err(error) = self.state.set_active_tab(tab)
        {
            tracing::error!(%error, "Could not focus Blueprint tab");
        }
        if !viewer.inspector_visible
            && let Err(error) = viewer.editor.finish_edit()
        {
            tracing::error!(%error, "Could not finish inspector edit");
        }
        if viewer.input.pixels.contains(&0)
            && let Err(error) = viewer.gizmo.suspend(viewer.editor)
        {
            tracing::error!(%error, "Could not finish hidden gizmo edit");
        }
        self.toolbar.show_dialogs(ui.ctx(), viewer.editor, action);
        if self.toolbar.modal_open() {
            viewer.input.start_flight = false;
            viewer.input.scroll_points = 0.0;
            viewer.input.hovered = false;
            viewer.input.game_focus = false;
            viewer.input.pick_uv = None;
            if let Err(error) = viewer.gizmo.suspend(viewer.editor) {
                tracing::error!(%error, "Could not finish gizmo edit before dialog");
            }
        }
        viewer.input
    }
}

struct Viewer<'a> {
    editor: &'a mut EditorState,
    hierarchy: &'a mut Hierarchy,
    gizmo: &'a mut ViewportGizmo,
    inspector_visible: bool,
    camera: EditorCamera,
    max_target_dimension: u32,
    flying: bool,
    input_allowed: bool,
    settings: &'a mut ViewportSettings,
    stats: RenderStats,
    stats_panel: &'a StatsPanel,
    blueprint: &'a mut BlueprintEditor,
    focus_blueprint: bool,
    viewport_texture: TextureId,
    input: ViewportInput,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> Id {
        Id::new(tab.title())
    }

    fn title(&mut self, tab: &mut Tab) -> WidgetText {
        tab.title().into()
    }

    fn is_closeable(&self, _tab: &Tab) -> bool {
        false
    }

    fn allowed_in_windows(&self, _tab: &mut Tab) -> bool {
        false
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        [!matches!(tab, Tab::Viewport | Tab::Console | Tab::Blueprint); 2]
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => {}
            Tab::Hierarchy => return self.hierarchy.show(ui, self.editor),
            Tab::Inspector => {
                self.inspector_visible = true;
                return inspector::show(ui, self.editor);
            }
            Tab::Console => return self.editor.console.show(ui, &self.editor.logs),
            Tab::Stats => return self.stats_panel.show(ui),
            Tab::Assets => {
                let request = match self.editor.asset_browser.show(ui) {
                    Some(AssetAction::Import(path)) => {
                        if let Err(error) = self.editor.import_gltf(&path, None) {
                            tracing::error!(%path, error = %format_args!("{error:#}"), "glTF import failed");
                        }
                        None
                    }
                    Some(AssetAction::OpenBlueprint(path)) => Some(OpenRequest::Existing(path)),
                    Some(AssetAction::NewBlueprint) => Some(OpenRequest::New),
                    None => None,
                };
                if let Some(request) = request {
                    self.blueprint
                        .request(self.editor.asset_browser.root(), request);
                    self.focus_blueprint = true;
                }
                return;
            }
            Tab::Blueprint => {
                if self.blueprint.show(ui, self.editor.asset_browser.root()) {
                    self.editor.asset_browser.refresh();
                }
                return;
            }
        }

        viewport_header(ui, self.settings, self.stats, self.gizmo);
        let (rect, response) =
            ui.allocate_exact_size(ui.available_size().max(egui::Vec2::ZERO), Sense::click());
        self.input.pixels = pixel_size(rect, ui.ctx().pixels_per_point());
        if self.input.pixels.contains(&0) {
            return;
        }

        ui.painter().image(
            self.viewport_texture,
            rect,
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        let clicked = response.clicked_by(PointerButton::Primary);
        if clicked && self.input_allowed && !self.flying {
            response.request_focus();
        }
        self.input.hovered = response.contains_pointer();
        let secondary_down = ui.input(|input| input.pointer.button_down(PointerButton::Secondary));
        let blocked =
            if self.input_allowed && !self.flying && (!secondary_down || self.gizmo.dragging()) {
                let viewport = HandleViewport {
                    rect,
                    aspect: target_aspect(self.input.pixels, self.max_target_dimension),
                    hovered: self.input.hovered,
                    focused: response.has_focus(),
                };
                self.gizmo
                    .show(ui, self.editor, viewport, self.camera)
                    .unwrap_or_else(|error| {
                        tracing::error!(%error, "Viewport gizmo edit failed");
                        true
                    })
            } else {
                if let Err(error) = self.gizmo.suspend(self.editor) {
                    tracing::error!(%error, "Could not finish gizmo edit");
                }
                false
            };
        self.input.game_focus = response.has_focus() && !self.gizmo.dragging();
        if clicked
            && self.input_allowed
            && !blocked
            && !self.flying
            && !secondary_down
            && let Some(position) = response.interact_pointer_pos()
            && rect.contains(position)
        {
            let uv = (position - rect.min) / rect.size();
            self.input.pick_uv = Some(Vec2::new(uv.x, uv.y));
        }
        if self.input.hovered {
            let (start_flight, scroll_points) = ui.input(|input| {
                let secondary = PointerButton::Secondary;
                let pressed_here = input.pointer.button_pressed(secondary)
                    && input.pointer.button_down(secondary)
                    && input
                        .pointer
                        .press_origin()
                        .is_some_and(|pos| rect.contains(pos));
                (pressed_here, input.smooth_scroll_delta().y)
            });
            if self.input_allowed && !self.gizmo.dragging() {
                self.input.start_flight = start_flight;
                self.input.scroll_points = if blocked { 0.0 } else { scroll_points };
            }
        }
    }
}

fn viewport_header(
    ui: &mut Ui,
    settings: &mut ViewportSettings,
    stats: RenderStats,
    gizmo: &mut ViewportGizmo,
) {
    ui.horizontal_wrapped(|ui| {
        gizmo.controls(ui);
        ui.separator();
        ui.label("MSAA");
        ui.selectable_value(&mut settings.msaa, false, "1×");
        ui.selectable_value(&mut settings.msaa, true, "4×");
        ui.add(
            egui::Slider::new(&mut settings.ev100, 0.0..=16.0)
                .text("EV100")
                .max_decimals(1),
        );
        ui.checkbox(&mut settings.grid, "Grid");
        egui::ComboBox::from_id_salt("frustum-culling")
            .selected_text(if settings.parallel_culling {
                "Cull: Rayon"
            } else {
                "Cull: single"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut settings.parallel_culling, false, "Single thread");
                ui.selectable_value(&mut settings.parallel_culling, true, "Rayon");
            });
        ui.add(
            egui::DragValue::new(&mut settings.shadow_distance)
                .range(0.0..=1000.0)
                .speed(1.0)
                .prefix("Shadows ")
                .suffix(" m"),
        )
        .on_hover_text("Directional shadow distance. Set to 0 to disable.");
        ui.checkbox(&mut settings.shadow_debug_cascades, "Cascade colors")
            .on_hover_text("Tint the viewport by directional shadow cascade for debugging.");
        ui.weak(format!(
            "Visible: {}  ·  Draws: {}  ·  Shadow: {}",
            stats.visible_objects, stats.draw_calls, stats.shadow_draw_calls
        ))
        .on_hover_text(
            "Scene mesh entities and indexed scene/shadow draws; excludes sky and editor grid.",
        );
    });
}

fn history_shortcut(ctx: &egui::Context, flying: bool) -> Option<bool> {
    if flying || ctx.text_edit_focused() {
        return None;
    }
    use egui::{Key, Modifiers};
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || input.consume_key(Modifiers::COMMAND, Key::Y)
        {
            Some(true)
        } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
            Some(false)
        } else {
            None
        }
    })
}

fn pixel_size(rect: Rect, pixels_per_point: f32) -> [u32; 2] {
    [rect.width(), rect.height()].map(|n| (n * pixels_per_point).round().max(0.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_rect_rounds_actual_pixels_at_display_scale() {
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.25, 101.0));
        assert_eq!(pixel_size(rect, 2.0), [401, 202]);
        let zero = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.25, 0.0));
        assert_eq!(pixel_size(zero, 2.0), [401, 0]);
    }

    #[test]
    fn cascade_debug_checkbox_preserves_shadow_distance() -> anyhow::Result<()> {
        use egui::{Event, Modifiers, epaint::Shape};

        let ctx = egui::Context::default();
        let mut settings = ViewportSettings {
            shadow_distance: 320.0,
            ..Default::default()
        };
        let mut gizmo = ViewportGizmo::default();
        let mut draw_header = |events| {
            let full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 540.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| viewport_header(ui, &mut settings, RenderStats::default(), &mut gizmo),
            );
            let position = full.shapes.iter().find_map(|paint| match &paint.shape {
                Shape::Text(text) if text.galley.text() == "Cascade colors" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            full.drop_without_applying_deltas();
            (
                position,
                settings.shadow_debug_cascades,
                settings.shadow_distance,
            )
        };

        let (checkbox, enabled, distance) = draw_header(vec![]);
        assert!(!enabled);
        assert_eq!(distance, 320.0);
        let pos = checkbox.ok_or_else(|| anyhow::anyhow!("cascade checkbox was not painted"))?;
        let pointer_button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw_header(vec![Event::PointerMoved(pos)]);
        draw_header(vec![pointer_button(true)]);
        let (_, enabled, distance) = draw_header(vec![pointer_button(false)]);
        assert!(enabled);
        assert_eq!(distance, 320.0);
        Ok(())
    }

    #[test]
    fn undo_keys_route_to_history_except_when_flying_or_editing_text() {
        use egui::{Event, Key, Modifiers};
        let check = |key, modifiers, flying, focused| {
            let ctx = egui::Context::default();
            let mut draft = String::new();
            let mut shortcut = None;
            ctx.run_ui(
                egui::RawInput {
                    events: vec![Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| {
                    if focused {
                        ui.text_edit_singleline(&mut draft).request_focus();
                    }
                    shortcut = history_shortcut(ui.ctx(), flying);
                },
            )
            .drop_without_applying_deltas();
            shortcut
        };
        assert_eq!(
            check(Key::Z, Modifiers::CTRL | Modifiers::COMMAND, false, false),
            Some(false)
        );
        assert_eq!(
            check(
                Key::Z,
                Modifiers::MAC_CMD | Modifiers::COMMAND | Modifiers::SHIFT,
                false,
                false
            ),
            Some(true)
        );
        assert_eq!(
            check(Key::Y, Modifiers::CTRL | Modifiers::COMMAND, false, false),
            Some(true)
        );
        assert_eq!(check(Key::Z, Modifiers::COMMAND, true, false), None);
        assert_eq!(check(Key::Z, Modifiers::COMMAND, false, true), None);
    }

    #[test]
    fn dock_layout_paints_one_initial_viewport() -> anyhow::Result<()> {
        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        let ctx = egui::Context::default();
        let mut input = ViewportInput::default();
        let viewport_id = TextureId::User(3);
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(960.0, 540.0),
                )),
                ..Default::default()
            },
            |ui| {
                input = dock.show(
                    ui,
                    viewport_id,
                    &mut state,
                    false,
                    EditorCamera::default(),
                    8192,
                )
            },
        );
        full.textures_delta.clear();
        assert!((200..750).contains(&input.pixels[0]));
        assert!((100..480).contains(&input.pixels[1]));
        let texture_meshes = ctx
            .tessellate(full.shapes, full.pixels_per_point)
            .iter()
            .filter(|p| matches!(&p.primitive, egui::epaint::Primitive::Mesh(m) if m.texture_id == viewport_id))
            .count();
        assert_eq!(texture_meshes, 1);
        Ok(())
    }

    #[test]
    fn dock_only_routes_camera_gestures_over_the_viewport() -> anyhow::Result<()> {
        use egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, pos2, vec2};

        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        let ctx = egui::Context::default();
        let mut step = |events| {
            let mut captured = ViewportInput::default();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    captured = dock.show(
                        ui,
                        TextureId::User(3),
                        &mut state,
                        false,
                        EditorCamera::default(),
                        8192,
                    )
                },
            );
            output.drop_without_applying_deltas();
            captured
        };
        let outside = pos2(60.0, 150.0);
        let inside = pos2(480.0, 230.0);
        let secondary = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let wheel = |unit| Event::MouseWheel {
            unit,
            delta: vec2(0.0, 1.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        step(Vec::new());
        step(vec![Event::PointerMoved(outside)]);
        let other_panel = step(vec![wheel(MouseWheelUnit::Line), secondary(outside, true)]);
        assert!(!other_panel.start_flight);
        assert_eq!(other_panel.scroll_points, 0.0);
        step(vec![secondary(outside, false), Event::PointerMoved(inside)]);
        let over_viewport = step(vec![wheel(MouseWheelUnit::Point), secondary(inside, true)]);
        assert!(over_viewport.start_flight);
        assert!(over_viewport.scroll_points > 0.0);
        assert!(!step(vec![secondary(inside, false)]).start_flight);
        Ok(())
    }
    #[test]
    fn viewport_pick_requires_a_short_primary_click_and_no_flight() -> anyhow::Result<()> {
        use egui::{Event, Modifiers, pos2, vec2};

        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        let ctx = egui::Context::default();
        let mut step = |events, flying| {
            let mut captured = ViewportInput::default();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    captured = dock.show(
                        ui,
                        TextureId::User(3),
                        &mut state,
                        flying,
                        EditorCamera::default(),
                        8192,
                    )
                },
            );
            output.drop_without_applying_deltas();
            captured
        };
        let start = pos2(470.0, 250.0);
        let end = pos2(530.0, 260.0);
        let button = |button, pos, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        step(vec![], false);
        step(vec![Event::PointerMoved(start)], false);
        assert!(
            step(vec![button(PointerButton::Primary, start, true)], false)
                .pick_uv
                .is_none()
        );
        step(vec![Event::PointerMoved(end)], false);
        assert!(
            step(vec![button(PointerButton::Primary, end, false)], false)
                .pick_uv
                .is_none()
        );
        step(vec![button(PointerButton::Primary, end, true)], false);
        let picked = step(vec![button(PointerButton::Primary, end, false)], false).pick_uv;
        assert!(picked.is_some_and(|uv| uv.cmpge(Vec2::ZERO).all() && uv.cmple(Vec2::ONE).all()));
        step(vec![button(PointerButton::Primary, end, true)], true);
        assert!(
            step(vec![button(PointerButton::Primary, end, false)], true)
                .pick_uv
                .is_none()
        );
        Ok(())
    }
}
