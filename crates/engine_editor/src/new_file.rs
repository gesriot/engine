//! Scripts and schedules made in the editor from a name and a template.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use egui::{Id, Modal};
use engine_assets::AssetPath;
use engine_gameplay::{Schedule, ScheduleEntry};
use engine_scene::{Resident, ScriptComponent, Uuid};

use crate::{
    document_files::create_file,
    state::{EditorMode, EditorState},
};

const BACK_TO_GROUND: (&str, &str) = (
    "scripts/std/back_to_ground.luau",
    include_str!("../../../assets/scripts/std/back_to_ground.luau"),
);
const CAMERA: (&str, &str) = (
    "scripts/std/third_person_camera.luau",
    include_str!("../../../assets/scripts/std/third_person_camera.luau"),
);
const CAMERA_PROPS: (&str, &str) = (
    "scripts/std/third_person_camera.props.ron",
    include_str!("../../../assets/scripts/std/third_person_camera.props.ron"),
);
const PROJECTILE: (&str, &str) = (
    "scripts/std/projectile.luau",
    include_str!("../../../assets/scripts/std/projectile.luau"),
);
const PROJECTILE_PROPS: (&str, &str) = (
    "scripts/std/projectile.props.ron",
    include_str!("../../../assets/scripts/std/projectile.props.ron"),
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileKind {
    Script,
    Schedule,
}

impl FileKind {
    fn title(self) -> &'static str {
        match self {
            Self::Script => "New Script",
            Self::Schedule => "New Schedule",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Self::Script => "scripts",
            Self::Schedule => "schedules",
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Script => ".luau",
            Self::Schedule => ".schedule.ron",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Template {
    Empty,
    Player,
    Camera,
    Projectile,
}

impl Template {
    const ALL: [Self; 4] = [Self::Empty, Self::Player, Self::Camera, Self::Projectile];

    fn label(self) -> &'static str {
        match self {
            Self::Empty => "Empty script",
            Self::Player => "Third-person player",
            Self::Camera => "Third-person camera",
            Self::Projectile => "Projectile",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Empty => "Every function that the engine calls, ready to fill in.",
            Self::Player => {
                "Walks and jumps. For a root object with a Character Controller; \
                 choose its camera in the script properties."
            }
            Self::Camera => {
                "Follows an object and turns with the mouse. For a root object with \
                 a Camera; choose the target in the script properties."
            }
            Self::Projectile => {
                "Flies and tells what it hit. For the root of a prefab without a \
                 Collider; the script of a shooter spawns it and sends \"launch\"."
            }
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Empty => include_str!("new_file/empty.luau"),
            Self::Player => include_str!("new_file/player.luau"),
            Self::Camera => include_str!("new_file/camera.luau"),
            Self::Projectile => include_str!("new_file/projectile.luau"),
        }
    }

    fn props(self) -> Option<&'static str> {
        match self {
            Self::Empty => None,
            Self::Player => Some(include_str!("new_file/player.props.ron")),
            Self::Camera => Some(CAMERA_PROPS.1),
            Self::Projectile => Some(PROJECTILE_PROPS.1),
        }
    }

    /// What the script needs from `scripts/std`.
    fn standard(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Empty => &[],
            Self::Player => &[BACK_TO_GROUND],
            Self::Camera => &[CAMERA, CAMERA_PROPS],
            Self::Projectile => &[PROJECTILE, PROJECTILE_PROPS],
        }
    }
}

/// The name and the template that the author is choosing.
pub(crate) struct NewFile {
    kind: FileKind,
    folder: String,
    name: String,
    template: Template,
    /// The object that gets the new file.
    owner: Option<Uuid>,
    error: Option<String>,
}

impl NewFile {
    /// From Asset Browser the file goes to the open folder, from an object to
    /// the usual one.
    pub(crate) fn new(kind: FileKind, folder: &Path, owner: Option<Uuid>) -> Self {
        let folder = folder
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        Self {
            kind,
            folder: if folder.is_empty() {
                kind.folder().into()
            } else {
                folder
            },
            name: String::new(),
            template: Template::Empty,
            owner,
            error: None,
        }
    }

    fn address(&self) -> Result<AssetPath> {
        let suffix = self.kind.suffix();
        let name = self.name.trim();
        let name = name.strip_suffix(suffix).unwrap_or(name);
        ensure!(!name.is_empty(), "Enter a name.");
        for part in name.split('/') {
            ensure!(
                part.trim() == part
                    && !part.is_empty()
                    && part
                        .chars()
                        .all(|char| char.is_alphanumeric() || "_- ".contains(char)),
                "Use letters, digits, spaces, _ and - in a name, and / for a folder."
            );
        }
        Ok(format!("{}/{name}{suffix}", self.folder).parse()?)
    }

    /// Returns false when the dialog is done.
    pub(crate) fn show(&mut self, ctx: &egui::Context, state: &mut EditorState) -> bool {
        let address = self.address();
        let response = Modal::new(Id::new("new-file")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading(self.kind.title());
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text("Name")
                    .desired_width(f32::INFINITY),
            );
            // Before the field takes the focus back.
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.memory(|memory| memory.focused().is_none()) {
                field.request_focus();
            }
            if self.kind == FileKind::Script {
                for template in Template::ALL {
                    ui.radio_value(&mut self.template, template, template.label());
                }
                // The buttons stay in place under a longer description.
                let size = egui::vec2(ui.available_width(), 3.0 * ui.spacing().interact_size.y);
                ui.allocate_ui(size, |ui| {
                    ui.set_min_height(size.y);
                    ui.weak(self.template.about());
                });
            }
            if field.changed() {
                self.error = None;
            }
            match (&self.error, &address) {
                (Some(error), _) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                (None, Ok(address)) => {
                    ui.weak(address.to_string());
                }
                (None, Err(error)) if !self.name.is_empty() => {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                }
                (None, Err(_)) => {
                    ui.weak(format!("{}/…{}", self.folder, self.kind.suffix()));
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel").clicked();
                let create = ui
                    .add_enabled(address.is_ok(), egui::Button::new("Create"))
                    .clicked();
                (cancel, create || enter && address.is_ok())
            })
            .inner
        });
        let (cancel, create) = response.inner;
        if create {
            match address.and_then(|address| self.create(state, address)) {
                Ok(()) => return false,
                Err(error) => {
                    tracing::error!(error = %format_args!("{error:#}"), "Could not create the file");
                    self.error = Some(format!("{error:#}"));
                }
            }
        }
        !cancel && !response.should_close()
    }

    fn create(&self, state: &mut EditorState, address: AssetPath) -> Result<()> {
        ensure!(
            state.mode() == EditorMode::Edit,
            "Stop Play before creating a file"
        );
        let root = state.assets.root().to_owned();
        let path = address.to_string();
        if let Some(owner) = self.owner {
            state.resolve(owner)?;
        }
        match self.kind {
            FileKind::Script => create_script(&root, &path, self.template)?,
            FileKind::Schedule => {
                let schedule = Schedule::new(vec![ScheduleEntry {
                    at: 8 * 60,
                    point: first_waypoint(state),
                    activity: String::new(),
                }])?;
                if !create_file(&root, Path::new(&path), schedule.to_ron()?.as_bytes())? {
                    bail!("{path} already exists");
                }
            }
        }
        if let Some(owner) = self.owner {
            assign(state, owner, self.kind, path)?;
        }
        state.asset_browser.reveal(address);
        Ok(())
    }
}

/// A file of the project that is already there is never replaced.
fn create_script(root: &Path, path: &str, template: Template) -> Result<()> {
    ensure!(!root.join(path).try_exists()?, "{path} already exists");
    // Compared without case: that is one file on Windows and macOS.
    ensure!(
        !template
            .standard()
            .iter()
            .any(|(file, _)| file.eq_ignore_ascii_case(path)),
        "{path} is the standard script this template uses; choose another name"
    );
    for (file, contents) in template.standard() {
        create_file(root, Path::new(file), contents.as_bytes())?;
    }
    if let Some(props) = template.props() {
        let stem = path.strip_suffix(".luau").context("a script path")?;
        let file = format!("{stem}.props.ron");
        create_file(root, Path::new(&file), props.as_bytes())?;
    }
    if !create_file(root, Path::new(path), template.source().as_bytes())? {
        bail!("{path} already exists");
    }
    Ok(())
}

fn first_waypoint(state: &EditorState) -> String {
    let mut names = Vec::new();
    state
        .scene()
        .visit_waypoints(|_, _, point, _| names.push(point.name.clone()));
    names.into_iter().min().unwrap_or_else(|| "home".into())
}

/// One Undo step. Undo leaves the file on the disk.
fn assign(state: &mut EditorState, owner: Uuid, kind: FileKind, path: String) -> Result<()> {
    let entity = state.resolve(owner)?;
    match kind {
        FileKind::Script => {
            state.begin_edit(owner, "ScriptComponent")?;
            state
                .scene_mut()
                .set_script(entity, ScriptComponent::new(path))?;
        }
        FileKind::Schedule => {
            let mut resident = (*state
                .scene()
                .component::<Resident>(entity)
                .context("the object is no longer a Resident")?)
            .clone();
            state.begin_edit(owner, "Resident")?;
            resident.schedule = path;
            state.scene_mut().set_resident(entity, resident)?;
        }
    }
    state.finish_edit()
}

#[cfg(test)]
mod tests;
