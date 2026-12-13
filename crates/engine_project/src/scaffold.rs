use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::{
    Project, ProjectError,
    project::{
        MANIFEST, Manifest, STARTER_SCENE, VERSION, default_assets, derive_id, io_error,
        system_dirs, validate_id, validate_name,
    },
};

const STARTER_ASSETS: &[(&str, &[u8])] = &[
    (STARTER_SCENE, include_bytes!("starter_scene.ron")),
    ("ui.ron", include_bytes!("../../../ui.ron")),
    (
        "facts.ron",
        b"(version: 1, facts: {}, speaker: {}, journal: {})\n",
    ),
    (
        "fonts/NotoSans-GameUI.ttf",
        include_bytes!("../../../fonts/NotoSans-GameUI.ttf"),
    ),
    (
        "fonts/NotoSansMath-GameUI.ttf",
        include_bytes!("../../../fonts/NotoSansMath-GameUI.ttf"),
    ),
    ("fonts/OFL.txt", include_bytes!("../../../fonts/OFL.txt")),
    (
        "fonts/README.md",
        include_bytes!("../../../fonts/README.md"),
    ),
    (".gitignore", b"*.recovered.ron\n"),
    (".gitattributes", include_bytes!("../../../.gitattributes")),
];
const DIRECTORIES: &[&str] = &[
    "assets",
    "assets/scenes",
    "fonts",
    "locales",
    "locales/en",
    "locales/ru",
];

impl Project {
    /// Create a self-contained game folder without replacing any existing file.
    pub fn create(
        dir: impl AsRef<Path>,
        name: &str,
        id: Option<&str>,
    ) -> Result<Self, ProjectError> {
        let name = name.trim();
        validate_name(name)?;
        let id = match id {
            Some(id) => {
                validate_id(id)?;
                id.to_owned()
            }
            None => derive_id(name)?,
        };
        system_dirs(&id)?;
        let manifest = ron::ser::to_string_pretty(
            &Manifest {
                version: VERSION,
                id,
                name: name.to_owned(),
                start_scene: STARTER_SCENE.to_owned(),
                asset_root: default_assets(),
                languages: vec!["en".to_owned(), "ru".to_owned()],
                default_language: "en".to_owned(),
                actions: Default::default(),
                dialogue_rules: None,
                clock: Default::default(),
                equipment_slots: Vec::new(),
            },
            ron::ser::PrettyConfig::default(),
        )? + "\n";

        // A Fluent string literal keeps project names containing quotes or
        // braces out of the FTL grammar. Project names cannot contain controls.
        let title = format!(
            "game-title = {{ \"{}\" }}\n",
            name.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let english = format!(
            "{title}project-welcome = Welcome!\ninteraction-use = Use\n\
             interaction-use-hint = Use the selected object\n"
        );
        let russian = format!(
            "{title}project-welcome = Добро пожаловать!\ninteraction-use = Использовать\n\
             interaction-use-hint = Использовать выбранный объект\n"
        );
        let locales = [
            ("locales/en/main.ftl", english.as_bytes()),
            ("locales/ru/main.ftl", russian.as_bytes()),
        ];
        let files = STARTER_ASSETS.iter().chain(&locales).copied();

        let root = std::path::absolute(dir.as_ref())
            .map_err(|source| io_error("resolve new project directory", dir.as_ref(), source))?;
        // Inspect every directory and destination before attempting any write.
        // This blocks dangling symbolic links as well as ordinary files.
        ensure_scaffold_directory(&root)?;
        for path in DIRECTORIES {
            ensure_scaffold_directory(&root.join(path))?;
        }
        for path in std::iter::once(MANIFEST).chain(files.clone().map(|(path, _)| path)) {
            let path = root.join(path);
            if metadata(&path)?.is_some() {
                return Err(ProjectError::ExistingProjectFile(path));
            }
        }

        let mut created = Creation::default();
        created.mkdir(&root)?;
        for path in DIRECTORIES {
            created.mkdir(&root.join(path))?;
        }
        for (path, bytes) in files {
            created.write(&root.join(path), bytes)?;
        }
        // Write the manifest last so an incomplete scaffold cannot be
        // mistaken for a usable project.
        created.write(&root.join(MANIFEST), manifest.as_bytes())?;
        let project = Self::open(&root)?;
        created.committed = true;
        Ok(project)
    }
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, ProjectError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_error("inspect project path", path, source)),
    }
}

fn ensure_scaffold_directory(path: &Path) -> Result<bool, ProjectError> {
    match metadata(path)? {
        // Windows junctions are reparse points, not ordinary directories;
        // refuse them too rather than creating any files through an alias.
        Some(metadata) if metadata.is_dir() && !is_link_directory(&metadata) => Ok(true),
        Some(_) => Err(ProjectError::ExpectedDirectory(path.to_owned())),
        None => Ok(false),
    }
}

#[cfg(windows)]
fn is_link_directory(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link_directory(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[derive(Default)]
struct Creation {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    committed: bool,
}

impl Creation {
    fn mkdir(&mut self, path: &Path) -> Result<(), ProjectError> {
        if ensure_scaffold_directory(path)? {
            return Ok(());
        }
        if let Some(parent) = path.parent()
            && !parent.is_dir()
        {
            self.mkdir(parent)?;
        }
        fs::create_dir(path).map_err(|source| io_error("create directory", path, source))?;
        self.directories.push(path.to_owned());
        Ok(())
    }

    fn write(&mut self, path: &Path, bytes: &[u8]) -> Result<(), ProjectError> {
        let mut file = File::create_new(path).map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                ProjectError::ExistingProjectFile(path.to_owned())
            } else {
                io_error("create project file", path, source)
            }
        })?;
        self.files.push(path.to_owned());
        file.write_all(bytes)
            .map_err(|source| io_error("write project file", path, source))
    }
}

impl Drop for Creation {
    fn drop(&mut self) {
        if !self.committed {
            for path in self.files.iter().rev() {
                let _ = fs::remove_file(path);
            }
            for path in self.directories.iter().rev() {
                // Never remove a pre-existing directory or other people's
                // files, even if creating a scaffold races another writer.
                let _ = fs::remove_dir(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_conflict_rolls_back_only_our_writes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let existing = root.join("existing.txt");
        fs::write(&existing, "unrelated")?;
        {
            let mut created = Creation::default();
            created.mkdir(&root.join("assets/scenes"))?;
            created.write(&root.join("assets/scenes/main.ron"), b"ours")?;
            // Simulate a file being added after the preflight, but before
            // publishing the manifest. File::create_new must not replace it.
            let conflict = root.join(MANIFEST);
            fs::write(&conflict, "another writer")?;
            assert!(matches!(
                created.write(&conflict, b"ours"),
                Err(ProjectError::ExistingProjectFile(path)) if path == conflict
            ));
        }
        assert_eq!(fs::read_to_string(root.join(MANIFEST))?, "another writer");
        assert_eq!(fs::read_to_string(existing)?, "unrelated");
        assert!(!root.join("assets").exists());
        Ok(())
    }
}
