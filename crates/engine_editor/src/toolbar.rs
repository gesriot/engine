use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use egui::{Button, Id, Modal, Ui};
use engine_assets::AssetPath;
use engine_scene::SceneFile;

use crate::state::{EditorMode, EditorState};

#[derive(Default)]
pub(crate) struct Toolbar {
    dialog: Option<Dialog>,
}

pub(crate) enum Action {
    New,
    Save,
    SaveAs,
    Load(AssetPath),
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
    SaveAs {
        input: String,
        error: Option<String>,
    },
}

impl Toolbar {
    pub(crate) fn modal_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(crate) fn buttons(
        &self,
        ui: &mut Ui,
        state: &EditorState,
        collider_wireframe: &mut bool,
    ) -> Option<Action> {
        let mode = state.mode();
        let edit = mode == EditorMode::Edit;
        let available = !self.modal_open();
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(mode.label());
            ui.checkbox(collider_wireframe, "Collider wireframe");
            ui.separator();
            for (label, operation) in [
                ("New", Action::New),
                ("Save", Action::Save),
                ("Save As", Action::SaveAs),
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
                        Replacement::Load(_) => "Open the selected scene without saving this one.",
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
                    ui.heading("Save Scene As");
                    ui.label("Path relative to assets/");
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
        }
    }

    fn act(&mut self, state: &mut EditorState, action: Action) -> Result<()> {
        match action {
            Action::New => self.confirm_or_replace(state, Replacement::New),
            Action::Load(address) => self.confirm_or_replace(state, Replacement::Load(address)),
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
            state.load_scene(address, SceneFile::read(&source)?)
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
    ensure!(
        !path
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".bp.ron")
            && path
                .extension()
                .and_then(|part| part.to_str())
                .is_some_and(|part| part.eq_ignore_ascii_case("ron")),
        "select a scene .ron file, not a .bp.ron blueprint"
    );
    Ok(path)
}

fn disk_path(root: &Path, address: &AssetPath, must_exist: bool) -> Result<PathBuf> {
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
        "scene path escapes assets/: {}",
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
}
