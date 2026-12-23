use std::{
    cell::OnceCell,
    collections::HashSet,
    fs::{self, DirEntry},
    io,
    path::{Component, Path, PathBuf},
};

use egui::{Align2, Color32, Rect, Sense, Ui, vec2};
use engine_assets::{
    AnimationClip, AssetError, AssetPath, AssetServer, GltfModel, GltfParts, Handle, gltf_parts,
};

use crate::{
    blueprint, dialogue,
    hierarchy::{HierarchyDrag, Row, tree_row},
    inspector,
    new_file::FileKind,
    picker::{Choice, Fits},
    prefab_editor,
};

// Two lines of a name fit in the bottom panel of a 1366x768 window.
const TILE: egui::Vec2 = vec2(92.0, 70.0);

pub(crate) enum AssetAction {
    Import(AssetPath),
    /// A scene or a prefab.
    OpenScene(AssetPath),
    OpenBlueprint(AssetPath),
    NewBlueprint,
    OpenDialogue(AssetPath),
    NewDialogue,
    OpenItem(AssetPath),
    NewItem,
    /// A script or a schedule in this folder.
    NewFile(FileKind, PathBuf),
    /// Hand a text file over to the program the system has for it.
    OpenFile(PathBuf),
    ShowInFolder(PathBuf),
}

/// A non-glTF Asset Browser row. glTF still uses the Hierarchy import
/// payload; asset reference fields accept either kind.
pub(crate) struct AssetDrag(pub(crate) AssetPath);

#[derive(Clone)]
struct ListedEntry {
    name: String,
    kind: EntryKind,
}

#[derive(Clone)]
enum EntryKind {
    Directory(PathBuf),
    File(AssetPath, AssetKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AssetKind {
    Scene,
    Prefab,
    Dialogue,
    Blueprint,
    Item,
    Schedule,
    Model,
    Script,
    Audio,
    Image,
    Data,
}

impl AssetKind {
    /// Scenes have no suffix of their own, so look at the start of the file.
    fn of(root: &Path, address: &AssetPath) -> Self {
        let path = address.to_string();
        if prefab_editor::is_prefab(address) {
            return Self::Prefab;
        }
        if dialogue::is_dialogue(address) {
            return Self::Dialogue;
        }
        if blueprint::is_blueprint(address) {
            return Self::Blueprint;
        }
        if inspector::items::is_item(address) {
            return Self::Item;
        }
        if path.ends_with(".schedule.ron") {
            return Self::Schedule;
        }
        let extension = Path::new(&path)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "glb" | "gltf" => Self::Model,
            "luau" => Self::Script,
            "wav" | "ogg" => Self::Audio,
            "png" | "jpg" | "jpeg" | "hdr" => Self::Image,
            _ if is_scene_file(&root.join(&path)) => Self::Scene,
            _ => Self::Data,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Scene => "Scene",
            Self::Prefab => "Prefab",
            Self::Dialogue => "Dialogue",
            Self::Blueprint => "Blueprint",
            Self::Item => "Item",
            Self::Schedule => "Schedule",
            Self::Model => "Model",
            Self::Script => "Script",
            Self::Audio => "Sound",
            Self::Image => "Image",
            Self::Data => "Data",
        }
    }

    /// The icon already tells the kind, so leave out the suffix that repeats it.
    fn short_name(self, name: &str) -> &str {
        let suffixes: &[&str] = match self {
            Self::Scene => &[".ron"],
            Self::Prefab => &[".prefab.ron"],
            Self::Dialogue => &[".dialogue.ron"],
            Self::Blueprint => &[".bp.ron"],
            Self::Item => &[".item.ron"],
            Self::Schedule => &[".schedule.ron"],
            Self::Model => &[".glb", ".gltf"],
            Self::Script => &[".luau"],
            Self::Audio | Self::Image | Self::Data => &[],
        };
        suffixes
            .iter()
            .find_map(|suffix| name.strip_suffix(suffix))
            .unwrap_or(name)
    }

    fn icon(self) -> (&'static str, Color32) {
        let (icon, [r, g, b]) = match self {
            Self::Scene => ("🎬", [236, 170, 96]),
            Self::Prefab => ("📦", [122, 178, 238]),
            Self::Dialogue => ("💬", [150, 206, 190]),
            Self::Blueprint => ("🔀", [176, 156, 236]),
            Self::Item => ("🎒", [226, 164, 120]),
            Self::Schedule => ("🕒", [206, 190, 140]),
            Self::Model => ("◻", [170, 176, 184]),
            Self::Script => ("📜", [140, 200, 120]),
            Self::Audio => ("🔊", [232, 128, 160]),
            Self::Image => ("🖼", [120, 196, 214]),
            Self::Data => ("📄", [150, 150, 150]),
        };
        (icon, Color32::from_rgb(r, g, b))
    }

    /// What a double-click does. A model or a sound has no editor.
    fn open(self, root: &Path, path: &AssetPath) -> Option<AssetAction> {
        match self {
            Self::Scene | Self::Prefab => Some(AssetAction::OpenScene(path.clone())),
            Self::Dialogue => Some(AssetAction::OpenDialogue(path.clone())),
            Self::Blueprint => Some(AssetAction::OpenBlueprint(path.clone())),
            Self::Item => Some(AssetAction::OpenItem(path.clone())),
            // The browser lists no other data than .ron, which is text.
            Self::Script | Self::Schedule | Self::Data => {
                Some(AssetAction::OpenFile(root.join(path.to_string())))
            }
            Self::Model | Self::Audio | Self::Image => None,
        }
    }
}

fn is_scene_file(path: &Path) -> bool {
    let mut start = [0; 512];
    let read = fs::File::open(path)
        .and_then(|mut file| io::Read::read(&mut file, &mut start))
        .unwrap_or(0);
    start[..read].windows(9).any(|text| text == b"entities:")
}

#[derive(Default)]
struct DirectoryListing {
    entries: Vec<ListedEntry>,
    skipped: Vec<(PathBuf, &'static str)>,
}

pub(crate) struct AssetBrowser {
    root: PathBuf,
    directory: PathBuf,
    listing: io::Result<DirectoryListing>,
    /// Every folder and file below the root, for the tree and the search.
    folders: Vec<PathBuf>,
    files: Vec<ListedEntry>,
    /// What is inside the models, once a list has asked for it.
    parts: OnceCell<Vec<GltfParts>>,
    expanded: HashSet<PathBuf>,
    filter: String,
    selected_folder: Option<PathBuf>,
    selected: Option<AssetPath>,
    selected_model: Option<Result<Option<Handle<GltfModel>>, String>>,
}

impl AssetBrowser {
    pub(crate) fn new(root: PathBuf) -> Self {
        let mut browser = Self {
            root,
            directory: PathBuf::new(),
            listing: Ok(DirectoryListing::default()),
            folders: Vec::new(),
            files: Vec::new(),
            parts: OnceCell::new(),
            expanded: HashSet::from([PathBuf::new()]),
            filter: String::new(),
            selected_folder: None,
            selected: None,
            selected_model: None,
        };
        browser.refresh();
        browser
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The asset that a file on the disk is, if it is one.
    pub(crate) fn address_of(&self, file: &Path) -> Option<AssetPath> {
        let relative = file.strip_prefix(&self.root).ok()?;
        to_asset_path(relative).filter(|_| file.is_file())
    }

    /// How to open an asset without looking it up in the list.
    pub(crate) fn opening(&self, address: &AssetPath) -> Option<AssetAction> {
        AssetKind::of(&self.root, address).open(&self.root, address)
    }

    /// Everything that a field takes, in the order of the names.
    pub(crate) fn fitting(&self, fits: Fits) -> Vec<Choice> {
        let mut choices: Vec<_> = fits
            .builtins()
            .iter()
            .map(|path| Choice {
                path: (*path).to_owned(),
                name: None,
                icon: AssetKind::Model.icon(),
            })
            .collect();
        if matches!(fits, Fits::Mesh | Fits::Material) {
            for parts in self.model_parts() {
                let parts = match fits {
                    Fits::Mesh => &parts.meshes,
                    _ => &parts.materials,
                };
                choices.extend(parts.iter().map(|(path, name)| Choice {
                    path: path.clone(),
                    name: name.clone(),
                    icon: AssetKind::Model.icon(),
                }));
            }
            return choices;
        }
        choices.extend(self.files.iter().filter_map(|entry| {
            let EntryKind::File(path, kind) = &entry.kind else {
                return None;
            };
            let path = path.to_string();
            let sky = path.to_ascii_lowercase().ends_with(".hdr");
            let accepted = match fits {
                Fits::Sky => *kind == AssetKind::Image && sky,
                Fits::Picture => *kind == AssetKind::Image && !sky,
                Fits::Sound => *kind == AssetKind::Audio,
                Fits::Script => *kind == AssetKind::Script,
                Fits::Schedule => *kind == AssetKind::Schedule,
                Fits::Prefab => *kind == AssetKind::Prefab,
                Fits::Any => true,
                Fits::Mesh | Fits::Material => false,
            };
            accepted.then(|| Choice {
                path,
                name: None,
                icon: kind.icon(),
            })
        }));
        choices
    }

    fn model_parts(&self) -> &[GltfParts] {
        self.parts.get_or_init(|| {
            let models = self.files.iter().filter_map(|entry| match &entry.kind {
                EntryKind::File(path, AssetKind::Model) => Some(path),
                _ => None,
            });
            models
                .filter_map(|path| match gltf_parts(&self.root, path) {
                    Ok(parts) => Some(parts),
                    Err(error) => {
                        tracing::warn!(%path, %error, "Could not list the parts of a model");
                        None
                    }
                })
                .collect()
        })
    }

    /// List a file that was just made and select it.
    pub(crate) fn reveal(&mut self, address: AssetPath) {
        let folder = Path::new(&address.to_string())
            .parent()
            .map_or_else(PathBuf::new, Path::to_owned);
        self.enter(folder);
        self.selected = Some(address);
    }

    /// Asset names can be long and folders deep, so this tab scrolls its
    /// folder tree and its contents separately.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        assets: &mut AssetServer,
        editable: bool,
    ) -> Option<AssetAction> {
        let mut action = None;
        let mut next_directory = None;
        ui.horizontal(|ui| {
            ui.menu_button("+ Create", |ui| action = create_menu(ui, &self.directory));
            ui.separator();
            next_directory = self.breadcrumbs(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("🔍 Search all assets")
                        .desired_width(220.0),
                );
            });
        });
        ui.separator();
        egui::Panel::left("asset-folders")
            .default_size(180.0)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        if let Some(folder) = self.folder_tree(ui, &mut action) {
                            next_directory = Some(folder);
                        }
                    });
            });
        egui::Panel::bottom("asset-details").show(ui, |ui| self.details(ui, assets));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    if let Some(chosen) = self.contents(ui, editable, &mut next_directory) {
                        action = Some(chosen);
                    }
                    let empty = ui.allocate_response(
                        ui.available_size().max(vec2(0.0, 12.0)),
                        Sense::click(),
                    );
                    if empty.clicked() {
                        self.selected = None;
                        self.selected_folder = None;
                    }
                    empty.context_menu(|ui| {
                        if let Some(chosen) = create_menu(ui, &self.directory) {
                            action = Some(chosen);
                        }
                        ui.separator();
                        if let Some(chosen) = show_in_folder(ui, &self.root.join(&self.directory)) {
                            action = Some(chosen);
                        }
                        if ui.button("Refresh").clicked() {
                            next_directory = Some(self.directory.clone());
                            ui.close();
                        }
                    });
                });
        });
        if let Some(directory) = next_directory {
            self.enter(directory);
        }
        action
    }

    fn enter(&mut self, directory: PathBuf) {
        for ancestor in directory.ancestors() {
            self.expanded.insert(ancestor.to_path_buf());
        }
        self.directory = directory;
        self.filter.clear();
        self.selected_folder = None;
        self.refresh();
    }

    fn breadcrumbs(&self, ui: &mut Ui) -> Option<PathBuf> {
        let mut next = None;
        let mut path = PathBuf::new();
        let root = self.root.file_name().map_or_else(
            || self.root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let root = ui
            .selectable_label(self.directory.as_os_str().is_empty(), root)
            .on_hover_text(self.root.display().to_string());
        if root.clicked() {
            next = Some(PathBuf::new());
        }
        for component in self.directory.components() {
            path.push(component);
            let (area, _) = ui.allocate_exact_size(vec2(6.0, 12.0), Sense::hover());
            let color = ui.visuals().weak_text_color();
            crate::hierarchy::paint_triangle(ui.painter(), area.center(), false, color);
            let name = component.as_os_str().to_string_lossy();
            if ui
                .selectable_label(path == self.directory, name.as_ref())
                .clicked()
            {
                next = Some(path.clone());
            }
        }
        next
    }

    fn folder_tree(&mut self, ui: &mut Ui, action: &mut Option<AssetAction>) -> Option<PathBuf> {
        let mut next = None;
        let root = self.root.file_name().map_or_else(
            || "assets".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        ui.spacing_mut().item_spacing.y = 0.0;
        for (index, folder) in self.folders.iter().enumerate() {
            let hidden = folder
                .ancestors()
                .skip(1)
                .any(|parent| !self.expanded.contains(parent));
            if hidden {
                continue;
            }
            // Folders are listed depth first, so a child directly follows.
            let has_children = self
                .folders
                .get(index + 1)
                .is_some_and(|next| next.starts_with(folder));
            let expanded = self.expanded.contains(folder);
            let name = folder
                .file_name()
                .map_or(root.as_str().into(), |name| name.to_string_lossy());
            let icon = if expanded && has_children {
                "📂"
            } else {
                "📁"
            };
            let (response, toggled) = ui
                .push_id(folder, |ui| {
                    tree_row(
                        ui,
                        &Row {
                            name: &name,
                            icon: (icon, FOLDER_COLOR),
                            depth: folder.components().count() as u32,
                            expanded: has_children.then_some(expanded),
                            selected: *folder == self.directory,
                            prefab: false,
                        },
                    )
                })
                .inner;
            if toggled {
                if !self.expanded.remove(folder) {
                    self.expanded.insert(folder.clone());
                }
            } else if response.clicked() {
                next = Some(folder.clone());
            }
            response.context_menu(|ui| {
                if let Some(chosen) = show_in_folder(ui, &self.root.join(folder)) {
                    *action = Some(chosen);
                }
            });
        }
        next
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        editable: bool,
        next_directory: &mut Option<PathBuf>,
    ) -> Option<AssetAction> {
        let filter = self.filter.trim().to_lowercase();
        let entries = if filter.is_empty() {
            match &self.listing {
                Ok(listing) => listing.entries.clone(),
                Err(error)
                    if self.directory.as_os_str().is_empty()
                        && error.kind() == io::ErrorKind::NotFound =>
                {
                    ui.weak("The assets folder does not exist.");
                    return None;
                }
                Err(error) => {
                    ui.label(format!("Could not list this folder: {error}"));
                    return None;
                }
            }
        } else {
            self.files
                .iter()
                .filter(|entry| entry.name.to_lowercase().contains(&filter))
                .cloned()
                .collect()
        };
        if entries.is_empty() {
            ui.weak(if filter.is_empty() {
                "This folder is empty."
            } else {
                "Nothing found."
            });
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            for entry in &entries {
                match &entry.kind {
                    EntryKind::Directory(folder) => {
                        let selected = self.selected_folder.as_ref() == Some(folder);
                        let response = tile(ui, &entry.name, ("📁", FOLDER_COLOR), selected);
                        if response.double_clicked() {
                            *next_directory = Some(folder.clone());
                        } else if response.clicked() {
                            self.selected_folder = Some(folder.clone());
                            self.selected = None;
                        }
                        response.context_menu(|ui| {
                            if ui.button("Open").clicked() {
                                *next_directory = Some(folder.clone());
                                ui.close();
                            }
                            if let Some(chosen) = show_in_folder(ui, &self.root.join(folder)) {
                                action = Some(chosen);
                            }
                        });
                    }
                    EntryKind::File(path, kind) => {
                        let selected = self.selected.as_ref() == Some(path);
                        let response =
                            tile(ui, kind.short_name(&entry.name), kind.icon(), selected)
                                .on_hover_text(format!("{}\n{path}", kind.label()));
                        if response.drag_started() {
                            if *kind == AssetKind::Model {
                                response.dnd_set_drag_payload(HierarchyDrag::Gltf(path.clone()));
                            } else {
                                response.dnd_set_drag_payload(AssetDrag(path.clone()));
                            }
                        }
                        if (response.clicked() || response.secondary_clicked())
                            && self.selected.as_ref() != Some(path)
                        {
                            self.selected = Some(path.clone());
                            self.selected_folder = None;
                            self.selected_model = None;
                        }
                        if response.double_clicked() {
                            action = kind.open(&self.root, path);
                        }
                        response.context_menu(|ui| {
                            if let Some(open) = kind.open(&self.root, path)
                                && ui.button("Open").clicked()
                            {
                                action = Some(open);
                                ui.close();
                            }
                            if *kind == AssetKind::Model
                                && ui
                                    .add_enabled(editable, egui::Button::new("Add to Scene"))
                                    .clicked()
                            {
                                action = Some(AssetAction::Import(path.clone()));
                                ui.close();
                            }
                            if ui.button("Copy Path").clicked() {
                                ui.ctx().copy_text(path.to_string());
                                ui.close();
                            }
                            let file = self.root.join(path.to_string());
                            if let Some(chosen) = show_in_folder(ui, &file) {
                                action = Some(chosen);
                            }
                        });
                    }
                }
            }
        });
        action
    }

    /// One line about the selection: its path, kind and animation clips.
    fn details(&mut self, ui: &mut Ui, assets: &mut AssetServer) {
        let Some(path) = self.selected.clone() else {
            ui.weak(match &self.selected_folder {
                Some(_) => "Double-click to open the folder.",
                None => "Double-click opens an asset. Right-click a file for more.",
            });
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(path.to_string());
            // Known since the last refresh; do not reopen the file every frame.
            let kind = self.files.iter().find_map(|entry| match &entry.kind {
                EntryKind::File(file, kind) if *file == path => Some(kind.label()),
                _ => None,
            });
            ui.weak(kind.unwrap_or_default());
            match self.selected_clips(assets) {
                Some(Ok(clips)) => {
                    for clip in clips {
                        ui.weak(format!("🎞 {} ({:.2} s)", clip.name(), clip.duration()));
                    }
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                None => {}
            }
        });
    }

    /// Loading a selected asset is a single operation; do not retry an
    /// invalid file on every UI frame. Selecting another file or Refresh
    /// discards the previous result.
    fn selected_clips<'a>(
        &'a mut self,
        assets: &'a mut AssetServer,
    ) -> Option<Result<&'a [AnimationClip], &'a str>> {
        let path = self.selected.as_ref().filter(|path| is_gltf(path))?;
        let handle =
            self.selected_model
                .get_or_insert_with(|| match assets.load_gltf_model(path) {
                    Ok(handle) => Ok(Some(handle)),
                    // Valid static documents do not allocate a model animation asset.
                    Err(AssetError::MissingGltfSubAsset(_)) => Ok(None),
                    Err(error) => Err(error.to_string()),
                });
        Some(match handle {
            Ok(None) => Ok(&[]),
            Ok(Some(handle)) => assets
                .gltf_model(*handle)
                .map(GltfModel::clips)
                .ok_or("Selected glTF model is no longer available."),
            Err(error) => Err(error.as_str()),
        })
    }

    pub(crate) fn clear_model_selection_cache(&mut self) {
        self.selected_model = None;
    }

    pub(crate) fn refresh(&mut self) {
        self.clear_model_selection_cache();
        self.parts = OnceCell::new();
        self.folders = vec![PathBuf::new()];
        self.files.clear();
        let mut pending = Vec::new();
        let mut next = Some(PathBuf::new());
        while let Some(folder) = next.take().or_else(|| pending.pop()) {
            // An unreadable subfolder is reported when it is opened.
            let entries = list_directory(&self.root, &folder)
                .map(|listing| listing.entries)
                .unwrap_or_default();
            if !folder.as_os_str().is_empty() {
                self.folders.push(folder);
            }
            for entry in entries.into_iter().rev() {
                match entry.kind {
                    EntryKind::Directory(folder) => pending.push(folder),
                    EntryKind::File(..) => self.files.push(entry),
                }
            }
        }
        self.files
            .sort_by_cached_key(|entry| entry.name.to_lowercase());
        while !self.folders.contains(&self.directory) && self.directory.pop() {}
        self.listing = list_directory(&self.root, &self.directory);
        if let Ok(listing) = &self.listing {
            for (path, reason) in &listing.skipped {
                tracing::warn!(path = %path.display(), %reason, "Skipped asset browser entry");
            }
        }
    }
}

const FOLDER_COLOR: Color32 = Color32::from_rgb(222, 190, 116);

fn show_in_folder(ui: &mut Ui, path: &Path) -> Option<AssetAction> {
    let clicked = ui.button("Show in Folder").clicked();
    clicked.then(|| {
        ui.close();
        AssetAction::ShowInFolder(path.to_owned())
    })
}

fn create_menu(ui: &mut Ui, folder: &Path) -> Option<AssetAction> {
    let mut action = None;
    for (label, create) in [
        ("Dialogue", AssetAction::NewDialogue),
        ("Blueprint", AssetAction::NewBlueprint),
        ("Item", AssetAction::NewItem),
        (
            "Script",
            AssetAction::NewFile(FileKind::Script, folder.to_owned()),
        ),
        (
            "Schedule",
            AssetAction::NewFile(FileKind::Schedule, folder.to_owned()),
        ),
    ] {
        if ui.button(label).clicked() {
            action = Some(create);
            ui.close();
        }
    }
    action
}

fn tile(ui: &mut Ui, name: &str, icon: (&str, Color32), selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(TILE, Sense::click_and_drag());
    let visuals = ui.visuals();
    let fill = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let color = if selected {
        visuals.selection.stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, fill);
    painter.text(
        rect.center_top() + vec2(0.0, 20.0),
        Align2::CENTER_CENTER,
        icon.0,
        egui::FontId::proportional(28.0),
        icon.1,
    );
    let mut job = egui::text::LayoutJob::simple(
        name.to_owned(),
        egui::TextStyle::Small.resolve(ui.style()),
        color,
        TILE.x - 8.0,
    );
    job.halign = egui::Align::Center;
    job.wrap.max_rows = 2;
    // Break after "_" or "." where possible, not inside a word.
    job.wrap.break_anywhere = false;
    let text = Rect::from_min_max(rect.left_top() + vec2(4.0, 39.0), rect.max);
    painter.galley(text.center_top(), painter.layout_job(job), color);
    response
}

fn is_gltf(path: &AssetPath) -> bool {
    let text = path.to_string();
    Path::new(&text)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf") || ext.eq_ignore_ascii_case("glb"))
}

/// Read one directory without UI or cached state. Directories sort before
/// files; names sort case-insensitively with a case-sensitive tie breaker.
fn list_directory(root: &Path, directory: &Path) -> io::Result<DirectoryListing> {
    let mut listing = DirectoryListing::default();
    for entry in fs::read_dir(root.join(directory))? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some(name) = filename.to_str() else {
            listing.skipped.push((entry.path(), "name is not UTF-8"));
            continue;
        };
        if is_hidden(&entry, name)? {
            continue;
        }
        let file_type = entry.file_type()?;
        if !file_type.is_dir() && !(file_type.is_file() && supported_extension(Path::new(name))) {
            continue;
        }

        let relative = directory.join(name);
        let Some(path) = to_asset_path(&relative) else {
            listing
                .skipped
                .push((entry.path(), "name cannot be represented as an AssetPath"));
            continue;
        };
        let kind = if file_type.is_dir() {
            EntryKind::Directory(relative)
        } else {
            let kind = AssetKind::of(root, &path);
            EntryKind::File(path, kind)
        };
        listing.entries.push(ListedEntry {
            name: name.to_owned(),
            kind,
        });
    }
    listing.entries.sort_by_cached_key(|entry| {
        (
            matches!(entry.kind, EntryKind::File(..)),
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(listing)
}

fn supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            [
                "ron", "luau", "glb", "gltf", "hdr", "ogg", "wav", "png", "jpg", "jpeg",
            ]
            .iter()
            .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
}

fn is_hidden(entry: &DirEntry, name: &str) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        Ok(name.starts_with('.')
            || (entry.metadata()?.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0))
    }
    #[cfg(not(windows))]
    {
        let _ = entry;
        Ok(name.starts_with('.'))
    }
}

fn to_asset_path(relative: &Path) -> Option<AssetPath> {
    let mut path = String::new();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return None;
        };
        let component = component.to_str()?;
        // On platforms that allow these characters in filenames, they still
        // cannot be encoded unambiguously as AssetPath components.
        if component.contains(['#', '\\']) {
            return None;
        }
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(component);
    }
    path.parse().ok()
}

#[cfg(test)]
#[path = "../../engine_assets/tests/support/skinned_arm.rs"]
pub(crate) mod skinned_arm_fixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_enters_a_folder_and_opens_a_scene() -> anyhow::Result<()> {
        use anyhow::Context;

        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("scenes/old"))?;
        fs::write(
            root.path().join("scenes/town.ron"),
            "(version: 1, entities: [])",
        )?;
        fs::write(
            root.path().join("scenes/notes.ron"),
            "(text: \"not a scene\")",
        )?;
        let mut browser = AssetBrowser::new(root.path().to_owned());
        let mut assets = AssetServer::with_root(root.path())?;
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |browser: &mut AssetBrowser, label: &str, events: Vec<_>| {
            // Idle frames separate one double-click from the next.
            time += if events.is_empty() { 1.0 } else { 0.01 };
            let mut action = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 400.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(chosen) = browser.show(ui, &mut assets, true) {
                        action = Some(chosen);
                    }
                },
            );
            output.textures_delta.clear();
            // The folder tree on the left repeats the names of the folders.
            let label = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .max_by(|a, b| a.x.total_cmp(&b.x));
            (action, label)
        };
        let mut double_click = |browser: &mut AssetBrowser, label: &str| {
            frame(browser, label, vec![]);
            let (_, pos) = frame(browser, label, vec![]);
            let pos = pos.with_context(|| format!("{label} is listed"))?;
            let mut opened = None;
            for pressed in [true, false, true, false] {
                let button = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                let events = vec![egui::Event::PointerMoved(pos), button];
                opened = frame(browser, label, events).0.or(opened);
            }
            anyhow::Ok(opened)
        };
        assert!(double_click(&mut browser, "scenes")?.is_none());
        assert_eq!(browser.directory, Path::new("scenes"));
        assert!(matches!(
            double_click(&mut browser, "town")?,
            Some(AssetAction::OpenScene(path)) if path.to_string() == "scenes/town.ron"
        ));
        // Text that has no editor here goes to the program of the system.
        assert!(matches!(
            double_click(&mut browser, "notes.ron")?,
            Some(AssetAction::OpenFile(path)) if path == root.path().join("scenes/notes.ron")
        ));
        Ok(())
    }

    #[test]
    fn refresh_retries_an_invalid_selected_model_and_lists_its_clips() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("arm.glb");
        fs::write(&file, b"not a glTF")?;
        let mut browser = AssetBrowser::new(root.path().to_owned());
        let mut assets = AssetServer::with_root(root.path())?;
        browser.selected = Some("arm.glb".parse()?);
        assert!(
            browser
                .selected_clips(&mut assets)
                .is_some_and(|r| r.is_err())
        );
        fs::write(file, skinned_arm_fixture::skinned_arm_glb())?;
        // A bad file should not be retried on every egui frame.
        assert!(
            browser
                .selected_clips(&mut assets)
                .is_some_and(|r| r.is_err())
        );
        browser.refresh();
        let clips = browser
            .selected_clips(&mut assets)
            .ok_or_else(|| anyhow::anyhow!("selected glTF"))?
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        assert!(clips.iter().any(|clip| clip.name() == "idle"));
        assert!(
            clips
                .iter()
                .any(|clip| clip.name() == "bend" && clip.duration() == 1.0)
        );
        Ok(())
    }

    #[test]
    fn static_gltf_is_listed_without_an_animation_error() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let mut browser = AssetBrowser::new(root.clone());
        let mut assets = AssetServer::with_root(&root)?;
        browser.selected = Some("models/test_assembly.glb".parse()?);
        assert!(matches!(browser.selected_clips(&mut assets), Some(Ok([]))));
        Ok(())
    }

    #[test]
    fn listing_sorts_folders_then_supported_visible_files_and_produces_relative_paths()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        for path in ["z-folder", "Alpha", ".hidden-folder"] {
            fs::create_dir(root.path().join(path))?;
        }
        for path in [
            "b.LUAU",
            "C.glb",
            "a.ron",
            "z.hdr",
            "D.gltf",
            "readme.txt",
            "Hidden.ron.bak",
            "mover.bp.ron",
            ".hidden.ron",
            "Alpha/Nested.GLTF",
            "asset#label.glb",
        ] {
            fs::write(root.path().join(path), "")?;
        }

        let listing = list_directory(root.path(), Path::new(""))?;
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            [
                "Alpha",
                "z-folder",
                "a.ron",
                "b.LUAU",
                "C.glb",
                "D.gltf",
                "mover.bp.ron",
                "z.hdr"
            ]
        );
        assert_eq!(listing.skipped.len(), 1);

        let nested = list_directory(root.path(), Path::new("Alpha"))?;
        let paths: Vec<_> = nested
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::File(path, _) => Some(path.to_string()),
                EntryKind::Directory(_) => None,
            })
            .collect();
        assert_eq!(paths, ["Alpha/Nested.GLTF"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_listed() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape"))?;
        let listing = list_directory(root.path(), Path::new(""))?;
        assert!(listing.entries.is_empty());
        assert!(listing.skipped.is_empty());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_entries_are_not_listed() -> anyhow::Result<()> {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let root = tempfile::tempdir()?;
        fs::write(root.path().join(OsStr::from_bytes(b"invalid-\xff.ron")), "")?;
        let listing = list_directory(root.path(), Path::new(""))?;
        assert!(listing.entries.is_empty());
        assert_eq!(listing.skipped.len(), 1);
        assert_eq!(listing.skipped[0].1, "name is not UTF-8");
        Ok(())
    }

    #[test]
    fn missing_root_is_distinguished_from_an_empty_folder() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        assert!(
            list_directory(root.path(), Path::new(""))?
                .entries
                .is_empty()
        );
        assert!(matches!(
            list_directory(&root.path().join("missing"), Path::new("")),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ));
        Ok(())
    }
}
