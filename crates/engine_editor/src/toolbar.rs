use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use egui::{Button, Id, Modal, Ui};
use engine_assets::AssetPath;
use engine_project::RecentProject;
use engine_scene::{PrefabAsset, SceneFile, Uuid};

use crate::{
    prefab_editor,
    state::{EditorMode, EditorState},
};

#[derive(Default)]
pub(crate) struct Toolbar {
    dialog: Option<Dialog>,
    recent_projects: Vec<RecentProject>,
    project_request: Option<ProjectRequest>,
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
    CreateTerrain,
    WaypointLink { a: Uuid, b: Uuid, linked: bool },
    Play,
    Pause,
    Stop,
}

enum Replacement {
    New,
    Load(AssetPath),
}

enum Dialog {
    ConfirmDiscard(Replacement),
    CreateTerrain {
        terrain: crate::terrain::NewTerrain,
        error: Option<String>,
    },
    SaveAs {
        input: String,
        error: Option<String>,
    },
    CreatePrefab {
        entity: Uuid,
        input: String,
        error: Option<String>,
    },
}

impl Toolbar {
    pub(crate) fn modal_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(crate) fn set_recent_projects(&mut self, projects: Vec<RecentProject>) {
        self.recent_projects = projects;
    }

    pub(crate) fn take_project_request(&mut self) -> Option<ProjectRequest> {
        self.project_request.take()
    }

    pub(crate) fn file_menu(&mut self, ui: &mut Ui, state: &EditorState, input_allowed: bool) {
        ui.add_enabled_ui(input_allowed && !self.modal_open(), |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open Project…").clicked() {
                        self.project_request = Some(ProjectRequest::OpenFolder);
                        ui.close();
                    }
                    if ui.button("New Project…").clicked() {
                        self.project_request = Some(ProjectRequest::NewProject);
                        ui.close();
                    }
                    ui.menu_button("Recent", |ui| {
                        if self.recent_projects.is_empty() {
                            ui.weak("No recent projects");
                        }
                        for recent in &self.recent_projects {
                            let current = state
                                .project()
                                .is_some_and(|project| project.root() == recent.root.as_path());
                            if ui
                                .add_enabled(!current, Button::new(recent.name.as_str()))
                                .on_hover_text(recent.root.display().to_string())
                                .clicked()
                            {
                                self.project_request =
                                    Some(ProjectRequest::Recent(recent.root.clone()));
                                ui.close();
                            }
                        }
                    });
                });
            });
        });
    }

    pub(crate) fn buttons(
        &self,
        ui: &mut Ui,
        state: &EditorState,
        collider_wireframe: &mut bool,
        show_waypoints: &mut bool,
        preview_post: &mut bool,
    ) -> Option<Action> {
        let mode = state.mode();
        let edit = mode == EditorMode::Edit;
        let available = !self.modal_open();
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(mode.label());
            ui.checkbox(collider_wireframe, "Collider wireframe");
            ui.add_enabled(edit, egui::Checkbox::new(preview_post, "Post"))
                .on_hover_text("Preview the active scene camera's post-processing in Edit.");
            action =
                crate::waypoints::toolbar_controls(ui, state, show_waypoints, edit && available);
            ui.separator();
            for (label, operation) in [
                ("New", Action::New),
                ("Save", Action::Save),
                ("Save As", Action::SaveAs),
                ("New Terrain", Action::CreateTerrain),
            ] {
                if ui
                    .add_enabled(edit && available, Button::new(label))
                    .clicked()
                {
                    action = Some(operation);
                }
            }
            let selected = state
                .asset_browser
                .selected()
                .filter(|address| validate_address(address).is_ok());
            let load = ui
                .add_enabled(edit && available && selected.is_some(), Button::new("Load"))
                .on_disabled_hover_text("Select a .ron file in Asset Browser.");
            if load.clicked()
                && let Some(selected) = selected
            {
                action = Some(Action::Load(selected.clone()));
            }
            ui.separator();
            let play_label = if mode == EditorMode::Paused {
                "Play (Resume)"
            } else {
                "Play"
            };
            if ui
                .add_enabled(
                    available && mode != EditorMode::Play,
                    Button::new(play_label),
                )
                .clicked()
            {
                action = Some(Action::Play);
            }
            if ui
                .add_enabled(available && mode == EditorMode::Play, Button::new("Pause"))
                .clicked()
            {
                action = Some(Action::Pause);
            }
            if ui
                .add_enabled(available && !edit, Button::new("Stop"))
                .clicked()
            {
                action = Some(Action::Stop);
            }
        });
        action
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
            tracing::error!(%error, "Toolbar action failed");
        }

        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog {
            Dialog::ConfirmDiscard(replacement) => {
                let response = Modal::new(Id::new("scene-discard")).show(ctx, |ui| {
                    ui.heading("Discard unsaved edits?");
                    ui.label(match replacement {
                        Replacement::New => "Create a new scene without saving this one.",
                        Replacement::Load(_) => {
                            "Open the selected document without saving this one."
                        }
                    });
                    ui.horizontal(|ui| {
                        let cancel = ui.button("Cancel").clicked();
                        let discard = ui.button("Discard").clicked();
                        (cancel, discard)
                    })
                    .inner
                });
                let (cancel, discard) = response.inner;
                if discard {
                    if let Err(error) = replace(state, replacement) {
                        tracing::error!(%error, "Could not replace scene");
                    }
                } else if !cancel && !response.should_close() {
                    self.dialog = Some(Dialog::ConfirmDiscard(replacement));
                }
            }
            Dialog::SaveAs {
                mut input,
                mut error,
            } => {
                let response = Modal::new(Id::new("scene-save-as")).show(ctx, |ui| {
                    ui.heading("Save As");
                    ui.label("Path relative to the project asset folder");
                    let field = ui.add(egui::TextEdit::singleline(&mut input).desired_width(280.0));
                    let enter = (field.has_focus() || field.lost_focus())
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
                        Ok(()) => return,
                        Err(failure) => {
                            tracing::error!(error = %failure, "Save As failed");
                            error = Some(format!("{failure:#}"));
                        }
                    }
                } else if cancel || response.should_close() {
                    return;
                }
                self.dialog = Some(Dialog::SaveAs { input, error });
            }
            Dialog::CreateTerrain {
                mut terrain,
                mut error,
            } => {
                let response = Modal::new(Id::new("create-terrain")).show(ctx, |ui| {
                    ui.heading("New Terrain");
                    terrain.show(ui);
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
                mut input,
                mut error,
            } => {
                let response = Modal::new(Id::new("create-prefab")).show(ctx, |ui| {
                    ui.heading("Create Prefab");
                    ui.label("Path relative to the project asset folder");
                    let field = ui.add(egui::TextEdit::singleline(&mut input).desired_width(280.0));
                    let enter = (field.has_focus() || field.lost_focus())
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
                        .and_then(|path| state.create_prefab(entity, path))
                    {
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
                    input,
                    error,
                });
            }
        }
    }

    fn act(&mut self, state: &mut EditorState, action: Action) -> Result<()> {
        match action {
            Action::New => self.confirm_or_replace(state, Replacement::New),
            Action::Load(address) => self.confirm_or_replace(state, Replacement::Load(address)),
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
                    input: state.default_prefab_path(entity)?,
                    error: None,
                });
                Ok(())
            }
            Action::Save => {
                if let Some(address) = state.scene_path().cloned() {
                    save(state, address)
                } else {
                    self.open_save_as(state);
                    Ok(())
                }
            }
            Action::SaveAs => {
                self.open_save_as(state);
                Ok(())
            }
            Action::WaypointLink { a, b, linked } => state.set_waypoint_link(a, b, linked),
            Action::Play => state.play(),
            Action::Pause => state.pause(),
            Action::Stop => {
                state.stop();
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
            self.dialog = Some(Dialog::ConfirmDiscard(replacement));
            Ok(())
        } else {
            replace(state, replacement)
        }
    }

    fn open_save_as(&mut self, state: &EditorState) {
        self.dialog = Some(Dialog::SaveAs {
            input: state
                .scene_path()
                .map_or_else(|| "scenes/untitled.ron".into(), ToString::to_string),
            error: None,
        });
    }
}

fn save(state: &mut EditorState, address: AssetPath) -> Result<()> {
    let target = disk_path(state.asset_browser.root(), &address, false)?;
    state.save_scene(address, &target)
}

fn replace(state: &mut EditorState, replacement: Replacement) -> Result<()> {
    match replacement {
        Replacement::New => state.new_scene(),
        Replacement::Load(address) => {
            let source = disk_path(state.asset_browser.root(), &address, true)?;
            let file = if prefab_editor::is_prefab(&address) {
                PrefabAsset::read(&source)?.into_scene_file()
            } else {
                SceneFile::read(&source)?
            };
            state.load_scene(address, file)
        }
    }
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
            Some(Dialog::ConfirmDiscard(Replacement::New))
        ));
        assert_eq!(state.scene().roots().len(), 1);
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
