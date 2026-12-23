use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use egui::{
    Event, Id, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, TextureId, Ui, WidgetText,
};
use egui_dock::{DockArea, DockState, TabViewer};
use engine_game::{ProjectProblem, SimulationTimings};
use engine_project::Project;
use engine_render::{OverlayVertex, RenderStats, RenderTimings, ViewportSettings};
use glam::Vec2;
use serde::{Deserialize, Serialize};

use crate::{
    asset_browser::{AssetAction, AssetDrag},
    blueprint::{BlueprintEditor, OpenRequest},
    camera::EditorCamera,
    dialogue::{self, DialogueEditor},
    export::ExportEvent,
    game_state,
    gizmo::{HandleViewport, ViewportGizmo, target_aspect},
    hierarchy::{Hierarchy, HierarchyAction},
    inspector,
    layout::Panels,
    navigation_view::NavigationView,
    new_file::NewFile,
    state::{EditorMode, EditorState},
    stats::StatsPanel,
    terrain::{self, BrushViewport},
    toolbar::{Leave, LeaveStep, Toolbar},
    waypoints,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Tab {
    Viewport,
    Hierarchy,
    Inspector,
    Console,
    Assets,
    Blueprint,
    Dialogue,
    Item,
    Problems,
    Stats,
    GameState,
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
            Self::Dialogue => "Dialogue",
            Self::Item => "Item",
            Self::Problems => "Problems",
            Self::Stats => "Stats",
            Self::GameState => "Game State",
        }
    }
}

/// What the viewport shows while a game runs or is paused.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PlayView {
    #[default]
    Game,
    Scene,
}

pub struct EditorDock {
    state: DockState<Tab>,
    hierarchy: Hierarchy,
    toolbar: Toolbar,
    gizmo: ViewportGizmo,
    viewport_settings: ViewportSettings,
    show_waypoints: bool,
    show_navigation: bool,
    navigation_view: NavigationView,
    preview_post: bool,
    navigation: PointerNavigation,
    play_view: PlayView,
    game_capture: bool,
    render_stats: RenderStats,
    stats_panel: StatsPanel,
    blueprint: BlueprintEditor,
    dialogue: DialogueEditor,
    prefab_drop: Option<(engine_assets::AssetPath, Vec2)>,
    /// What stopped the last export.
    export_problems: Vec<ProjectProblem>,
}

#[derive(Default, Clone, Copy)]
pub struct ViewportInput {
    pub pixels: [u32; 2],
    pub(crate) rect: Option<Rect>,
    /// The viewport shows the game's own camera and HUD.
    pub(crate) game_view: bool,
    pub(crate) capture_requested: bool,
    pub navigation: NavigationFrame,
    pub pick_uv: Option<Vec2>,
    pub(crate) pick_toggle: bool,
    pub(crate) pick_waypoint: Option<engine_scene::Uuid>,
    pub(crate) placement: crate::placement::ViewportActions,
}

fn focused_tab(state: &mut DockState<Tab>) -> Option<Tab> {
    state.find_active_focused().map(|(_, tab)| *tab)
}

impl ViewportInput {
    /// egui may lay out a frame more than once. Clicks and gestures belong to
    /// the first pass, the final geometry to the last one.
    pub(crate) fn accept_pass(&mut self, pass: Self, first: bool) {
        *self = if first {
            pass
        } else {
            Self {
                pixels: pass.pixels,
                rect: pass.rect,
                game_view: pass.game_view,
                ..*self
            }
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DragMode {
    Orbit,
    Pan,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewportDrag {
    pub(crate) mode: DragMode,
    pub(crate) start_uv: Option<Vec2>,
    pub(crate) points: Vec2,
    pub(crate) viewport_points: Vec2,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewportScroll {
    pub(crate) uv: Vec2,
    pub(crate) steps: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NavigationFrame {
    pub(crate) start_flight: bool,
    pub(crate) drag: Option<ViewportDrag>,
    pub(crate) dragging: bool,
    // Includes the press and release frames, not just the held interval.
    pub(crate) blocked: bool,
}

#[derive(Clone, Copy)]
struct PointerDrag {
    mode: DragMode,
    button: PointerButton,
    last_pos: Pos2,
}

#[derive(Default)]
struct PointerNavigation {
    drag: Option<PointerDrag>,
    pointer: Option<Pos2>,
    alt_primary: bool,
    was_flying: bool,
    frame: NavigationFrame,
    scroll: Vec<ViewportScroll>,
}

impl PointerNavigation {
    fn cancel(&mut self) {
        self.drag = None;
        self.was_flying = false;
        self.alt_primary = false;
        self.pointer = None;
        self.frame = NavigationFrame::default();
        self.scroll.clear();
    }

    fn advance(&mut self, input: &egui::InputState, rect: Rect, flying: bool, can_start: bool) {
        self.scroll.clear();
        let mut frame = NavigationFrame {
            blocked: flying || self.was_flying || self.drag.is_some(),
            ..Default::default()
        };
        let viewport_points = Vec2::new(rect.width(), rect.height());
        if let Some(drag) = self.drag {
            frame.drag = Some(ViewportDrag {
                mode: drag.mode,
                start_uv: None,
                points: Vec2::ZERO,
                viewport_points,
            });
        }
        self.pointer = self.pointer.or_else(|| input.pointer.latest_pos());
        for event in &input.events {
            match *event {
                Event::PointerMoved(pos) => self.move_pointer(pos, &mut frame),
                Event::PointerGone => self.pointer = None,
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    self.move_pointer(pos, &mut frame);
                    if button == PointerButton::Primary {
                        self.alt_primary =
                            pressed && modifiers.alt && rect.contains(pos) || self.alt_primary;
                        frame.blocked |= self.alt_primary;
                        if !pressed {
                            self.alt_primary = false;
                        }
                    }
                    if !pressed {
                        if self.drag.is_some_and(|drag| drag.button == button) {
                            self.drag = None;
                        }
                        continue;
                    }
                    if !can_start
                        || flying
                        || self.drag.is_some()
                        || frame.drag.is_some()
                        || frame.start_flight
                        || !rect.contains(pos)
                    {
                        continue;
                    }
                    let mode = match button {
                        PointerButton::Middle if modifiers.ctrl => DragMode::Pan,
                        PointerButton::Middle => DragMode::Orbit,
                        // A trackpad has no middle button.
                        PointerButton::Primary if modifiers.alt && modifiers.shift => DragMode::Pan,
                        PointerButton::Primary if modifiers.alt => DragMode::Orbit,
                        PointerButton::Secondary => {
                            frame.start_flight = input.pointer.button_down(button);
                            frame.blocked = true;
                            continue;
                        }
                        _ => continue,
                    };
                    self.drag = Some(PointerDrag {
                        mode,
                        button,
                        last_pos: pos,
                    });
                    frame.drag = Some(ViewportDrag {
                        mode,
                        start_uv: Some(pointer_uv(rect, pos)),
                        points: Vec2::ZERO,
                        viewport_points,
                    });
                    frame.blocked = true;
                }
                Event::MouseWheel {
                    unit, delta, phase, ..
                } if can_start
                    && !frame.blocked
                    && matches!(phase, egui::TouchPhase::Start | egui::TouchPhase::Move)
                    && let Some(pos) = self.pointer.filter(|&pos| rect.contains(pos)) =>
                {
                    // Winit reports wheel notches in lines; egui-winit turns
                    // precision deltas into logical points. Forty points equal
                    // one line (egui's native line-to-point default).
                    let steps = match unit {
                        MouseWheelUnit::Line => delta.y,
                        MouseWheelUnit::Point => delta.y / 40.0,
                        MouseWheelUnit::Page => delta.y * rect.height() / 40.0,
                    };
                    if steps != 0.0 && steps.is_finite() {
                        self.scroll.push(ViewportScroll {
                            uv: pointer_uv(rect, pos),
                            steps,
                        });
                    }
                }
                _ => {}
            }
        }
        if self
            .drag
            .is_some_and(|drag| !input.pointer.button_down(drag.button))
        {
            self.drag = None;
        }
        if frame.blocked {
            self.scroll.clear();
        }
        frame.dragging = self.drag.is_some();
        self.was_flying = flying || frame.start_flight;
        self.frame = frame;
    }

    fn move_pointer(&mut self, pos: Pos2, frame: &mut NavigationFrame) {
        self.pointer = Some(pos);
        if let (Some(drag), Some(movement)) = (self.drag.as_mut(), frame.drag.as_mut()) {
            let points = pos - drag.last_pos;
            movement.points += Vec2::new(points.x, points.y);
            drag.last_pos = pos;
        }
    }
}

fn pointer_uv(rect: Rect, pointer: Pos2) -> Vec2 {
    let uv = (pointer - rect.min) / rect.size();
    Vec2::new(uv.x, uv.y)
}

impl Default for EditorDock {
    fn default() -> Self {
        Self::with_panels(&Panels::default())
    }
}

impl EditorDock {
    pub(crate) fn with_panels(panels: &Panels) -> Self {
        Self {
            state: panels.to_dock(),
            hierarchy: Hierarchy::default(),
            toolbar: Toolbar::default(),
            gizmo: ViewportGizmo::default(),
            viewport_settings: ViewportSettings::default(),
            show_waypoints: false,
            show_navigation: false,
            navigation_view: NavigationView::default(),
            preview_post: false,
            navigation: PointerNavigation::default(),
            play_view: PlayView::default(),
            game_capture: false,
            render_stats: RenderStats::default(),
            stats_panel: StatsPanel::default(),
            blueprint: BlueprintEditor::default(),
            dialogue: DialogueEditor::default(),
            prefab_drop: None,
            export_problems: Vec::new(),
        }
    }

    pub(crate) fn panels(&self) -> Panels {
        Panels::from_dock(&self.state)
    }

    pub(crate) fn set_game_capture(&mut self, active: bool) {
        self.game_capture = active;
    }

    pub(crate) fn take_navigation_triangles(&mut self) -> Option<Vec<OverlayVertex>> {
        self.navigation_view.take_triangles()
    }

    pub(crate) fn preview_post(&self) -> bool {
        self.preview_post
    }

    pub(crate) fn viewport_settings(&self) -> ViewportSettings {
        self.viewport_settings
    }

    pub(crate) fn cancel_navigation(&mut self) {
        self.navigation.cancel();
    }

    pub(crate) fn take_scroll(&mut self) -> Vec<ViewportScroll> {
        std::mem::take(&mut self.navigation.scroll)
    }

    pub(crate) fn take_prefab_drop(&mut self) -> Option<(engine_assets::AssetPath, Vec2)> {
        self.prefab_drop.take()
    }

    pub(crate) fn reuse_scroll(&mut self, mut scroll: Vec<ViewportScroll>) {
        scroll.clear();
        self.navigation.scroll = scroll;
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

    pub(crate) fn set_recent_projects(&mut self, projects: Vec<engine_project::RecentProject>) {
        self.toolbar.set_recent_projects(projects);
    }

    pub(crate) fn export_game(
        &mut self,
        project: &Project,
        editor: &Path,
        config_dir: &Path,
        pick: impl FnOnce(Option<&Path>) -> Option<PathBuf>,
    ) {
        self.toolbar.export.start(project, editor, config_dir, pick);
    }

    /// An unfinished export asks before the window closes.
    pub(crate) fn export_holds_window(&mut self) -> bool {
        self.toolbar.export.holds_window()
    }

    /// Returns the request when nothing is unsaved. Otherwise a dialog asks
    /// first and `continue_leaving` reports the answer.
    pub(crate) fn request_leave(
        &mut self,
        editor: &mut EditorState,
        leave: Leave,
    ) -> Option<Leave> {
        let error = match self.prepare_project_change(editor) {
            Ok(false) => return Some(leave),
            Ok(true) => None,
            Err(error) => Some(format!("{error:#}")),
        };
        self.toolbar.ask_before_leaving(leave, error);
        None
    }

    /// Follow the menus and the dialog of this frame.
    pub(crate) fn continue_leaving(&mut self, editor: &mut EditorState) -> Option<Leave> {
        let leave = match self.toolbar.take_leaving()? {
            LeaveStep::Ask(leave) => return self.request_leave(editor, leave),
            LeaveStep::Go(leave) => return Some(leave),
            LeaveStep::Save(leave) => leave,
        };
        let error = match self.save_all(editor) {
            Ok(true) => return Some(leave),
            Ok(false) => "Some documents could not be saved. See the Console.".into(),
            Err(error) => format!("Could not save: {error:#}"),
        };
        let leave = self.toolbar.leave_after_naming(leave)?;
        self.toolbar.ask_before_leaving(leave, Some(error));
        None
    }

    pub(crate) fn prepare_project_change(
        &mut self,
        editor: &mut EditorState,
    ) -> anyhow::Result<bool> {
        // A scene edit may still be in a coalesced pointer gesture and not yet
        // dirty. Complete it before confirming a switch or editor shutdown.
        editor.finish_terrain_stroke();
        self.gizmo.suspend(editor)?;
        editor.finish_edit()?;
        Ok(editor.is_dirty()
            || self.blueprint.is_dirty()
            || self.dialogue.is_dirty()
            || editor.items.is_dirty()
            || editor.schedules.is_dirty())
    }

    /// Save every open document. Returns false when one of them still needs
    /// attention, such as a name for a new scene.
    pub(crate) fn save_all(&mut self, editor: &mut EditorState) -> anyhow::Result<bool> {
        if editor.mode() != EditorMode::Edit {
            editor.stop();
        }
        if self.blueprint.is_dirty() {
            self.blueprint.save_open(editor.asset_browser.root());
        }
        if self.dialogue.is_dirty()
            && let Some(project) = editor.project()
        {
            self.dialogue.save_open(project);
        }
        if editor.items.is_dirty() {
            editor.save_item_asset();
        }
        editor.save_schedules();
        if editor.is_dirty() {
            self.toolbar.save_scene(editor)?;
        }
        Ok(!self.prepare_project_change(editor)?)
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
        let mut reset_layout = false;
        let action = egui::Panel::top(Id::new("toolbar"))
            .show(ui, |ui| {
                self.toolbar.show(
                    ui,
                    editor,
                    crate::toolbar::ViewOptions {
                        settings: &mut self.viewport_settings,
                        waypoints: &mut self.show_waypoints,
                        navigation: &mut self.show_navigation,
                        post: &mut self.preview_post,
                        reset_layout: &mut reset_layout,
                    },
                    !self.game_capture && !flying,
                )
            })
            .inner;
        if reset_layout {
            self.state = Panels::default().to_dock();
        }
        if editor.mode() == EditorMode::Edit {
            // Every Play starts with the game itself.
            self.play_view = PlayView::Game;
            if self.show_navigation {
                let now = ui.input(|input| input.time);
                self.navigation_view.update(editor, now);
            }
        }
        if !self.show_navigation {
            self.navigation_view.hide();
        }
        let game_camera = editor.simulation().is_some_and(|simulation| {
            crate::game_camera::camera_with_preference(
                simulation.scene(),
                1.0,
                simulation.preferred_camera(),
            )
            .is_ok()
        });
        let mut viewer = Viewer {
            viewport_texture,
            input: ViewportInput::default(),
            editor,
            hierarchy: &mut self.hierarchy,
            hierarchy_actions: Vec::new(),
            gizmo: &mut self.gizmo,
            inspector_visible: false,
            camera,
            max_target_dimension,
            flying,
            play_view: &mut self.play_view,
            game_camera,
            game_capture: self.game_capture,
            input_allowed: !self.toolbar.modal_open() && ui.input(|input| input.focused),
            navigation: &mut self.navigation,
            show_waypoints: self.show_waypoints || self.show_navigation,
            navigation_view: &self.navigation_view,
            stats: self.render_stats,
            stats_panel: &self.stats_panel,
            blueprint: &mut self.blueprint,
            dialogue: &mut self.dialogue,
            dialogue_visible: false,
            focus_dialogue: false,
            focus_item: false,
            prefab_drop: &mut self.prefab_drop,
            focus_blueprint: false,
            export_problems: &mut self.export_problems,
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                DockArea::new(&mut self.state)
                    .show_close_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    // A collapsed side panel leaves an empty column.
                    .show_leaf_collapse_buttons(false)
                    .show_inside(ui, &mut viewer);
            });
        // The dock may visit Hierarchy before Viewport. Apply the tree's
        // pointer actions only after the viewport has claimed this frame's
        // navigation gesture, so a second button can't change selection.
        let frame_selection = !flying
            && !viewer.input.navigation.blocked
            && !viewer.editor.terrain_tools.brushing()
            && viewer
                .hierarchy
                .apply(viewer.editor, std::mem::take(&mut viewer.hierarchy_actions));
        let mut focus_problems = false;
        match self.toolbar.export.show(ui.ctx()) {
            Some(ExportEvent::Checked(problems)) => {
                focus_problems = !problems.is_empty();
                *viewer.export_problems = problems;
            }
            Some(ExportEvent::Quit) => self.toolbar.quit(),
            None => {}
        }
        for (requested, tab) in [
            (focus_problems, Tab::Problems),
            (viewer.focus_blueprint, Tab::Blueprint),
            (viewer.focus_dialogue, Tab::Dialogue),
            (viewer.focus_item, Tab::Item),
            // Show the scene that was just opened, not the dialogue in front.
            (self.toolbar.take_opened_scene(), Tab::Viewport),
        ] {
            if requested && let Some(path) = self.state.find_tab(&tab) {
                if let Err(error) = self.state.set_active_tab(path) {
                    tracing::error!(%error, tab = tab.title(), "Could not focus document tab");
                } else {
                    self.state.set_focused_node_and_surface(path.node_path());
                }
            }
        }
        if !viewer.inspector_visible
            && let Err(error) = viewer.editor.finish_edit()
        {
            tracing::error!(%error, "Could not finish inspector edit");
        }
        if viewer.input.pixels.contains(&0) {
            viewer.editor.finish_terrain_stroke();
            viewer.navigation.cancel();
            if let Err(error) = viewer.gizmo.suspend(viewer.editor) {
                tracing::error!(%error, "Could not finish hidden gizmo edit");
            }
        }
        let mut action = viewer.editor.take_document().or(action);
        if action.is_none()
            && viewer.input_allowed
            && !viewer.game_capture
            && save_shortcut(ui.ctx())
        {
            match self.state.find_active_focused().map(|(_, tab)| *tab) {
                Some(Tab::Blueprint) => {
                    if viewer
                        .blueprint
                        .save_open(viewer.editor.asset_browser.root())
                    {
                        viewer.editor.asset_browser.refresh();
                    }
                }
                Some(Tab::Dialogue) => {
                    if let Some(project) = viewer.editor.project()
                        && viewer.dialogue.save_open(project)
                    {
                        viewer.editor.asset_browser.refresh();
                    }
                }
                Some(Tab::Item) => {
                    if viewer.editor.mode() == EditorMode::Edit {
                        viewer.editor.save_item_asset();
                    }
                }
                _ if viewer.editor.mode() == EditorMode::Edit => {
                    action = Some(crate::toolbar::Action::Save);
                }
                _ => {}
            }
        }
        self.toolbar.show_dialogs(ui.ctx(), viewer.editor, action);
        if self.toolbar.modal_open() {
            viewer.editor.finish_terrain_stroke();
            viewer.navigation.cancel();
            viewer.input.navigation = NavigationFrame::default();
            viewer.input.capture_requested = false;
            viewer.input.pick_uv = None;
            viewer.input.pick_waypoint = None;
            *viewer.prefab_drop = None;
            if let Err(error) = viewer.gizmo.suspend(viewer.editor) {
                tracing::error!(%error, "Could not finish gizmo edit before dialog");
            }
        } else if ui.ctx().current_pass_index() == 0
            && viewer.editor.mode() == EditorMode::Edit
            && !viewer.gizmo.dragging()
            && !viewer.editor.terrain_tools.brushing()
            && !viewer.dialogue_visible
            && focused_tab(&mut self.state) != Some(Tab::Blueprint)
            && let Some(redo) =
                history_shortcut(ui.ctx(), flying || viewer.input.navigation.blocked)
        {
            if focused_tab(&mut self.state) == Some(Tab::Item) {
                viewer.editor.items.history(redo);
            } else {
                let _ = viewer.editor.undo_or_redo(redo);
            }
        }
        let drop_button = viewer.gizmo.take_drop_request();
        if ui.ctx().current_pass_index() == 0 && viewer.editor.mode() == EditorMode::Edit {
            let blocked = self.toolbar.modal_open()
                || viewer.dialogue_visible
                || !viewer.input_allowed
                || flying
                || viewer.input.navigation.blocked
                || viewer.gizmo.dragging()
                || viewer.editor.terrain_tools.brushing();
            let viewport_visible = !viewer.input.pixels.contains(&0);
            // Delete or Cmd+D in another panel must not touch the scene: the
            // user means the asset, node or line in front of them.
            let scene_focused = matches!(
                focused_tab(&mut self.state),
                None | Some(Tab::Viewport | Tab::Hierarchy)
            );
            let (shortcut, placement) =
                crate::placement::shortcuts(ui.ctx(), viewport_visible, blocked || !scene_focused);
            viewer.input.placement = placement;
            viewer.input.placement.drop |= drop_button && !blocked;
            viewer.input.placement.frame |= frame_selection && viewport_visible && !blocked;
            if let Err(error) = viewer.editor.apply_placement_shortcut(shortcut) {
                tracing::warn!(error = %format_args!("{error:#}"), "Placement edit rejected");
            }
        }
        viewer.input
    }
}

struct Viewer<'a> {
    editor: &'a mut EditorState,
    hierarchy: &'a mut Hierarchy,
    hierarchy_actions: Vec<HierarchyAction>,
    gizmo: &'a mut ViewportGizmo,
    inspector_visible: bool,
    camera: EditorCamera,
    max_target_dimension: u32,
    flying: bool,
    input_allowed: bool,
    play_view: &'a mut PlayView,
    game_camera: bool,
    game_capture: bool,
    navigation: &'a mut PointerNavigation,
    show_waypoints: bool,
    navigation_view: &'a NavigationView,
    stats: RenderStats,
    stats_panel: &'a StatsPanel,
    blueprint: &'a mut BlueprintEditor,
    dialogue: &'a mut DialogueEditor,
    dialogue_visible: bool,
    focus_dialogue: bool,
    focus_item: bool,
    prefab_drop: &'a mut Option<(engine_assets::AssetPath, Vec2)>,
    focus_blueprint: bool,
    export_problems: &'a mut Vec<ProjectProblem>,
    viewport_texture: TextureId,
    input: ViewportInput,
}

impl Viewer<'_> {
    fn open_item(&mut self, address: Option<engine_assets::AssetPath>) {
        if self.editor.mode() != EditorMode::Edit {
            return;
        }
        self.editor.open_item(address);
        self.focus_item = true;
    }

    fn asset_action(&mut self, action: AssetAction) {
        let blueprint = match action {
            AssetAction::Import(path) => {
                if let Err(error) = self.editor.import_gltf(&path, None) {
                    tracing::error!(%path, error = %format_args!("{error:#}"), "glTF import failed");
                }
                return;
            }
            AssetAction::OpenScene(path) => {
                if self.editor.mode() == EditorMode::Edit {
                    self.editor
                        .queue_document(crate::toolbar::Action::Load(path));
                } else {
                    tracing::warn!(%path, "Stop Play before opening a scene");
                }
                return;
            }
            AssetAction::OpenDialogue(address) => {
                if let Some(project) = self.editor.project() {
                    self.dialogue.open(project, address);
                    self.focus_dialogue = true;
                }
                return;
            }
            AssetAction::NewDialogue => {
                self.dialogue.new_dialogue();
                self.focus_dialogue = true;
                return;
            }
            AssetAction::OpenItem(address) => return self.open_item(Some(address)),
            AssetAction::NewItem => return self.open_item(None),
            AssetAction::NewFile(kind, folder) => {
                let file = NewFile::new(kind, &folder, None);
                self.editor
                    .queue_document(crate::toolbar::Action::NewFile(file));
                return;
            }
            AssetAction::OpenFile(path) => return open_in_system(&path),
            AssetAction::ShowInFolder(path) => {
                if let Err(error) = engine_launch::show_in_folder(&path) {
                    tracing::error!(path = %path.display(), %error, "Could not show the folder");
                }
                return;
            }
            AssetAction::OpenBlueprint(path) => OpenRequest::Existing(path),
            AssetAction::NewBlueprint => OpenRequest::New,
        };
        self.blueprint
            .request(self.editor.asset_browser.root(), blueprint);
        self.focus_blueprint = true;
    }

    /// Bring up the object, the document or the file that a problem is in.
    fn open_problem(&mut self, problem: &ProjectProblem) {
        let Some(address) = self.editor.asset_browser.address_of(&problem.file) else {
            return open_in_system(&problem.file);
        };
        if let Some(entity) = problem.entity {
            self.editor.select_in_scene(address.clone(), entity);
            if self.editor.scene_path() == Some(&address) {
                return;
            }
        }
        if dialogue::is_dialogue(&address)
            && let Some(project) = self.editor.project()
        {
            self.dialogue
                .open_at(project, address, problem.node.clone());
            self.focus_dialogue = true;
        } else if let Some(action) = self.editor.asset_browser.opening(&address) {
            self.asset_action(action);
        } else {
            open_in_system(&problem.file);
        }
    }

    fn game_view(&self) -> bool {
        self.editor.mode() != EditorMode::Edit
            && self.game_camera
            && *self.play_view == PlayView::Game
    }

    /// The picture belongs to the game: no camera gestures, picking or
    /// handles. A click hands over the mouse and keyboard.
    fn game_viewport(&mut self, response: &egui::Response) {
        self.navigation.cancel();
        if let Err(error) = self.gizmo.suspend(self.editor) {
            tracing::error!(%error, "Could not finish gizmo edit");
        }
        if response.clicked_by(PointerButton::Primary) && self.input_allowed {
            response.request_focus();
            self.input.capture_requested = self.editor.mode() == EditorMode::Play;
        }
    }

    /// Tools for the selection on the left, numbers about the frame on the right.
    fn viewport_header(&mut self, ui: &mut Ui) -> bool {
        ui.horizontal_wrapped(|ui| {
            let running = self.editor.mode() != EditorMode::Edit;
            if running {
                self.play_view_switch(ui);
            }
            let game_view = self.game_view();
            let brush_mode = terrain::controls(ui, self.editor);
            if !brush_mode && !game_view {
                self.gizmo.controls(ui, self.editor);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak("?").on_hover_text(
                    "Right mouse + WASD/QE: fly\nMiddle mouse or Alt + left mouse: orbit\nCtrl + middle mouse or Alt + Shift + left mouse: pan\nWheel or touchpad scroll: zoom towards the cursor\nF: frame the selection\nPlay: click the Game view to control it, Shift+Esc or Shift+F1 returns the mouse",
                );
                let stats = self.stats;
                ui.weak(format!("{} draws", stats.draw_calls)).on_hover_text(format!(
                    "Visible meshes: {}\nScene draws: {}\nShadow draws: {}",
                    stats.visible_objects, stats.draw_calls, stats.shadow_draw_calls
                ));
                if game_view && self.editor.mode() == EditorMode::Play {
                    ui.weak(if self.game_capture {
                        "Shift+Esc releases the mouse"
                    } else {
                        "Click the view to play"
                    });
                } else if running && !self.game_camera {
                    ui.weak("No game camera")
                        .on_hover_text("Add a camera to the scene to see the game here.");
                }
            });
            brush_mode
        })
        .inner
    }

    fn play_view_switch(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.game_capture, |ui| {
            let mut shown = if self.game_view() {
                PlayView::Game
            } else {
                PlayView::Scene
            };
            ui.add_enabled_ui(self.game_camera, |ui| {
                if ui
                    .selectable_value(&mut shown, PlayView::Game, "Game")
                    .on_hover_text("The camera and HUD of the game.")
                    .clicked()
                {
                    *self.play_view = PlayView::Game;
                }
            });
            if ui
                .selectable_value(&mut shown, PlayView::Scene, "Scene")
                .on_hover_text("The camera of the editor, selection and handles.")
                .clicked()
            {
                *self.play_view = PlayView::Scene;
            }
        });
        if !self.game_view() {
            ui.separator();
        }
    }
}

fn open_in_system(path: &Path) {
    if let Err(error) = engine_launch::open_file(path) {
        tracing::error!(path = %path.display(), %error, "Could not open the file");
    }
}

/// What kept the last export from being made. Returns the one to open.
fn export_problems(
    ui: &mut Ui,
    project: &Project,
    problems: &mut Vec<ProjectProblem>,
) -> Option<ProjectProblem> {
    if problems.is_empty() {
        return None;
    }
    let mut open = None;
    let clear = ui
        .horizontal(|ui| {
            ui.heading("The game was not exported");
            ui.button("Clear").clicked()
        })
        .inner;
    for problem in problems.iter() {
        let row = ui
            .selectable_label(false, dialogue::format_issue(project, problem))
            .on_hover_text("Double-click to open");
        if row.double_clicked() {
            open = Some(problem.clone());
        }
    }
    ui.separator();
    if clear {
        problems.clear();
    }
    open
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> Id {
        Id::new(tab.title())
    }

    fn title(&mut self, tab: &mut Tab) -> WidgetText {
        // The Console is usually behind the Asset Browser, where a failed save
        // or a broken script would otherwise go unnoticed.
        if *tab == Tab::Console {
            let errors = self.editor.console.unseen_errors(&self.editor.logs);
            if errors > 0 {
                return egui::RichText::new(format!("Console ({errors})"))
                    .color(egui::Color32::from_rgb(240, 110, 100))
                    .into();
            }
        }
        tab.title().into()
    }

    fn is_closeable(&self, _tab: &Tab) -> bool {
        false
    }

    fn allowed_in_windows(&self, _tab: &mut Tab) -> bool {
        false
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        [!matches!(
            tab,
            Tab::Viewport
                | Tab::Hierarchy
                | Tab::Inspector
                | Tab::Console
                | Tab::Assets
                | Tab::Blueprint
                | Tab::Dialogue
                | Tab::Item
        ); 2]
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => {}
            Tab::Hierarchy => {
                self.hierarchy_actions = self.hierarchy.show(ui, self.editor);
                return;
            }
            Tab::Inspector => {
                self.inspector_visible = true;
                return inspector::show(ui, self.editor);
            }
            Tab::Item => return inspector::show_item(ui, self.editor),
            Tab::Console => return self.editor.console.show(ui, &self.editor.logs),
            Tab::Stats => return self.stats_panel.show(ui),
            Tab::GameState => return game_state::show(ui, self.editor.simulation()),
            Tab::Assets => {
                let editable = self.editor.mode() == EditorMode::Edit;
                let action = self
                    .editor
                    .asset_browser
                    .show(ui, &mut self.editor.assets, editable);
                if let Some(action) = action {
                    self.asset_action(action);
                }
                return;
            }
            Tab::Blueprint => {
                if self.blueprint.show(ui, self.editor.asset_browser.root()) {
                    self.editor.asset_browser.refresh();
                }
                return;
            }
            Tab::Dialogue => {
                self.dialogue_visible = true;
                if let Some(project) = self.editor.project()
                    && self.dialogue.show(ui, project)
                {
                    self.editor.asset_browser.refresh();
                }
                return;
            }
            Tab::Problems => {
                let opened = self
                    .editor
                    .project()
                    .and_then(|project| export_problems(ui, project, self.export_problems));
                if let Some(problem) = opened {
                    self.open_problem(&problem);
                }
                if let Some(project) = self.editor.project() {
                    self.focus_dialogue |= self.dialogue.show_problems(ui, project);
                }
                return;
            }
        }

        let brush_mode = self.viewport_header(ui);
        let (rect, response) =
            ui.allocate_exact_size(ui.available_size().max(egui::Vec2::ZERO), Sense::click());
        self.input.rect = Some(rect);
        self.input.game_view = self.game_view();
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
        if self.input.game_view {
            return self.game_viewport(&response);
        }
        let clicked = response.clicked_by(PointerButton::Primary);
        let waypoint_overlay = self.show_waypoints && self.editor.mode() == EditorMode::Edit;
        let waypoint = if waypoint_overlay {
            let aspect = target_aspect(self.input.pixels, self.max_target_dimension);
            waypoints::overlay(
                ui,
                self.editor,
                self.navigation_view,
                rect,
                self.camera,
                aspect,
                if clicked {
                    response.interact_pointer_pos()
                } else {
                    None
                },
            )
        } else {
            None
        };
        let hovered = response.contains_pointer();
        if ui.ctx().current_pass_index() == 0
            && self.input_allowed
            && !self.flying
            && self.editor.mode() == EditorMode::Edit
            && response
                .dnd_hover_payload::<AssetDrag>()
                .is_some_and(|asset| crate::prefab_editor::is_prefab(&asset.0))
        {
            ui.painter().rect_stroke(
                rect,
                0.0,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
            if let Some(asset) = response.dnd_release_payload::<AssetDrag>()
                && let Some(pos) = ui.input(|input| input.pointer.latest_pos())
                && rect.contains(pos)
            {
                *self.prefab_drop = Some((asset.0.clone(), pointer_uv(rect, pos)));
            }
        }
        if ui.ctx().current_pass_index() == 0 {
            if self.input_allowed {
                ui.input(|input| {
                    // A gesture can begin in the viewport and leave it within
                    // the same frame. If the pointer is still inside, honor
                    // egui's occlusion test rather than starting under a popup.
                    let unobscured = hovered
                        || !input
                            .pointer
                            .latest_pos()
                            .is_some_and(|pos| rect.contains(pos));
                    self.navigation.advance(
                        input,
                        rect,
                        self.flying,
                        unobscured && !self.gizmo.dragging(),
                    );
                });
            } else {
                self.navigation.cancel();
            }
        }
        self.input.navigation = self.navigation.frame;
        let reserved = self.input.navigation.blocked || ui.input(|input| input.modifiers.alt);
        if clicked && self.input_allowed && !reserved {
            response.request_focus();
        }
        let secondary_down = ui.input(|input| input.pointer.button_down(PointerButton::Secondary));
        if brush_mode || self.editor.terrain_tools.brushing() {
            terrain::viewport(
                ui,
                self.editor,
                BrushViewport {
                    rect,
                    camera: self.camera,
                    aspect: target_aspect(self.input.pixels, self.max_target_dimension),
                    hovered,
                    enabled: brush_mode
                        && self.input_allowed
                        && !reserved
                        && !secondary_down
                        && !self.flying,
                },
            );
        }
        let blocked = if self.input_allowed
            && !brush_mode
            && !reserved
            && (!secondary_down || self.gizmo.dragging())
        {
            let viewport = HandleViewport {
                rect,
                aspect: target_aspect(self.input.pixels, self.max_target_dimension),
                hovered,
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
        if clicked
            && self.input_allowed
            && !brush_mode
            && !blocked
            && !reserved
            && !secondary_down
            && let Some(position) = response.interact_pointer_pos()
            && rect.contains(position)
        {
            self.input.pick_waypoint = waypoint;
            self.input.pick_uv = waypoint.is_none().then(|| pointer_uv(rect, position));
            self.input.pick_toggle = ui.input(|input| input.modifiers.command);
        }
    }
}

fn save_shortcut(ctx: &egui::Context) -> bool {
    if ctx.current_pass_index() != 0 {
        return false;
    }
    ctx.input_mut(|input| {
        let mut save = false;
        input.events.retain(|event| {
            let matched = matches!(
                event,
                Event::Key {
                    key: egui::Key::S,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } if modifiers.command && !modifiers.alt && !modifiers.shift
            );
            save |= matched;
            !matched
        });
        save
    })
}

fn history_shortcut(ctx: &egui::Context, navigating: bool) -> Option<bool> {
    if navigating || ctx.text_edit_focused() {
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
        let mut draw_options = |events| {
            let full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 540.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::toolbar::rendering_options(ui, &mut settings);
                },
            );
            let position = full.shapes.iter().find_map(|paint| match &paint.shape {
                Shape::Text(text) if text.galley.text() == "Color shadow cascades" => {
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

        let (checkbox, enabled, distance) = draw_options(vec![]);
        assert!(!enabled);
        assert_eq!(distance, 320.0);
        let pos = checkbox.ok_or_else(|| anyhow::anyhow!("cascade checkbox was not painted"))?;
        let pointer_button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw_options(vec![Event::PointerMoved(pos)]);
        draw_options(vec![pointer_button(true)]);
        let (_, enabled, distance) = draw_options(vec![pointer_button(false)]);
        assert!(enabled);
        assert_eq!(distance, 320.0);
        Ok(())
    }

    #[test]
    fn waypoint_toolbar_switch_routes_viewport_marker_clicks() -> anyhow::Result<()> {
        use anyhow::Context;
        use egui::{Modifiers, Shape};

        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        let camera = EditorCamera::default();
        let entity = state.scene_mut().spawn()?;
        let id = state
            .scene()
            .uuid(entity)
            .context("fixture waypoint UUID")?;
        state
            .scene_mut()
            .set_waypoint(entity, engine_scene::Waypoint::default())?;
        state.scene_mut().set_transform(
            entity,
            engine_scene::Transform {
                position: camera.position + camera.forward() * 3.0,
                ..Default::default()
            },
        )?;
        let ctx = egui::Context::default();
        let mut step = |label: &str, events| {
            let mut viewport = ViewportInput::default();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    viewport = dock.show(ui, TextureId::User(3), &mut state, false, camera, 8192);
                },
            );
            let found = output.shapes.iter().find_map(|paint| match &paint.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (viewport, found)
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut click = |pos, next: &str| {
            step(next, vec![Event::PointerMoved(pos)]);
            step(next, vec![press(pos, true)]);
            let (viewport, _) = step(next, vec![press(pos, false)]);
            // A menu that has just opened is laid out on the following frame.
            (viewport, step(next, vec![]).1)
        };
        let menu = click(Pos2::ZERO, "View").1.context("the View menu")?;
        let point = egui::pos2(480.0, 250.0);
        let (hidden, _) = click(point, "");
        assert!(hidden.pick_waypoint.is_none());
        assert!(hidden.pick_uv.is_some());

        let toggle = click(menu, "Waypoints").1.context("the Waypoints item")?;
        click(toggle, "");
        // The first click outside only closes the menu.
        click(egui::pos2(950.0, 5.0), "");
        let rect = hidden.rect.context("the viewport is visible")?;
        let (visible, _) = click(rect.center(), "");
        assert_eq!(visible.pick_waypoint, Some(id));
        assert!(visible.pick_uv.is_none());
        Ok(())
    }

    #[test]
    fn a_waypoint_click_survives_an_extra_layout_pass() {
        let id = engine_scene::Uuid::new_v4();
        let mut input = ViewportInput::default();
        let click = ViewportInput {
            pick_waypoint: Some(id),
            pixels: [10, 10],
            ..Default::default()
        };
        input.accept_pass(click, true);
        let settled = ViewportInput {
            pixels: [20, 20],
            ..Default::default()
        };
        input.accept_pass(settled, false);
        assert_eq!(input.pick_waypoint, Some(id));
        assert_eq!(input.pixels, [20, 20]);
    }

    #[test]
    fn delete_removes_an_entity_only_from_the_scene_panels() -> anyhow::Result<()> {
        use egui::{Key, Modifiers};

        for (tab, deletes) in [
            (Tab::Viewport, true),
            (Tab::Hierarchy, true),
            (Tab::Assets, false),
            (Tab::Blueprint, false),
            (Tab::Console, false),
        ] {
            let mut dock = EditorDock::default();
            let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
            state.create_entity(None, None)?;
            assert!(state.selected.is_some());
            let ctx = egui::Context::default();
            let mut step = |dock: &mut EditorDock, events| {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(960.0, 640.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let camera = EditorCamera::default();
                        dock.show(ui, TextureId::User(3), &mut state, false, camera, 8192);
                    },
                );
                output.drop_without_applying_deltas();
            };
            step(&mut dock, vec![]);
            let path = dock.state.find_tab(&tab).expect("every tab is docked");
            dock.state.set_active_tab(path)?;
            dock.state.set_focused_node_and_surface(path.node_path());
            step(
                &mut dock,
                vec![Event::Key {
                    key: Key::Delete,
                    physical_key: Some(Key::Delete),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            let left = state.scene().roots().len();
            assert_eq!(left, usize::from(!deletes), "{}", tab.title());
        }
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
        assert!((200..750).contains(&input.pixels[0]), "{:?}", input.pixels);
        assert!((100..480).contains(&input.pixels[1]), "{:?}", input.pixels);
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
            (captured, dock.take_scroll())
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
        let (other_panel, scroll) =
            step(vec![wheel(MouseWheelUnit::Line), secondary(outside, true)]);
        assert!(!other_panel.navigation.start_flight);
        assert!(scroll.is_empty());
        step(vec![secondary(outside, false), Event::PointerMoved(inside)]);
        assert_eq!(step(vec![wheel(MouseWheelUnit::Line)]).1[0].steps, 1.0);
        assert_eq!(
            step(vec![wheel(MouseWheelUnit::Point)]).1[0].steps,
            1.0 / 40.0
        );
        let (over_viewport, scroll) =
            step(vec![wheel(MouseWheelUnit::Point), secondary(inside, true)]);
        assert!(over_viewport.navigation.start_flight);
        assert!(scroll.is_empty());
        assert!(
            !step(vec![secondary(inside, false)])
                .0
                .navigation
                .start_flight
        );
        Ok(())
    }

    #[test]
    fn terrain_stroke_reserves_the_viewport_and_command_save_publishes_heightmap()
    -> anyhow::Result<()> {
        use anyhow::Context;
        use egui::{Key, Modifiers};
        use engine_assets::{AssetPath, TerrainPaths};
        use engine_core::logging::LogBuffer;
        use std::{fs, time::Duration};

        let temp = tempfile::tempdir()?;
        let mut state = EditorState::with_root(temp.path(), LogBuffer::new(8))?;
        let scene: AssetPath = "scenes/example.ron".parse()?;
        let path: AssetPath = "terrains/landscape.terrain.ron".parse()?;
        let target = temp.path().join(scene.to_string());
        fs::create_dir(temp.path().join("scenes"))?;
        state.save_scene(scene, &target)?;
        state.create_terrain(&terrain::NewTerrain::default())?;
        state.update_scene(Duration::ZERO, &mut Default::default())?;
        let mut dock = EditorDock::default();
        let ctx = egui::Context::default();
        let mut step = |state: &mut EditorState, events| {
            let mut viewport = ViewportInput::default();
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 720.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    viewport = dock.show(
                        ui,
                        TextureId::User(3),
                        state,
                        false,
                        EditorCamera::default(),
                        8192,
                    )
                },
            )
            .drop_without_applying_deltas();
            viewport
        };
        let original = state
            .assets
            .terrain(&path)
            .context("created terrain")?
            .encode()?;
        let center = step(&mut state, Vec::new())
            .rect
            .context("viewport")?
            .center();
        let button = |pressed| Event::PointerButton {
            pos: center,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        step(&mut state, vec![Event::PointerMoved(center)]);
        assert!(step(&mut state, vec![button(true)]).pick_uv.is_none());
        assert!(state.terrain_tools.brushing());
        assert!(step(&mut state, vec![button(false)]).pick_uv.is_none());
        assert!(!state.terrain_tools.brushing());
        assert_ne!(
            state
                .assets
                .terrain(&path)
                .context("painted terrain")?
                .encode()?,
            original
        );

        state.undo_or_redo(false)?;
        assert_eq!(
            state
                .assets
                .terrain(&path)
                .context("paint undone")?
                .encode()?,
            original
        );
        state.undo_or_redo(true)?;
        step(
            &mut state,
            vec![Event::Key {
                key: Key::S,
                physical_key: Some(Key::S),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
        );
        let heightmap = temp.path().join(TerrainPaths::new(&path)?.height);
        assert_eq!(
            fs::read(heightmap)?,
            state
                .assets
                .terrain(&path)
                .context("saved terrain")?
                .encode()?
                .height
        );
        assert!(!state.is_dirty());
        Ok(())
    }

    #[test]
    fn portable_scene_saves_and_project_replacement_checks_edited_documents() -> anyhow::Result<()>
    {
        use engine_core::logging::LogBuffer;
        use engine_project::Project;
        use std::fs;

        let temp = tempfile::tempdir()?;
        let first = Project::create(temp.path().join("projects/demo"), "Demo", None)?;
        let other = Project::create(temp.path().join("projects/village"), "Village", None)?;
        let other_path = other.startup_scene_path().to_path_buf();
        let other_bytes = fs::read(&other_path)?;
        let scene_path = first.startup_scene_path().to_path_buf();
        let original = fs::read(&scene_path)?;
        let mut state = EditorState::open_project(first, LogBuffer::new(4))?;
        let mut dock = EditorDock::default();
        assert!(!dock.prepare_project_change(&mut state)?);
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        assert!(dock.prepare_project_change(&mut state)?);

        dock.toolbar.show_dialogs(
            &egui::Context::default(),
            &mut state,
            Some(crate::toolbar::Action::Save),
        );
        assert!(!dock.prepare_project_change(&mut state)?);
        assert_ne!(fs::read(scene_path)?, original);
        assert_eq!(fs::read(other_path)?, other_bytes);
        assert!(!temp.path().join("assets").exists());

        state.open_item(None);
        assert!(dock.prepare_project_change(&mut state)?);
        Ok(())
    }

    #[test]
    fn closing_with_unsaved_work_asks_in_the_editor_and_follows_the_answer() -> anyhow::Result<()> {
        use anyhow::Context;
        use engine_core::logging::LogBuffer;
        use engine_project::Project;

        let folder = tempfile::tempdir()?;
        let project = Project::create(folder.path(), "Close", None)?;
        let scene = project.startup_scene_path().to_path_buf();
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let mut dock = EditorDock::default();
        let ctx = egui::Context::default();
        let frame = |dock: &mut EditorDock, state: &mut EditorState, label: &str, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                dock.toolbar.show_dialogs(ui.ctx(), state, None);
            });
            output.textures_delta.clear();
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        let click = |dock: &mut EditorDock, state: &mut EditorState, label: &str| {
            frame(dock, state, label, vec![]);
            let at = frame(dock, state, label, vec![]).context("the button is drawn")?;
            for pressed in [true, false] {
                let button = Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(dock, state, label, vec![Event::PointerMoved(at), button]);
            }
            anyhow::Ok(())
        };

        assert!(dock.request_leave(&mut state, Leave::Quit).is_some());
        let original = std::fs::read(&scene)?;
        state.create_entity(None, None)?;

        assert!(dock.request_leave(&mut state, Leave::Quit).is_none());
        click(&mut dock, &mut state, "Cancel")?;
        assert!(dock.continue_leaving(&mut state).is_none());
        assert!(state.is_dirty() && !dock.toolbar.modal_open());

        assert!(dock.request_leave(&mut state, Leave::Quit).is_none());
        click(&mut dock, &mut state, "Don't Save")?;
        assert!(dock.continue_leaving(&mut state).is_some());
        assert_eq!(std::fs::read(&scene)?, original);

        assert!(dock.request_leave(&mut state, Leave::Quit).is_none());
        click(&mut dock, &mut state, "Save")?;
        assert!(dock.continue_leaving(&mut state).is_some());
        assert_ne!(std::fs::read(&scene)?, original);

        // A new scene needs a name first; the editor still closes afterwards.
        state.new_scene()?;
        state.create_entity(None, None)?;
        assert!(dock.request_leave(&mut state, Leave::Quit).is_none());
        click(&mut dock, &mut state, "Save")?;
        assert!(dock.continue_leaving(&mut state).is_none());
        click(&mut dock, &mut state, "Save")?;
        assert!(dock.continue_leaving(&mut state).is_some());
        assert!(state.scene_path().is_some() && !state.is_dirty());
        Ok(())
    }

    #[test]
    fn command_save_routes_to_the_focused_document() -> anyhow::Result<()> {
        use anyhow::Context;
        use egui::{Key, Modifiers};
        use engine_core::logging::LogBuffer;
        use engine_gameplay::DialogueGraph;
        use engine_project::Project;
        use std::fs;

        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Save Shortcut", None)?;
        let root = project.assets_root().to_owned();
        let startup = project.startup_scene_path().to_path_buf();
        let original_scene = fs::read(&startup)?;
        let dialogue_address: engine_assets::AssetPath = "dialogues/test.dialogue.ron".parse()?;
        let dialogue_file = root.join(dialogue_address.to_string());
        fs::create_dir_all(root.join("dialogues"))?;
        let original_dialogue = DialogueGraph::default().to_ron()?;
        fs::write(&dialogue_file, &original_dialogue)?;
        let mut prefab = engine_scene::Scene::new();
        prefab.spawn()?;
        fs::create_dir_all(root.join("prefabs"))?;
        engine_scene::SceneFile::from_scene(
            &prefab,
            &engine_scene::SerializeContext {
                assets: &engine_assets::AssetServer::with_root(&root)?,
            },
            &engine_scene::ComponentRegistry::new(),
        )?
        .write_atomic(&root.join("prefabs/coin.prefab.ron"))?;
        fs::copy(
            root.join("prefabs/coin.prefab.ron"),
            root.join("prefabs/gold.prefab.ron"),
        )?;
        let item_file = root.join("items/coin.item.ron");
        let original_item = engine_gameplay::ItemDefinition {
            name: "item-coin-name".into(),
            description: "item-coin-description".into(),
            icon: "items/coin.png".into(),
            world: "prefabs/coin.prefab.ron".into(),
            stack: 1,
            tags: Vec::new(),
            props: Default::default(),
            equip: None,
        }
        .to_ron()?;
        fs::create_dir_all(root.join("items"))?;
        fs::write(&item_file, &original_item)?;

        let mut dock = EditorDock::default();
        dock.blueprint.request(&root, OpenRequest::New);
        dock.dialogue.open(&project, dialogue_address);
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        state.open_item(Some("items/coin.item.ron".parse()?));
        state
            .items
            .set_world_prefab("prefabs/gold.prefab.ron".into());

        let ctx = egui::Context::default();
        let mac = Modifiers::MAC_CMD | Modifiers::COMMAND;
        let windows = Modifiers::CTRL | Modifiers::COMMAND;
        let step = |dock: &mut EditorDock, state: &mut EditorState, tab, modifiers, pressed| {
            let path = dock.state.find_tab(&tab).context("missing dock tab")?;
            dock.state.set_active_tab(path)?;
            dock.state.set_focused_node_and_surface(path.node_path());
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
                    events: vec![
                        Event::ModifiersChanged(modifiers),
                        Event::Key {
                            key: Key::S,
                            physical_key: Some(Key::S),
                            modifiers,
                            pressed,
                            repeat: false,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    dock.show(
                        ui,
                        TextureId::User(3),
                        state,
                        false,
                        EditorCamera::default(),
                        8192,
                    );
                },
            )
            .drop_without_applying_deltas();
            anyhow::Ok(())
        };

        step(&mut dock, &mut state, Tab::Blueprint, windows, true)?;
        assert!(
            root.join("untitled.bp.ron").is_file()
                || root.join("blueprints/untitled.bp.ron").is_file()
        );
        assert_eq!(fs::read(&startup)?, original_scene);
        assert_eq!(fs::read_to_string(&dialogue_file)?, original_dialogue);

        step(&mut dock, &mut state, Tab::Blueprint, windows, false)?;
        step(&mut dock, &mut state, Tab::Dialogue, mac, true)?;
        assert_ne!(fs::read_to_string(&dialogue_file)?, original_dialogue);
        assert_eq!(fs::read(&startup)?, original_scene);
        assert!(state.is_dirty());

        assert_eq!(fs::read_to_string(&item_file)?, original_item);

        step(&mut dock, &mut state, Tab::Dialogue, mac, false)?;
        step(&mut dock, &mut state, Tab::Item, windows, true)?;
        assert_eq!(
            fs::read_to_string(&item_file)?,
            original_item.replace("prefabs/coin", "prefabs/gold")
        );
        assert_eq!(fs::read(&startup)?, original_scene);

        step(&mut dock, &mut state, Tab::Item, windows, false)?;
        step(&mut dock, &mut state, Tab::Viewport, windows, true)?;
        assert_ne!(fs::read(&startup)?, original_scene);
        assert!(!state.is_dirty());

        state.new_scene()?;
        step(&mut dock, &mut state, Tab::Viewport, windows, false)?;
        step(&mut dock, &mut state, Tab::Viewport, windows, true)?;
        assert!(dock.toolbar.modal_open(), "untitled uses the usual Save As");
        assert!(!root.join("scenes/untitled.ron").exists());
        Ok(())
    }

    #[test]
    fn navigation_claims_pointer_and_undo_from_press_through_release() -> anyhow::Result<()> {
        use egui::{Key, Modifiers, pos2, vec2};

        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        let selection = state.selected;
        let ctx = egui::Context::default();
        let mut step = |events: Vec<Event>, modifiers| {
            let mut captured = ViewportInput::default();
            let events = std::iter::once(Event::ModifiersChanged(modifiers))
                .chain(events)
                .collect();
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0))),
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
            )
            .drop_without_applying_deltas();
            (
                captured,
                state.selected,
                state.scene().entity_count(),
                dock.gizmo.dragging(),
            )
        };
        let viewport = pos2(475.0, 235.0);
        let hierarchy = pos2(55.0, 150.0);
        let button = |pos, button, pressed, modifiers| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        };
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let undo = || Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            pressed: true,
            repeat: false,
            modifiers: ctrl,
        };
        let middle = PointerButton::Middle;
        let left = PointerButton::Primary;
        step(vec![], Modifiers::NONE);
        step(vec![Event::PointerMoved(hierarchy)], Modifiers::NONE);
        assert!(
            step(
                vec![button(hierarchy, middle, true, Modifiers::NONE)],
                Modifiers::NONE
            )
            .0
            .navigation
            .drag
            .is_none()
        );
        step(
            vec![
                button(hierarchy, middle, false, Modifiers::NONE),
                Event::PointerMoved(viewport),
            ],
            Modifiers::NONE,
        );

        // The route is decided before history/gizmo/game handlers, even if the
        // Undo key and the first button-down are delivered in the same frame.
        let (start, _, count, gizmo_drag) = step(
            vec![button(viewport, middle, true, Modifiers::NONE), undo()],
            ctrl,
        );
        assert_eq!(
            start
                .navigation
                .drag
                .expect("middle click starts orbit")
                .mode,
            DragMode::Orbit
        );
        assert!(!gizmo_drag);
        assert_eq!(count, 1);
        let (drag, _, count, gizmo_drag) = step(vec![Event::PointerMoved(hierarchy), undo()], ctrl);
        let drag = drag
            .navigation
            .drag
            .expect("drag continues outside the viewport");
        assert_eq!(drag.mode, DragMode::Orbit);
        assert_eq!(
            drag.points,
            Vec2::new(hierarchy.x - viewport.x, hierarchy.y - viewport.y)
        );
        assert_eq!(count, 1);
        assert!(!gizmo_drag);
        assert!(
            !step(vec![button(hierarchy, middle, false, ctrl)], ctrl)
                .0
                .navigation
                .dragging
        );
        step(vec![Event::PointerMoved(viewport)], ctrl);
        assert_eq!(
            step(vec![button(viewport, middle, true, ctrl)], ctrl)
                .0
                .navigation
                .drag
                .expect("Ctrl+middle starts pan")
                .mode,
            DragMode::Pan,
        );
        step(vec![button(viewport, middle, false, ctrl)], ctrl);

        let (start, selected, _, gizmo_drag) = step(
            vec![button(viewport, left, true, Modifiers::ALT)],
            Modifiers::ALT,
        );
        assert_eq!(
            start.navigation.drag.expect("Alt+left starts orbit").mode,
            DragMode::Orbit
        );
        assert!(!gizmo_drag);
        assert_eq!(selected, selection);
        let (release, selected, count, gizmo_drag) = step(
            vec![button(viewport, left, false, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(release.pick_uv.is_none());
        assert!(release.navigation.blocked && !gizmo_drag);
        assert_eq!(selected, selection);
        assert_eq!(count, 1);
        // Undo has not been consumed by a UI mutation; it is available again
        // after navigation is released.
        assert_eq!(step(vec![undo()], ctrl).2, 0);
        Ok(())
    }

    #[test]
    fn hierarchy_click_cannot_change_selection_during_an_orbit() -> anyhow::Result<()> {
        use anyhow::Context;
        use egui::{Modifiers, Shape, pos2, vec2};

        fn label_center(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| label_center(shape, label)),
                _ => None,
            }
        }

        let mut dock = EditorDock::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        let cube = state
            .selected
            .context("the cube was selected on creation")?;
        state.create_entity(None, Some(crate::state::Primitive::Sphere))?;
        let sphere = state
            .selected
            .context("the sphere was selected on creation")?;
        let ctx = egui::Context::default();
        let mut step = |events| {
            let mut input = ViewportInput::default();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    input = dock.show(
                        ui,
                        TextureId::User(3),
                        &mut state,
                        false,
                        EditorCamera::default(),
                        8192,
                    )
                },
            );
            let centers = ["Cube", "Sphere"].map(|label| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| label_center(&shape.shape, label))
            });
            output.drop_without_applying_deltas();
            (input, state.selected, centers)
        };
        let [cube_row, sphere_row] = step(vec![]).2;
        let cube_row = cube_row.context("the Hierarchy draws the cube row")?;
        let sphere_row = sphere_row.context("the Hierarchy draws the sphere row")?;
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let press = |pos, which| vec![Event::PointerMoved(pos), button(pos, which, true)];
        let release = |pos, which| vec![button(pos, which, false)];
        let left = PointerButton::Primary;
        let middle = PointerButton::Middle;
        let viewport = pos2(475.0, 235.0);
        step(press(cube_row, left));
        assert_eq!(step(release(cube_row, left)).1, Some(cube));

        assert!(step(press(viewport, middle)).0.navigation.dragging);
        step(press(sphere_row, left));
        let (input, selected, _) = step(release(sphere_row, left));
        assert!(input.navigation.dragging);
        assert_eq!(selected, Some(cube));

        step(release(sphere_row, middle));
        step(press(sphere_row, left));
        assert_eq!(step(release(sphere_row, left)).1, Some(sphere));
        Ok(())
    }

    /// Draws the whole dock and finds texts and buttons in it.
    struct Screen {
        dock: EditorDock,
        state: EditorState,
        ctx: egui::Context,
    }

    impl Screen {
        fn new(state: EditorState) -> Self {
            Self {
                dock: EditorDock::default(),
                state,
                ctx: egui::Context::default(),
            }
        }

        fn playing(camera: bool) -> anyhow::Result<Self> {
            let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
            if camera {
                let entity = state.scene_mut().spawn()?;
                state
                    .scene_mut()
                    .set_camera(entity, engine_scene::CameraComponent::default())?;
            }
            state.play()?;
            state.update_scene(Duration::ZERO, &mut Default::default())?;
            Ok(Self::new(state))
        }

        fn step(&mut self, events: Vec<Event>) -> (ViewportInput, Vec<(String, Pos2)>) {
            let mut input = ViewportInput::default();
            let output = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1366.0, 768.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    input = self.dock.show(
                        ui,
                        TextureId::User(3),
                        &mut self.state,
                        false,
                        EditorCamera::default(),
                        8192,
                    )
                },
            );
            let texts = output
                .shapes
                .iter()
                .filter_map(|paint| match &paint.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        text.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            (input, texts)
        }

        fn click(&mut self, pos: Pos2) -> ViewportInput {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.step(vec![Event::PointerMoved(pos)]);
            assert!(!self.step(vec![button(true)]).0.capture_requested);
            self.step(vec![button(false)]).0
        }

        fn click_text(&mut self, label: &str) -> anyhow::Result<()> {
            let (_, texts) = self.step(vec![]);
            let found = texts.into_iter().find(|(text, _)| text == label);
            self.click(
                found
                    .ok_or_else(|| anyhow::anyhow!("{label} is not drawn"))?
                    .1,
            );
            Ok(())
        }

        fn shows(&mut self, label: &str) -> bool {
            // A window that has just opened is only measured in its first frame.
            self.step(vec![]);
            self.step(vec![]).1.iter().any(|(text, _)| text == label)
        }
    }

    const IN_VIEWPORT: Pos2 = Pos2::new(660.0, 320.0);
    const IN_HIERARCHY: Pos2 = Pos2::new(50.0, 420.0);

    #[test]
    fn play_shows_the_game_and_only_a_click_on_it_hands_over_the_input() -> anyhow::Result<()> {
        let mut play = Screen::playing(true)?;
        assert!(play.step(vec![]).0.game_view, "no click is needed");
        assert!(play.shows("Click the view to play") && !play.shows("Move"));
        assert!(!play.click(IN_HIERARCHY).capture_requested);
        let clicked = play.click(IN_VIEWPORT);
        assert!(clicked.capture_requested && clicked.pick_uv.is_none());

        play.dock.set_game_capture(true);
        assert!(play.shows("Shift+Esc releases the mouse"));
        let secondary = Event::PointerButton {
            pos: IN_VIEWPORT,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let (captured, _) = play.step(vec![secondary]);
        assert!(captured.game_view && !captured.navigation.start_flight);

        // The released mouse and a pause both leave the game on screen.
        play.dock.set_game_capture(false);
        assert!(play.step(vec![]).0.game_view);
        play.state.pause()?;
        assert!(play.step(vec![]).0.game_view);
        assert!(!play.click(IN_VIEWPORT).capture_requested);
        Ok(())
    }

    #[test]
    fn the_scene_view_of_a_running_game_selects_and_never_captures() -> anyhow::Result<()> {
        let mut play = Screen::playing(true)?;
        play.click_text("Scene")?;
        assert!(play.shows("Move"));
        for paused in [false, true] {
            if paused {
                play.state.pause()?;
            }
            let clicked = play.click(IN_VIEWPORT);
            assert!(!clicked.game_view && !clicked.capture_requested);
            assert!(clicked.pick_uv.is_some());
        }
        play.click_text("Game")?;
        assert!(play.step(vec![]).0.game_view);

        // The choice lasts until Stop.
        play.click_text("Scene")?;
        play.state.stop();
        assert!(!play.step(vec![]).0.game_view && !play.shows("Game"));
        play.state.play()?;
        play.state
            .update_scene(Duration::ZERO, &mut Default::default())?;
        assert!(play.step(vec![]).0.game_view);
        Ok(())
    }

    #[test]
    fn an_item_has_its_own_tab_and_undo_beside_the_selected_entity() -> anyhow::Result<()> {
        use egui::{Key, Modifiers};

        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        let cube = state.selected;
        let mut screen = Screen::new(state);
        assert!(!screen.shows("Save Item"));
        screen.click_text("Item")?;
        assert!(screen.state.selected == cube && !screen.shows("Save Item"));
        screen.state.open_item(None);
        assert!(screen.shows("Save Item") && screen.shows("Position (m)"));

        screen.click_text("Add Tag")?;
        assert!(screen.shows("Remove Tag"));
        let undo = || Event::Key {
            key: Key::Z,
            physical_key: Some(Key::Z),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL | Modifiers::COMMAND,
        };
        screen.step(vec![undo()]);
        assert!(!screen.shows("Remove Tag"));
        assert_eq!(screen.state.scene().entity_count(), 1);
        screen.click_text("Viewport")?;
        screen.step(vec![undo()]);
        assert_eq!(screen.state.scene().entity_count(), 0);
        assert!(screen.state.items.is_open());
        Ok(())
    }

    #[test]
    fn a_world_prefab_is_made_from_the_selected_object_inside_the_item_tab() -> anyhow::Result<()> {
        use anyhow::Context as _;

        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("game"), "Gate", Some("gate"))?;
        let mut state =
            EditorState::open_project(project, engine_core::logging::LogBuffer::new(64))?;
        state.create_entity(None, Some(crate::state::Primitive::Cube))?;
        let cube = state.selected.context("a cube")?;
        state.rename_entity(cube, "Coin".into())?;
        state.finish_edit()?;
        state.open_item(None);
        let mut screen = Screen::new(state);
        screen.click_text("Item")?;
        assert!(screen.shows("Name in en") && screen.shows("Description in ru"));
        for prefab in ["first", "instance"] {
            screen.click_text("Make from “Coin”…")?;
            if prefab == "first" {
                assert!(screen.shows("Create Prefab"));
                // The button of the dialog, not the menu of the same name.
                let (_, texts) = screen.step(vec![]);
                let create = texts.into_iter().rfind(|(text, _)| text == "Create");
                screen.click(create.context("the button")?.1);
            }
            assert!(!screen.shows("Create Prefab"));
            // The tab is still in front and has the path.
            assert!(screen.shows("prefabs/Coin.prefab.ron") && screen.shows("Save Item"));
            screen.state.items.set_world_prefab(String::new());
        }
        let root = screen.state.assets.root().to_owned();
        assert!(root.join("prefabs/Coin.prefab.ron").is_file());
        Ok(())
    }

    #[test]
    fn a_new_script_and_a_new_schedule_are_named_in_a_dialog() -> anyhow::Result<()> {
        use anyhow::Context as _;

        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("game"), "Gate", Some("gate"))?;
        let mut state =
            EditorState::open_project(project, engine_core::logging::LogBuffer::new(64))?;
        state.create_entity(None, None)?;
        let guard = state.selected.context("a guard")?;
        state.add_component(guard, "ScriptComponent")?;
        state.add_component(guard, "Resident")?;
        let root = state.assets.root().to_owned();
        state.save_scene("scenes/main.ron".parse()?, &root.join("scenes/main.ron"))?;
        let mut screen = Screen::new(state);
        let enter = |pressed| Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        screen.step(vec![]);
        for (button, name) in [("New Script…", "guard"), ("New Schedule…", "day")] {
            screen.click_text(button)?;
            assert!(screen.shows(button.trim_end_matches('…')));
            // Nothing is made without a name.
            screen.step(vec![enter(true)]);
            screen.step(vec![enter(false)]);
            screen.step(vec![Event::Text(name.into())]);
            screen.step(vec![enter(true)]);
            screen.step(vec![enter(false)]);
            assert!(!screen.shows(button.trim_end_matches('…')), "{button}");
        }
        assert!(root.join("scripts/guard.luau").is_file());
        assert!(root.join("schedules/day.schedule.ron").is_file());

        // The entries are in the Inspector; Save writes them with the scene.
        assert!(screen.shows("08:00"));
        screen.click_text("Add Entry")?;
        assert!(screen.state.schedules.is_dirty());
        let undo = || Event::Key {
            key: egui::Key::Z,
            physical_key: Some(egui::Key::Z),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        };
        screen.step(vec![undo()]);
        assert!(!screen.state.schedules.is_dirty());
        assert!(screen.state.is_dirty(), "the assignment is still there");
        screen.click_text("Add Entry")?;
        assert!(screen.dock.prepare_project_change(&mut screen.state)?);
        screen.click_text("File")?;
        screen.click_text("Save Scene")?;
        assert!(!screen.dock.prepare_project_change(&mut screen.state)?);
        let schedule = engine_gameplay::Schedule::read(&root, "schedules/day.schedule.ron")?;
        assert_eq!(schedule.entries().len(), 2);
        Ok(())
    }

    #[test]
    fn export_asks_about_unsaved_work_and_a_problem_leads_to_its_object() -> anyhow::Result<()> {
        use anyhow::Context as _;

        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("игра one"), "Gate", Some("gate"))?;
        // A second scene with a resident who has no schedule.
        let mut state =
            EditorState::open_project(project, engine_core::logging::LogBuffer::new(64))?;
        state.create_entity(None, None)?;
        let resident = state.selected.context("a new entity")?;
        state.add_component(resident, "Resident")?;
        let root = state.assets.root().to_owned();
        state.save_scene("scenes/town.ron".parse()?, &root.join("scenes/town.ron"))?;
        let main = engine_scene::SceneFile::read(&root.join("scenes/main.ron"))?;
        state.load_scene("scenes/main.ron".parse()?, main)?;
        state.create_entity(None, None)?;
        let mut screen = Screen::new(state);

        screen.click_text("File")?;
        screen.click_text("Export Game…")?;
        assert!(screen.dock.continue_leaving(&mut screen.state).is_none());
        assert!(screen.shows("Save changes?"));
        screen.click_text("Cancel")?;
        assert!(screen.dock.continue_leaving(&mut screen.state).is_none());
        assert!(screen.state.is_dirty() && !screen.shows("Save changes?"));

        screen.click_text("File")?;
        screen.click_text("Export Game…")?;
        assert!(screen.dock.continue_leaving(&mut screen.state).is_none());
        screen.click_text("Save")?;
        let leave = screen.dock.continue_leaving(&mut screen.state);
        assert!(matches!(leave, Some(Leave::Export)));
        assert!(!screen.state.is_dirty());

        let editor = temp.path().join("engine_editor.exe");
        std::fs::write(temp.path().join("engine_runtime.exe"), "runtime")?;
        let project = screen.state.project().context("open project")?;
        let out = temp.path().join("games");
        screen
            .dock
            .export_game(project, &editor, temp.path(), |_| Some(out.clone()));
        let started = std::time::Instant::now();
        while !screen.shows("Close") {
            assert!(started.elapsed() < Duration::from_secs(60));
        }
        assert!(screen.shows("The game was not exported"));
        screen.click_text("Close")?;
        assert!(!out.exists());

        // The Problems tab is in front; the row opens the scene and the object.
        let (_, texts) = screen.step(vec![]);
        let (_, row) = texts
            .iter()
            .find(|(text, _)| text.contains("town.ron") && text.contains("resident"))
            .with_context(|| format!("the problem is listed: {texts:?}"))?;
        let pos = Pos2::new(row.x.min(1000.0), row.y);
        // Not a triple click together with Close.
        for _ in 0..40 {
            screen.step(vec![]);
        }
        screen.click(pos);
        screen.click(pos);
        screen.step(vec![]);
        let opened = screen.state.scene_path().map(ToString::to_string);
        assert_eq!(opened.as_deref(), Some("scenes/town.ron"));
        assert_eq!(screen.state.selected, Some(resident));
        Ok(())
    }

    #[test]
    fn view_menu_brings_the_standard_panels_back() -> anyhow::Result<()> {
        let state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        let mut screen = Screen::new(state);
        let hierarchy = screen.dock.state.find_tab(&Tab::Hierarchy);
        let console = screen.dock.state.find_tab(&Tab::Console);
        let (hierarchy, console) = hierarchy.zip(console).expect("standard tabs");
        let left = egui_dock::TabInsert::Split(egui_dock::Split::Left);
        screen
            .dock
            .state
            .move_tab(hierarchy, (console.node_path(), left));
        assert_ne!(screen.dock.panels(), Panels::default());
        screen.click_text("View")?;
        screen.click_text("Reset Layout")?;
        assert_eq!(screen.dock.panels(), Panels::default());
        Ok(())
    }

    #[test]
    fn a_game_without_a_camera_shows_the_scene_and_says_so() -> anyhow::Result<()> {
        let mut play = Screen::playing(false)?;
        assert!(play.shows("No game camera") && play.shows("Move"));
        let clicked = play.click(IN_VIEWPORT);
        assert!(!clicked.game_view && !clicked.capture_requested);
        assert!(clicked.pick_uv.is_some());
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
