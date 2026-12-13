use std::{
    fs::{self, DirEntry},
    io,
    path::{Component, Path, PathBuf},
};

use engine_assets::{AnimationClip, AssetError, AssetPath, AssetServer, GltfModel, Handle};

use crate::{blueprint, dialogue, hierarchy::HierarchyDrag};

pub(crate) enum AssetAction {
    Import(AssetPath),
    OpenPrefab(AssetPath),
    OpenBlueprint(AssetPath),
    NewBlueprint,
    OpenDialogue(AssetPath),
    NewDialogue,
    OpenItem(AssetPath),
    NewItem,
}

/// A non-glTF Asset Browser row. glTF still uses the Hierarchy import
/// payload; asset reference fields accept either kind.
pub(crate) struct AssetDrag(pub(crate) AssetPath);

struct ListedEntry {
    name: String,
    kind: EntryKind,
}

enum EntryKind {
    Directory(PathBuf),
    File(AssetPath),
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
    selected: Option<AssetPath>,
    selected_model: Option<Result<Option<Handle<GltfModel>>, String>>,
}

impl AssetBrowser {
    pub(crate) fn new(root: PathBuf) -> Self {
        let mut browser = Self {
            root,
            directory: PathBuf::new(),
            listing: Ok(DirectoryListing::default()),
            selected: None,
            selected_model: None,
        };
        browser.refresh();
        browser
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn selected(&self) -> Option<&AssetPath> {
        self.selected.as_ref()
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        assets: &mut AssetServer,
    ) -> Option<AssetAction> {
        ui.heading("Asset Browser");
        ui.label(self.root.display().to_string());
        let mut next_directory = None;

        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                next_directory = Some(self.directory.clone());
            }
            if let Some(parent) = self.directory.parent()
                && ui.button("Up").clicked()
            {
                next_directory = Some(parent.to_path_buf());
            }
            if !self.directory.as_os_str().is_empty() {
                ui.label(self.directory.display().to_string());
            }
        });

        match &self.listing {
            Ok(listing) if listing.entries.is_empty() => {
                ui.weak("No supported assets in this folder.");
            }
            Ok(listing) => {
                for entry in &listing.entries {
                    match &entry.kind {
                        EntryKind::Directory(relative) => {
                            if ui.button(format!("Folder: {}", entry.name)).clicked() {
                                next_directory = Some(relative.clone());
                            }
                        }
                        EntryKind::File(path) => {
                            let row = egui::Button::selectable(
                                self.selected.as_ref() == Some(path),
                                &entry.name,
                            )
                            .sense(egui::Sense::click_and_drag());
                            let response = ui.add(row).on_hover_text(path.to_string());
                            if response.drag_started() {
                                if is_gltf(path) {
                                    response
                                        .dnd_set_drag_payload(HierarchyDrag::Gltf(path.clone()));
                                } else {
                                    response.dnd_set_drag_payload(AssetDrag(path.clone()));
                                }
                            }
                            if response.clicked() && self.selected.as_ref() != Some(path) {
                                self.selected = Some(path.clone());
                                self.selected_model = None;
                            }
                        }
                    }
                }
            }
            Err(error)
                if self.directory.as_os_str().is_empty()
                    && error.kind() == io::ErrorKind::NotFound =>
            {
                ui.weak("The assets folder does not exist.");
            }
            Err(error) => {
                ui.label(format!("Could not list this folder: {error}"));
            }
        }
        if let Some(directory) = next_directory {
            self.directory = directory;
            self.refresh();
        }
        if let Some(path) = self.selected() {
            ui.separator();
            ui.weak(format!("Selected: {path}"));
        }
        if let Some(path) = self
            .selected()
            .filter(|path| crate::prefab_editor::is_prefab(path))
            && ui.button("Open Prefab").clicked()
        {
            return Some(AssetAction::OpenPrefab(path.clone()));
        }
        if let Some(clips) = self.selected_clips(assets) {
            match clips {
                Ok([]) => {
                    ui.weak("No animation clips.");
                }
                Ok(clips) => {
                    ui.strong("Animation clips");
                    for clip in clips {
                        ui.label(format!("{} ({:.2} s)", clip.name(), clip.duration()));
                    }
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
        }
        let selection = self.selected().filter(|path| is_gltf(path));
        if ui
            .add_enabled(selection.is_some(), egui::Button::new("Import into Scene"))
            .on_disabled_hover_text("Select a .glb or .gltf file.")
            .clicked()
        {
            return selection.cloned().map(AssetAction::Import);
        }
        let selection = self.selected().filter(|path| blueprint::is_blueprint(path));
        if ui
            .add_enabled(selection.is_some(), egui::Button::new("Open Blueprint"))
            .on_disabled_hover_text("Select a .bp.ron file.")
            .clicked()
        {
            return selection.cloned().map(AssetAction::OpenBlueprint);
        }
        if ui.button("New Blueprint").clicked() {
            return Some(AssetAction::NewBlueprint);
        }
        let selection = self.selected().filter(|path| dialogue::is_dialogue(path));
        if ui
            .add_enabled(selection.is_some(), egui::Button::new("Open Dialogue"))
            .on_disabled_hover_text("Select a .dialogue.ron file.")
            .clicked()
        {
            return selection.cloned().map(AssetAction::OpenDialogue);
        }
        if ui.button("New Dialogue").clicked() {
            return Some(AssetAction::NewDialogue);
        }
        let item = self
            .selected()
            .filter(|address| crate::inspector::items::is_item(address));
        if ui
            .add_enabled(item.is_some(), egui::Button::new("Inspect Item"))
            .on_disabled_hover_text("Select an items/*.item.ron file.")
            .clicked()
        {
            return item.cloned().map(AssetAction::OpenItem);
        }
        if ui.button("New Item").clicked() {
            return Some(AssetAction::NewItem);
        }
        None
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
        self.listing = list_directory(&self.root, &self.directory);
        if let Ok(listing) = &self.listing {
            for (path, reason) in &listing.skipped {
                tracing::warn!(path = %path.display(), %reason, "Skipped asset browser entry");
            }
        }
    }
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
            EntryKind::File(path)
        };
        listing.entries.push(ListedEntry {
            name: name.to_owned(),
            kind,
        });
    }
    listing.entries.sort_by_cached_key(|entry| {
        (
            matches!(entry.kind, EntryKind::File(_)),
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
                EntryKind::File(path) => Some(path.to_string()),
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
