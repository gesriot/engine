use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use egui::{Button, Id, Modal, Ui};
use engine_assets::AssetPath;
use engine_project::RecentProject;
use engine_render::ViewportSettings;
use engine_scene::{PrefabAsset, SceneFile, Uuid};

use crate::{
    export::ExportDialog,
    new_file::NewFile,
    prefab_editor,
    state::{EditorMode, EditorState, Primitive},
};

/// Display options that belong to the View menu, not to a scene.
pub(crate) struct ViewOptions<'a> {
    pub(crate) settings: &'a mut ViewportSettings,
    pub(crate) waypoints: &'a mut bool,
    pub(crate) navigation: &'a mut bool,
    pub(crate) post: &'a mut bool,
    pub(crate) reset_layout: &'a mut bool,
}

#[derive(Default)]
pub(crate) struct Toolbar {
    dialog: Option<Dialog>,
    pub(crate) export: ExportDialog,
    recent_projects: Vec<RecentProject>,
    leaving: Option<LeaveStep>,
    opened_scene: bool,
}

/// What needs an answer about unsaved work first: closing the window, opening
/// another project, or a game made from the files on the disk.
pub(crate) enum Leave {
    Quit,
    Open(ProjectRequest),
    Export,
}

/// What the dock should do next about leaving.
pub(crate) enum LeaveStep {
    /// Ask about unsaved work, if there is any.
    Ask(Leave),
    Save(Leave),
    Go(Leave),
}

pub(crate) enum ProjectRequest {
    OpenFolder,
    NewProject,
    Recent(PathBuf),
}

pub(crate) enum Action {
    New,
    Save,
    SaveAs,
    Load(AssetPath),
    CreatePrefab(Uuid),
    /// The World prefab of the open item, from the selected object.
    CreateItemPrefab,
    CreateEntity(Option<Primitive>),
    CreateTerrain,
    NewFile(NewFile),
    Undo,
    Redo,
    Play,
    Pause,
    Stop,
}

enum Replacement {
    New,
    Load(AssetPath),
    Leave(Leave),
}

enum Dialog {
    ConfirmDiscard {
        replacement: Replacement,
        error: Option<String>,
    },
    CreateTerrain {
        terrain: crate::terrain::NewTerrain,
        error: Option<String>,
    },
    SaveAs {
        input: String,
        error: Option<String>,
        /// What to open after an unsaved scene has been written.
        then: Option<Replacement>,
    },
    CreatePrefab {
        entity: Uuid,
        for_item: bool,
        input: String,
        error: Option<String>,
    },
    NewFile(NewFile),
}

impl Toolbar {
    pub(crate) fn modal_open(&self) -> bool {
        self.dialog.is_some() || self.export.is_open()
    }

    pub(crate) fn set_recent_projects(&mut self, projects: Vec<RecentProject>) {
        self.recent_projects = projects;
    }

    pub(crate) fn take_leaving(&mut self) -> Option<LeaveStep> {
        self.leaving.take()
    }

    /// Ask what to do with unsaved work. The dialog belongs to the editor: a
    /// system one opened while the window closes can stay invisible on Windows.
    pub(crate) fn ask_before_leaving(&mut self, leave: Leave, error: Option<String>) {
        self.dialog = Some(Dialog::ConfirmDiscard {
            replacement: Replacement::Leave(leave),
            error,
        });
    }

    pub(crate) fn quit(&mut self) {
        self.leaving = Some(LeaveStep::Ask(Leave::Quit));
    }

    /// Leave as soon as the open Save As dialog has written the new scene.
    /// Returns the request when no such dialog is open.
    pub(crate) fn leave_after_naming(&mut self, leave: Leave) -> Option<Leave> {
        match &mut self.dialog {
            Some(Dialog::SaveAs { then, .. }) => {
                *then = Some(Replacement::Leave(leave));
                None
            }
            _ => Some(leave),
        }
    }

    /// True once after another scene has been opened.
    pub(crate) fn take_opened_scene(&mut self) -> bool {
        std::mem::take(&mut self.opened_scene)
    }

    fn replace(&mut self, state: &mut EditorState, replacement: Replacement) -> Result<()> {
        match replacement {
            Replacement::Leave(leave) => {
                self.leaving = Some(LeaveStep::Ask(leave));
                return Ok(());
            }
            Replacement::New => state.new_scene()?,
            Replacement::Load(address) => {
                open_document(state, &address).with_context(|| format!("opening {address}"))?;
            }
        }
        self.opened_scene = true;
        Ok(())
    }

    /// The top bar: menus, transport buttons and the current mode.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        state: &EditorState,
        view: ViewOptions<'_>,
        input_allowed: bool,
    ) -> Option<Action> {
        let mut action = None;
        let enabled = input_allowed && !self.modal_open();
        ui.horizontal(|ui| {
            let bar = ui.max_rect();
            ui.add_enabled_ui(enabled, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.menu_button("File", |ui| self.file_menu(ui, state, &mut action));
                    ui.menu_button("Edit", |ui| edit_menu(ui, state, &mut action));
                    ui.menu_button("Create", |ui| create_menu(ui, state, &mut action));
                    ui.menu_button("View", |ui| view_menu(ui, state, view));
                });
            });
            // Keep the transport in the middle of the window, whatever the
            // widths of the menus and of the mode label are.
            let width = 180.0;
            let area = egui::Rect::from_center_size(bar.center(), egui::vec2(width, bar.height()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                ui.horizontal_centered(|ui| transport(ui, state, self.modal_open(), &mut action));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = egui::RichText::new(state.mode().label()).strong();
                ui.label(match mode_color(state.mode()) {
                    Some(color) => text.color(color),
                    None => text,
                });
            });
        });
        action
    }

    fn file_menu(&mut self, ui: &mut Ui, state: &EditorState, action: &mut Option<Action>) {
        let edit = state.mode() == EditorMode::Edit;
        for (label, shortcut, operation) in [
            ("New Scene", None, Action::New),
            ("Save Scene", Some(egui::Key::S), Action::Save),
            ("Save Scene As…", None, Action::SaveAs),
        ] {
            if menu_item(ui, edit, label, shortcut) {
                *action = Some(operation);
            }
        }
        ui.separator();
        if menu_item(ui, true, "Open Project…", None) {
            self.leaving = Some(LeaveStep::Ask(Leave::Open(ProjectRequest::OpenFolder)));
        }
        if menu_item(ui, true, "New Project…", None) {
            self.leaving = Some(LeaveStep::Ask(Leave::Open(ProjectRequest::NewProject)));
        }
        self.recent_projects_menu(ui, state);
        ui.separator();
        if menu_item(ui, edit && state.project().is_some(), "Export Game…", None) {
            self.leaving = Some(LeaveStep::Ask(Leave::Export));
        }
    }

    fn recent_projects_menu(&mut self, ui: &mut Ui, state: &EditorState) {
        ui.menu_button("Recent Projects", |ui| {
            if self.recent_projects.is_empty() {
                ui.weak("No recent projects");
            }
            for recent in &self.recent_projects {
                let current = state
                    .project()
                    .is_some_and(|project| project.root() == recent.root.as_path());
                // Two copies of a project share a name; the folder tells them apart.
                let button =
                    Button::new(recent.name.as_str()).shortcut_text(short_path(&recent.root));
                if ui
                    .add_enabled(!current, button)
                    .on_hover_text(recent.root.display().to_string())
                    .clicked()
                {
                    let request = ProjectRequest::Recent(recent.root.clone());
                    self.leaving = Some(LeaveStep::Ask(Leave::Open(request)));
                    ui.close();
                }
            }
        });
    }

    pub(crate) fn show_dialogs(
        &mut self,
        ctx: &egui::Context,
        state: &mut EditorState,
        action: Option<Action>,
    ) {
        if let Some(action) = action
            && let Err(error) = self.act(state, action)
        {
            tracing::error!(error = %format_args!("{error:#}"), "Toolbar action failed");
        }

        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog {
            Dialog::ConfirmDiscard { replacement, error } => {
                let name = if matches!(replacement, Replacement::Leave(_)) {
                    "this project".into()
                } else {
                    state
                        .scene_path()
                        .map_or_else(|| "this new scene".into(), ToString::to_string)
                };
                let response = Modal::new(Id::new("scene-discard")).show(ctx, |ui| {
                    ui.heading("Save changes?");
                    ui.label(format!("You have unsaved changes in {name}."));
                    if matches!(replacement, Replacement::Leave(Leave::Export)) {
                        ui.weak("The game is made from the saved files.");
                    }
                    if let Some(error) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        (
                            ui.button("Save").clicked(),
                            ui.button("Don't Save").clicked(),
                            ui.button("Cancel").clicked(),
                        )
                    })
                    .inner
                });
                let (save_first, discard, cancel) = response.inner;
                let replacement = match replacement {
                    // Only the dock knows every open document.
                    Replacement::Leave(leave) if save_first => {
                        self.leaving = Some(LeaveStep::Save(leave));
                        return;
                    }
                    Replacement::Leave(leave) if discard => {
                        self.leaving = Some(LeaveStep::Go(leave));
                        return;
                    }
                    other => other,
                };
                if save_first {
                    match state.scene_path().cloned() {
                        // A failed save keeps both the scene and the question.
                        Some(address) => match save(state, address) {
                            Ok(()) => {
                                if let Err(error) = self.replace(state, replacement) {
                                    tracing::error!(error = %format_args!("{error:#}"), "Could not replace scene");
                                }
                            }
                            Err(failure) => {
                                tracing::error!(error = %format_args!("{failure:#}"), "Could not save the scene");
                                self.dialog = Some(Dialog::ConfirmDiscard {
                                    replacement,
                                    error: Some(format!("Could not save: {failure:#}")),
                                });
                            }
                        },
                        None => self.open_save_as(state, Some(replacement)),
                    }
                } else if discard {
                    if let Err(error) = self.replace(state, replacement) {
                        tracing::error!(%error, "Could not replace scene");
                    }
                } else if !cancel && !response.should_close() {
                    self.dialog = Some(Dialog::ConfirmDiscard { replacement, error });
                }
            }
            Dialog::SaveAs {
                mut input,
                mut error,
                then,
            } => {
                let response = Modal::new(Id::new("scene-save-as")).show(ctx, |ui| {
                    ui.heading("Save As");
                    ui.label("Path relative to the project asset folder");
                    let field = ui.add(egui::TextEdit::singleline(&mut input).desired_width(280.0));
                    let enter = (field.has_focus() || field.lost_focus())
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if ui.memory(|memory| memory.focused().is_none()) {
                        field.request_focus();
                    }
                    if let Some(error) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.horizontal(|ui| {
                        let cancel = ui.button("Cancel").clicked();
                        let save = ui.button("Save").clicked() || enter;
                        (cancel, save)
                    })
                    .inner
                });
                let (cancel, confirmed) = response.inner;
                if confirmed {
                    match input
                        .parse::<AssetPath>()
                        .map_err(anyhow::Error::from)
                        .and_then(|address| save(state, address))
                    {
                        Ok(()) => {
                            if let Some(replacement) = then
                                && let Err(error) = self.replace(state, replacement)
                            {
                                tracing::error!(%error, "Could not replace scene");
                            }
                            return;
                        }
                        Err(failure) => {
                            tracing::error!(error = %failure, "Save As failed");
                            error = Some(format!("{failure:#}"));
                        }
                    }
                } else if cancel || response.should_close() {
                    return;
                }
                self.dialog = Some(Dialog::SaveAs { input, error, then });
            }
            Dialog::CreateTerrain {
                mut terrain,
                mut error,
            } => {
                let response = Modal::new(Id::new("create-terrain")).show(ctx, |ui| {
                    ui.heading("New Terrain");
                    terrain.show(ui, &state.asset_browser);
                    if let Some(error) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.horizontal(|ui| {
                        (ui.button("Cancel").clicked(), ui.button("Create").clicked())
                    })
                    .inner
                });
                let (cancel, create) = response.inner;
                if create {
                    match state.create_terrain(&terrain) {
                        Ok(()) => return,
                        Err(failure) => {
                            tracing::error!(error = %failure, "Could not create terrain");
                            error = Some(format!("{failure:#}"));
                        }
                    }
                } else if cancel || response.should_close() {
                    return;
                }
                self.dialog = Some(Dialog::CreateTerrain { terrain, error });
            }
            Dialog::CreatePrefab {
                entity,
                for_item,
                mut input,
                mut error,
            } => {
                let response = Modal::new(Id::new("create-prefab")).show(ctx, |ui| {
                    ui.heading("Create Prefab");
                    ui.label("Path relative to the project asset folder");
                    let field = ui.add(egui::TextEdit::singleline(&mut input).desired_width(280.0));
                    let enter = (field.has_focus() || field.lost_focus())
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if ui.memory(|memory| memory.focused().is_none()) {
                        field.request_focus();
                    }
                    if let Some(error) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.horizontal(|ui| {
                        (
                            ui.button("Cancel").clicked(),
                            ui.button("Create").clicked() || enter,
                        )
                    })
                    .inner
                });
                let (cancel, create) = response.inner;
                if create {
                    match input
                        .parse::<AssetPath>()
                        .map_err(anyhow::Error::from)
                        .and_then(|path| {
                            state.create_prefab(entity, path.clone())?;
                            if for_item {
                                state.items.set_world_prefab(path.to_string());
                            }
                            Ok(())
                        }) {
                        Ok(()) => return,
                        Err(failure) => {
                            tracing::error!(error = %failure, "Could not create prefab");
                            error = Some(format!("{failure:#}"));
                        }
                    }
                } else if cancel || response.should_close() {
                    return;
                }
                self.dialog = Some(Dialog::CreatePrefab {
                    entity,
                    for_item,
                    input,
                    error,
                });
            }
            Dialog::NewFile(mut file) => {
                if file.show(ctx, state) {
                    self.dialog = Some(Dialog::NewFile(file));
                }
            }
        }
    }

    fn act(&mut self, state: &mut EditorState, action: Action) -> Result<()> {
        match action {
            Action::New => self.confirm_or_replace(state, Replacement::New),
            Action::Load(address) => self.confirm_or_replace(state, Replacement::Load(address)),
            Action::CreateEntity(primitive) => state.create_entity(None, primitive),
            Action::Undo => state.undo_or_redo(false),
            Action::Redo => state.undo_or_redo(true),
            Action::CreateTerrain => {
                state.finish_terrain_stroke();
                state.finish_edit()?;
                self.dialog = Some(Dialog::CreateTerrain {
                    terrain: crate::terrain::NewTerrain::default(),
                    error: None,
                });
                Ok(())
            }
            Action::CreatePrefab(entity) => {
                state.finish_edit()?;
                self.dialog = Some(Dialog::CreatePrefab {
                    entity,
                    for_item: false,
                    input: state.default_prefab_path(entity)?,
                    error: None,
                });
                Ok(())
            }
            Action::CreateItemPrefab => {
                state.finish_edit()?;
                let entity = state.selected.context("no object is selected")?;
                // An instance already has the prefab that the item needs.
                let instance = state
                    .scene()
                    .prefab_node(state.resolve(entity)?)
                    .and_then(|node| state.scene().prefab_instance(node.root_uuid))
                    .map(|instance| instance.path.to_string());
                if let Some(path) = instance {
                    state.items.set_world_prefab(path);
                } else {
                    self.dialog = Some(Dialog::CreatePrefab {
                        entity,
                        for_item: true,
                        input: state.default_prefab_path(entity)?,
                        error: None,
                    });
                }
                Ok(())
            }
            Action::NewFile(file) => {
                state.finish_edit()?;
                self.dialog = Some(Dialog::NewFile(file));
                Ok(())
            }
            Action::Save => {
                // They are edited in the Inspector, like the scene.
                state.save_schedules();
                self.save_scene(state)
            }
            Action::SaveAs => {
                self.open_save_as(state, None);
                Ok(())
            }
            Action::Play => state.play(),
            Action::Pause => state.pause(),
            Action::Stop => {
                state.stop();
                Ok(())
            }
        }
    }

    /// Save the scene, or ask for its name first when it has none.
    pub(crate) fn save_scene(&mut self, state: &mut EditorState) -> Result<()> {
        match state.scene_path().cloned() {
            Some(address) => save(state, address),
            None => {
                self.open_save_as(state, None);
                Ok(())
            }
        }
    }

    fn confirm_or_replace(
        &mut self,
        state: &mut EditorState,
        replacement: Replacement,
    ) -> Result<()> {
        state.finish_edit()?;
        if state.is_dirty() {
            self.dialog = Some(Dialog::ConfirmDiscard {
                replacement,
                error: None,
            });
            Ok(())
        } else {
            self.replace(state, replacement)
        }
    }

    fn open_save_as(&mut self, state: &EditorState, then: Option<Replacement>) {
        self.dialog = Some(Dialog::SaveAs {
            input: state
                .scene_path()
                .map_or_else(|| "scenes/untitled.ron".into(), ToString::to_string),
            error: None,
            then,
        });
    }
}

fn menu_item(ui: &mut Ui, enabled: bool, label: &str, key: Option<egui::Key>) -> bool {
    let shortcut = key.map(|key| egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key));
    menu_item_with(ui, enabled, label, shortcut)
}

fn menu_item_with(
    ui: &mut Ui,
    enabled: bool,
    label: &str,
    shortcut: Option<egui::KeyboardShortcut>,
) -> bool {
    let mut button = Button::new(label);
    if let Some(shortcut) = shortcut {
        button = button.shortcut_text(ui.ctx().format_shortcut(&shortcut));
    }
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn edit_menu(ui: &mut Ui, state: &EditorState, action: &mut Option<Action>) {
    let (undo, redo) = state.history_available();
    if menu_item(ui, undo, "Undo", Some(egui::Key::Z)) {
        *action = Some(Action::Undo);
    }
    // Both work everywhere; show the one people expect on their system.
    let shortcut = if cfg!(target_os = "macos") {
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        egui::KeyboardShortcut::new(modifiers, egui::Key::Z)
    } else {
        egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y)
    };
    if menu_item_with(ui, redo, "Redo", Some(shortcut)) {
        *action = Some(Action::Redo);
    }
}

fn create_menu(ui: &mut Ui, state: &EditorState, action: &mut Option<Action>) {
    let edit = state.mode() == EditorMode::Edit;
    for (label, primitive) in [
        ("Empty Entity", None),
        ("Cube", Some(Primitive::Cube)),
        ("Sphere", Some(Primitive::Sphere)),
        ("Plane", Some(Primitive::Plane)),
    ] {
        if menu_item(ui, edit, label, None) {
            *action = Some(Action::CreateEntity(primitive));
        }
    }
    ui.separator();
    if menu_item(ui, edit, "Terrain…", None) {
        *action = Some(Action::CreateTerrain);
    }
}

fn view_menu(ui: &mut Ui, state: &EditorState, view: ViewOptions<'_>) {
    let ViewOptions {
        settings,
        waypoints,
        navigation,
        post,
        reset_layout,
    } = view;
    let edit = state.mode() == EditorMode::Edit;
    ui.checkbox(&mut settings.grid, "Grid");
    ui.checkbox(&mut settings.collider_wireframe, "Colliders");
    ui.add_enabled(edit, egui::Checkbox::new(waypoints, "Waypoints"))
        .on_hover_text("Show the named goals of residents in Edit.");
    ui.add_enabled(edit, egui::Checkbox::new(navigation, "Navigation"))
        .on_hover_text(
            "Show in Edit where the selected character can walk, or one of the standard size. \
             Waypoints off the map are red.",
        );
    ui.add_enabled(edit, egui::Checkbox::new(post, "Post-processing"))
        .on_hover_text("Preview the active scene camera's post-processing in Edit.");
    ui.separator();
    ui.menu_button("Rendering", |ui| rendering_options(ui, settings));
    ui.separator();
    if menu_item(ui, true, "Reset Layout", None) {
        *reset_layout = true;
    }
}

pub(crate) fn rendering_options(ui: &mut Ui, settings: &mut ViewportSettings) {
    ui.checkbox(&mut settings.msaa, "Antialiasing (MSAA 4×)");
    ui.add(
        egui::Slider::new(&mut settings.ev100, 0.0..=16.0)
            .text("Exposure (EV100)")
            .max_decimals(1),
    );
    ui.add(
        egui::DragValue::new(&mut settings.shadow_distance)
            .range(0.0..=1000.0)
            .speed(1.0)
            .prefix("Shadow distance ")
            .suffix(" m"),
    )
    .on_hover_text("Set to 0 to disable directional shadows.");
    ui.checkbox(&mut settings.shadow_debug_cascades, "Color shadow cascades");
    ui.checkbox(&mut settings.parallel_culling, "Multithreaded culling");
}

fn transport(ui: &mut Ui, state: &EditorState, modal: bool, action: &mut Option<Action>) {
    let mode = state.mode();
    let size = egui::vec2(34.0, ui.spacing().interact_size.y);
    for (icon, hint, enabled, active, operation) in [
        (
            "▶",
            if mode == EditorMode::Paused {
                "Resume"
            } else {
                "Play"
            },
            mode != EditorMode::Play,
            mode == EditorMode::Play,
            Action::Play,
        ),
        (
            "⏸",
            "Pause",
            mode == EditorMode::Play,
            mode == EditorMode::Paused,
            Action::Pause,
        ),
        (
            "⏹",
            "Stop and return to Edit",
            mode != EditorMode::Edit,
            false,
            Action::Stop,
        ),
    ] {
        let button = Button::new(icon).selected(active).min_size(size);
        if ui
            .add_enabled(enabled && !modal, button)
            .on_hover_text(hint)
            .on_disabled_hover_text(hint)
            .clicked()
        {
            *action = Some(operation);
        }
    }
}

/// Edits made outside Edit mode are lost on Stop, so make the mode obvious.
pub(crate) fn mode_color(mode: EditorMode) -> Option<egui::Color32> {
    match mode {
        EditorMode::Edit => None,
        EditorMode::Play => Some(egui::Color32::from_rgb(104, 190, 120)),
        EditorMode::Paused => Some(egui::Color32::from_rgb(228, 178, 84)),
    }
}

fn open_document(state: &mut EditorState, address: &AssetPath) -> Result<()> {
    let source = disk_path(state.asset_browser.root(), address, true)?;
    let file = if prefab_editor::is_prefab(address) {
        PrefabAsset::read(&source)?.into_scene_file()
    } else {
        SceneFile::read(&source)?
    };
    state.load_scene(address.clone(), file)
}

fn save(state: &mut EditorState, address: AssetPath) -> Result<()> {
    let target = disk_path(state.asset_browser.root(), &address, false)?;
    state.save_scene(address, &target)
}

/// The end of a long path is what tells two folders apart.
fn short_path(path: &Path) -> String {
    const LIMIT: usize = 44;
    let text = path.display().to_string();
    let length = text.chars().count();
    if length <= LIMIT {
        return text;
    }
    let tail: String = text.chars().skip(length - LIMIT + 1).collect();
    format!("…{tail}")
}

/// AssetPath handles the lexical checks; a scene file cannot be a built-in or a sub-asset.
fn validate_address(address: &AssetPath) -> Result<PathBuf> {
    let text = address.to_string();
    ensure!(
        !address.is_builtin() && !text.contains(['#', ':']),
        "use a relative scene file path without a sub-asset label"
    );
    let path = PathBuf::from(text);
    let lowercase = path.to_string_lossy().to_ascii_lowercase();
    ensure!(
        !lowercase.ends_with(".dialogue.ron")
            && !lowercase.ends_with(".bp.ron")
            && !lowercase.ends_with(".props.ron")
            && !lowercase.ends_with(".terrain.ron")
            && !lowercase.ends_with(".item.ron")
            && !lowercase.ends_with(".schedule.ron")
            && !lowercase.ends_with(".markers.ron")
            && path
                .extension()
                .and_then(|part| part.to_str())
                .is_some_and(|part| part.eq_ignore_ascii_case("ron")),
        "select a scene .ron or .prefab.ron file"
    );
    Ok(path)
}

pub(crate) fn disk_path(root: &Path, address: &AssetPath, must_exist: bool) -> Result<PathBuf> {
    let relative = validate_address(address)?;
    let root = root
        .canonicalize()
        .with_context(|| format!("opening assets root {}", root.display()))?;
    let target = root.join(relative);
    // Resolve the parent separately so Save As works for a file not yet on disk.
    let parent = target
        .parent()
        .context("scene file path has no parent directory")?;
    let parent = parent
        .canonicalize()
        .with_context(|| format!("opening {}", parent.display()))?;
    ensure!(
        parent.starts_with(&root),
        "scene path escapes the project asset folder: {}",
        target.display()
    );
    let target = parent.join(target.file_name().context("scene path has no filename")?);
    match fs::symlink_metadata(&target) {
        Ok(metadata) => ensure!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "scene path is not a regular file: {}",
            target.display()
        ),
        Err(error) if !must_exist && error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("opening {}", target.display())),
    }
    Ok(target)
}

pub(crate) fn recovery_path(root: &Path, source: Option<&AssetPath>) -> Result<PathBuf> {
    let address = if let Some(source) = source {
        let relative = validate_address(source)?.with_extension("recovered.ron");
        relative
            .to_str()
            .context("scene recovery path is not UTF-8")?
            .parse()?
    } else {
        let directory = root.join("scenes");
        fs::create_dir_all(&directory)
            .with_context(|| format!("creating {}", directory.display()))?;
        "scenes/untitled.recovered.ron".parse()?
    };
    disk_path(root, &address, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_addresses_are_relative_files_not_builtins_or_subassets() -> Result<()> {
        for input in ["scenes/Concord.ron", r"scenes\Concord.RON"] {
            let path = validate_address(&input.parse()?)?;
            assert_eq!(
                path.file_name().and_then(|s| s.to_str()),
                Some(if input.ends_with(".ron") {
                    "Concord.ron"
                } else {
                    "Concord.RON"
                })
            );
        }
        for input in [
            "file.glb",
            "builtin://cube",
            "blueprints/mover.bp.ron",
            "blueprints/mover.BP.RON",
            "scripts/lamp.props.ron",
            "items/lamp.item.ron",
            "schedules/lamp.schedule.ron",
            "models/lamp.markers.ron",
            "scenes/file.ron#part",
            "dir/file:stream.ron",
        ] {
            assert!(validate_address(&input.parse()?).is_err());
        }
        assert!("../file.ron".parse::<AssetPath>().is_err());
        Ok(())
    }

    #[test]
    fn new_requires_confirmation_only_when_dirty() -> Result<()> {
        let mut toolbar = Toolbar::default();
        let mut state = EditorState::new(engine_core::logging::LogBuffer::new(8))?;
        toolbar.act(&mut state, Action::New)?;
        assert!(!toolbar.modal_open());
        state.create_entity(None, None)?;
        toolbar.act(&mut state, Action::New)?;
        assert!(matches!(
            toolbar.dialog,
            Some(Dialog::ConfirmDiscard {
                replacement: Replacement::New,
                ..
            })
        ));
        assert_eq!(state.scene().roots().len(), 1);
        Ok(())
    }

    #[test]
    fn a_scene_that_does_not_open_is_named() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = engine_project::Project::create(temp.path(), "Broken", None)?;
        fs::write(
            project.assets_root().join("scenes/broken.ron"),
            "(version:1, entities:[ (uuid: \"bad",
        )?;
        let mut state =
            EditorState::open_project(project, engine_core::logging::LogBuffer::new(8))?;
        let before = state.scene_path().cloned();
        let error = Toolbar::default()
            .act(&mut state, Action::Load("scenes/broken.ron".parse()?))
            .expect_err("the file is broken");
        let text = format!("{error:#}");
        assert!(text.contains("scenes/broken.ron"), "{text}");
        assert!(text.contains("Expected end of string"), "{text}");
        assert_eq!(state.scene_path().cloned(), before);
        Ok(())
    }

    #[test]
    fn unsaved_dialog_can_save_before_opening_another_scene() -> Result<()> {
        use engine_core::logging::LogBuffer;
        use engine_project::Project;

        let folder = tempfile::tempdir()?;
        let project = Project::create(folder.path(), "Unsaved", None)?;
        let assets = project.assets_root().to_owned();
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let current = state.scene_path().context("the start scene")?.clone();
        let before = SceneFile::read(&assets.join(current.to_string()))?;
        state.create_entity(None, None)?;

        let mut toolbar = Toolbar::default();
        toolbar.act(&mut state, Action::New)?;
        let ctx = egui::Context::default();
        let mut frame = |events, state: &mut EditorState| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| toolbar.show_dialogs(ui.ctx(), state, None),
            );
            output.textures_delta.clear();
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Save" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        frame(vec![], &mut state);
        let save = frame(vec![], &mut state).context("a Save button")?;
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos: save,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(save), button], &mut state);
        }
        let saved = SceneFile::read(&assets.join(current.to_string()))?;
        assert_eq!(saved.entities.len(), before.entities.len() + 1);
        assert_eq!(state.scene_path(), None, "the new scene is open");
        assert!(!state.is_dirty());
        Ok(())
    }

    #[test]
    fn prefab_opens_as_a_document_and_saves_back_to_the_prefab_file() -> Result<()> {
        use engine_core::logging::LogBuffer;
        use engine_project::Project;
        use engine_scene::{SerializeContext, Tag};

        let folder = tempfile::tempdir()?;
        let project = Project::create(folder.path(), "Prefab Editor", None)?;
        let assets_root = project.assets_root().to_owned();
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let mut authored = engine_scene::Scene::new();
        let entity = authored.spawn()?;
        authored.set_tag(entity, Tag("Lamp".into()))?;
        let asset = PrefabAsset::from_subtree(
            &authored,
            entity,
            &SerializeContext {
                assets: &state.assets,
            },
            &state.components,
        )?;
        fs::create_dir(assets_root.join("prefabs"))?;
        let address: AssetPath = "prefabs/lamp.prefab.ron".parse()?;
        let path = assets_root.join(address.to_string());
        asset.write_atomic(&path)?;
        let mut toolbar = Toolbar::default();
        toolbar.act(&mut state, Action::Load(address.clone()))?;
        assert_eq!(state.title(), "prefabs/lamp.prefab.ron | Prefab Editor");
        assert_eq!(state.scene_path(), Some(&address));
        let root = state.scene().roots()[0];
        state.scene_mut().set_tag(root, Tag("Floor Lamp".into()))?;
        toolbar.act(&mut state, Action::Save)?;
        let revised = PrefabAsset::read(&path)?;
        assert_eq!(revised.source_root(), asset.source_root());
        assert_eq!(
            revised.into_scene_file().entities[0].components["Tag"],
            ron::Value::String("Floor Lamp".into())
        );
        Ok(())
    }
}
