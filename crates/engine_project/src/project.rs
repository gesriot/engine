use std::{
    collections::HashSet,
    env, fs, io,
    path::{Path, PathBuf},
};

use directories::ProjectDirs;
use engine_assets::AssetPath;
use engine_core::{ActionMap, ActionMapError};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use unic_langid::LanguageIdentifier;

use crate::{ClockConfig, actions::ManifestActions, clock::ClockManifest};

pub(crate) const VERSION: u32 = 1;
pub(crate) const MANIFEST: &str = "project.ron";
pub(crate) const STARTER_SCENE: &str = "assets/scenes/main.ron";

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("could not {operation} {}", dunce::simplified(.path).display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid project manifest {}", dunce::simplified(.path).display())]
    InvalidManifest {
        path: PathBuf,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("invalid recent projects file {}", dunce::simplified(.path).display())]
    InvalidRecentProjects {
        path: PathBuf,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("could not encode project manifest")]
    EncodeManifest(#[from] ron::Error),
    #[error("unsupported project manifest version {version} in {}; expected {VERSION}", dunce::simplified(.path).display())]
    Version { version: u32, path: PathBuf },
    #[error("invalid project name: expected non-empty text without control characters")]
    Name,
    #[error(
        "invalid project ID {0:?}: expected lowercase ASCII letters or digits separated by hyphens, up to 64 bytes"
    )]
    Id(String),
    #[error(
        "could not derive a project ID from the name; specify --id using lowercase ASCII letters, digits, or hyphens"
    )]
    MissingId,
    #[error("invalid language tag {0:?} in project manifest")]
    InvalidLanguage(String),
    #[error("duplicate language {0:?} in project manifest")]
    DuplicateLanguage(String),
    #[error("default_language {0:?} is not in the project languages list")]
    MissingDefaultLanguage(String),
    #[error("unknown key {key:?} for input action {action:?}")]
    ActionKey { action: String, key: String },
    #[error(transparent)]
    ActionMap(#[from] ActionMapError),
    #[error("could not determine the system user-data directory for project {0:?}")]
    UserDirectory(String),
    #[error("could not determine the engine settings directory")]
    EngineConfigDirectory,
    #[error("no development checkout found for executable {}", dunce::simplified(.0).display())]
    NoDevelopmentCheckout(PathBuf),
    #[error("invalid relative project path: {0}")]
    InvalidPath(PathBuf),
    #[error("path {} resolves outside {}", dunce::simplified(.path).display(), dunce::simplified(.root).display())]
    OutsideRoot { path: PathBuf, root: PathBuf },
    #[error("expected a directory at {}", dunce::simplified(.0).display())]
    ExpectedDirectory(PathBuf),
    #[error("expected a regular file at {}", dunce::simplified(.0).display())]
    ExpectedFile(PathBuf),
    #[error("invalid dialogue_rules path {0:?}: expected a relative .luau asset path")]
    DialogueRulesPath(String),
    #[error(
        "invalid equipment slot {0:?}; expected 1–64 ASCII letters, digits, underscores or hyphens"
    )]
    EquipmentSlot(String),
    #[error("duplicate equipment slot {0:?} in project manifest")]
    DuplicateEquipmentSlot(String),
    #[error("project clock day must be at least one")]
    ClockDay,
    #[error("invalid project clock time {0:?}; expected HH:MM (00:00–23:59)")]
    ClockTime(String),
    #[error("project clock scale must be finite and nonnegative")]
    ClockScale,
    #[error("expected a .ron scene path, got {0}")]
    SceneExtension(PathBuf),
    #[error("cannot create project over existing file or link {}", dunce::simplified(.0).display())]
    ExistingProjectFile(PathBuf),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) version: u32,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) start_scene: String,
    #[serde(default = "default_assets")]
    pub(crate) asset_root: String,
    pub(crate) languages: Vec<String>,
    pub(crate) default_language: String,
    #[serde(default)]
    pub(crate) actions: ManifestActions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dialogue_rules: Option<String>,
    #[serde(default, skip_serializing_if = "ClockManifest::is_default")]
    pub(crate) clock: ClockManifest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) equipment_slots: Vec<String>,
}

pub(crate) fn default_assets() -> String {
    "assets".to_owned()
}

/// A validated project, independent of the process working directory after opening.
#[derive(Debug)]
pub struct Project {
    id: String,
    name: String,
    root: PathBuf,
    assets_root: PathBuf,
    startup_scene_path: PathBuf,
    startup_scene: AssetPath,
    data_dir: PathBuf,
    config_dir: PathBuf,
    languages: Vec<LanguageIdentifier>,
    default_language: LanguageIdentifier,
    actions: ActionMap,
    dialogue_rules: Option<AssetPath>,
    clock: ClockConfig,
    equipment_slots: Vec<String>,
}

impl Project {
    /// Open a project directory or its `project.ron` manifest.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ProjectError> {
        let path = path.as_ref();
        let dir = if path.file_name() == Some(MANIFEST.as_ref()) && !path.is_dir() {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
        } else {
            path
        };
        let root = fs::canonicalize(dir)
            .map_err(|source| io_error("open project directory", dir, source))?;
        require_directory(&root)?;
        let manifest_path = canonical_inside(&root.join(MANIFEST), &root)?;
        require_file(&manifest_path)?;
        let bytes = fs::read(&manifest_path)
            .map_err(|source| io_error("read project manifest", &manifest_path, source))?;
        let manifest: Manifest =
            ron::de::from_bytes(&bytes).map_err(|source| ProjectError::InvalidManifest {
                path: manifest_path.clone(),
                source: Box::new(source),
            })?;
        if manifest.version != VERSION {
            return Err(ProjectError::Version {
                version: manifest.version,
                path: manifest_path,
            });
        }
        validate_id(&manifest.id)?;
        validate_name(&manifest.name)?;
        let (languages, default_language) = language_settings(&manifest)?;
        let actions = manifest.actions.compile()?;
        let clock = manifest.clock.compile()?;
        validate_equipment_slots(&manifest.equipment_slots)?;
        let dialogue_rules = manifest
            .dialogue_rules
            .as_deref()
            .map(dialogue_rules_path)
            .transpose()?;
        let dirs = system_dirs(&manifest.id)?;
        let relative_assets = manifest.asset_root.trim_end_matches(['/', '\\']);
        let asset_path = if relative_assets == "." {
            root.clone()
        } else {
            root.join(relative_path(Path::new(relative_assets))?)
        };
        let assets_root = canonical_inside(&asset_path, &root)?;
        require_directory(&assets_root)?;
        let startup_scene_path =
            resolve_scene(&root, &assets_root, Path::new(&manifest.start_scene))?;
        let asset_address = startup_scene_path
            .strip_prefix(&assets_root)
            .map_err(|_| ProjectError::InvalidPath(startup_scene_path.clone()))?;
        // Canonicalization can reveal a symlink target whose file name cannot
        // be expressed as an AssetPath, such as a basename containing '#'.
        let normalized_address = relative_path(asset_address)?;
        if normalized_address != asset_address {
            return Err(ProjectError::InvalidPath(startup_scene_path));
        }
        let startup_scene = normalized_address
            .to_str()
            .and_then(|path| path.parse().ok())
            .ok_or_else(|| ProjectError::InvalidPath(startup_scene_path.clone()))?;
        Ok(Self {
            id: manifest.id,
            name: manifest.name,
            root,
            assets_root,
            startup_scene_path,
            startup_scene,
            data_dir: dirs.data_dir().to_owned(),
            config_dir: dirs.config_dir().to_owned(),
            languages,
            default_language,
            actions,
            dialogue_rules,
            clock,
            equipment_slots: manifest.equipment_slots,
        })
    }

    /// Open the repository demo from an executable in the development checkout's `target/`.
    pub fn open_demo() -> Result<Self, ProjectError> {
        let executable = env::current_exe()
            .map_err(|source| io_error("locate current executable", Path::new("."), source))?;
        let root = crate::discovery::development_checkout(&executable)
            .ok_or_else(|| ProjectError::NoDevelopmentCheckout(executable.clone()))?;
        Self::open(root)
    }

    /// Resolve a scene path relative to the project directory, under its asset root.
    pub fn resolve_scene(&self, path: impl AsRef<Path>) -> Result<PathBuf, ProjectError> {
        let canonical = resolve_scene(&self.root, &self.assets_root, path.as_ref())?;
        let simplified = dunce::simplified(&canonical);
        if simplified == canonical {
            Ok(canonical)
        } else {
            Ok(simplified.to_owned())
        }
    }

    pub fn root(&self) -> &Path {
        dunce::simplified(&self.root)
    }

    pub fn assets_root(&self) -> &Path {
        dunce::simplified(&self.assets_root)
    }

    pub fn startup_scene_path(&self) -> &Path {
        dunce::simplified(&self.startup_scene_path)
    }

    pub fn startup_scene(&self) -> &AssetPath {
        &self.startup_scene
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn saves_dir(&self) -> PathBuf {
        self.data_dir.join("saves")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.ron")
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn languages(&self) -> &[LanguageIdentifier] {
        &self.languages
    }

    pub fn default_language(&self) -> &LanguageIdentifier {
        &self.default_language
    }

    /// Optional game-supplied Luau module, relative to the project asset root.
    pub fn dialogue_rules(&self) -> Option<&AssetPath> {
        self.dialogue_rules.as_ref()
    }

    pub fn clock(&self) -> ClockConfig {
        self.clock
    }

    /// Ordered equipment slots, also used to lay out the game's slot grid.
    pub fn equipment_slots(&self) -> &[String] {
        &self.equipment_slots
    }

    pub fn actions(&self) -> &ActionMap {
        &self.actions
    }
}

fn validate_equipment_slots(slots: &[String]) -> Result<(), ProjectError> {
    let mut seen = HashSet::with_capacity(slots.len());
    for slot in slots {
        if !(1..=64).contains(&slot.len())
            || !slot
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(ProjectError::EquipmentSlot(slot.clone()));
        }
        if !seen.insert(slot) {
            return Err(ProjectError::DuplicateEquipmentSlot(slot.clone()));
        }
    }
    Ok(())
}

pub(crate) fn system_dirs(id: &str) -> Result<ProjectDirs, ProjectError> {
    ProjectDirs::from("", "", id).ok_or_else(|| ProjectError::UserDirectory(id.to_owned()))
}

pub(crate) fn validate_name(name: &str) -> Result<(), ProjectError> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        Err(ProjectError::Name)
    } else {
        Ok(())
    }
}

pub(crate) fn validate_id(id: &str) -> Result<(), ProjectError> {
    if id.len() > 64
        || reserved_windows_name(id)
        || id.split('-').any(|part| {
            part.is_empty()
                || part
                    .bytes()
                    .any(|byte| !(byte.is_ascii_lowercase() || byte.is_ascii_digit()))
        })
    {
        Err(ProjectError::Id(id.to_owned()))
    } else {
        Ok(())
    }
}

pub(crate) fn derive_id(name: &str) -> Result<String, ProjectError> {
    let id = name
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    validate_id(&id).map_err(|_| ProjectError::MissingId)?;
    Ok(id)
}

fn language_settings(
    manifest: &Manifest,
) -> Result<(Vec<LanguageIdentifier>, LanguageIdentifier), ProjectError> {
    let parse = |tag: &str| {
        tag.parse::<LanguageIdentifier>()
            .map_err(|_| ProjectError::InvalidLanguage(tag.to_owned()))
    };
    let mut languages = Vec::with_capacity(manifest.languages.len());
    for tag in &manifest.languages {
        let language = parse(tag)?;
        if languages.contains(&language) {
            return Err(ProjectError::DuplicateLanguage(tag.clone()));
        }
        languages.push(language);
    }
    let default = parse(&manifest.default_language)?;
    if !languages.contains(&default) {
        return Err(ProjectError::MissingDefaultLanguage(
            manifest.default_language.clone(),
        ));
    }
    Ok((languages, default))
}

fn reserved_windows_name(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn relative_path(path: &Path) -> Result<PathBuf, ProjectError> {
    let invalid = || ProjectError::InvalidPath(path.to_owned());
    let text = path.to_str().ok_or_else(&invalid)?;
    let parsed: AssetPath = text.parse().map_err(|_| invalid())?;
    if parsed.is_builtin() || text.contains('#') {
        return Err(invalid());
    }
    let normalized = parsed.to_string();
    // Treat Windows aliases and alternate data streams as invalid on every
    // platform so copying a project cannot turn a safe path into an escape.
    if normalized.split('/').any(|segment| {
        segment.ends_with(['.', ' '])
            || segment
                .chars()
                .any(|ch| ch.is_control() || "<>:|?*\"".contains(ch))
            || reserved_windows_name(segment)
    }) {
        return Err(invalid());
    }
    Ok(PathBuf::from(normalized))
}

fn dialogue_rules_path(path: &str) -> Result<AssetPath, ProjectError> {
    let invalid = || ProjectError::DialogueRulesPath(path.to_owned());
    let relative = relative_path(Path::new(path)).map_err(|_| invalid())?;
    if !relative
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("luau"))
    {
        return Err(invalid());
    }
    relative
        .to_str()
        .and_then(|text| text.parse().ok())
        .ok_or_else(invalid)
}

fn resolve_scene(root: &Path, assets: &Path, path: &Path) -> Result<PathBuf, ProjectError> {
    let path = relative_path(path)?;
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ron"))
    {
        return Err(ProjectError::SceneExtension(path));
    }
    let canonical = canonical_inside(&root.join(path), assets)?;
    require_file(&canonical)?;
    Ok(canonical)
}

fn canonical_inside(path: &Path, root: &Path) -> Result<PathBuf, ProjectError> {
    // Compare raw canonical paths: a long Windows descendant may require a
    // verbatim prefix even when its root can be presented as a plain path.
    let canonical =
        fs::canonicalize(path).map_err(|source| io_error("resolve path", path, source))?;
    if !canonical.starts_with(root) {
        return Err(ProjectError::OutsideRoot {
            path: path.to_owned(),
            root: root.to_owned(),
        });
    }
    Ok(canonical)
}

fn require_directory(path: &Path) -> Result<(), ProjectError> {
    if path.is_dir() {
        Ok(())
    } else {
        Err(ProjectError::ExpectedDirectory(path.to_owned()))
    }
}

fn require_file(path: &Path) -> Result<(), ProjectError> {
    if path.is_file() {
        Ok(())
    } else {
        Err(ProjectError::ExpectedFile(path.to_owned()))
    }
}

pub(crate) fn io_error(operation: &'static str, path: &Path, source: io::Error) -> ProjectError {
    ProjectError::Io {
        operation,
        path: path.to_owned(),
        source,
    }
}
