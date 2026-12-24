//! Versioned per-player settings. A project manifest is never written here.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
};

use engine_core::{ActionMap, AudioBus, AxisBinding, ButtonBinding, MouseButton};
use ron::ser::PrettyConfig;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;
use unic_langid::LanguageIdentifier;

use crate::{
    Project, ProjectError,
    actions::{Axis, Button, ManifestActions},
};

const VERSION: u32 = 1;
const UI_SCALE_MIN: f32 = 0.5;
const UI_SCALE_MAX: f32 = 2.5;

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("could not {operation} settings at {}", dunce::simplified(.path).display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid settings file")]
    Parse(#[source] Box<ron::error::SpannedError>),
    #[error("could not encode settings")]
    Encode(#[from] ron::Error),
    #[error("unsupported settings version {0}; expected {VERSION}")]
    Version(u32),
    #[error("language {0:?} is not declared in the project")]
    Language(String),
    #[error("UI scale {0} is outside {UI_SCALE_MIN}–{UI_SCALE_MAX}")]
    UiScale(f32),
    #[error("volume for {bus:?} must be between 0 and 1, got {volume}")]
    Volume { bus: AudioBus, volume: f32 },
    #[error("project has no button action {0:?}")]
    UnknownButton(String),
    #[error("project has no axis {0:?}")]
    UnknownAxis(String),
    #[error("axis {0:?} has no mouse sensitivity")]
    NoMouseSensitivity(String),
    #[error(transparent)]
    InvalidActions(#[from] ProjectError),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ui_scale: Option<f32>,
    #[serde(default = "ManifestActions::empty")]
    actions: ManifestActions,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    audio_volumes: BTreeMap<AudioBus, f32>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            version: VERSION,
            language: None,
            ui_scale: None,
            actions: ManifestActions::empty(),
            audio_volumes: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
struct EffectiveSettings {
    language: LanguageIdentifier,
    ui_scale: f32,
    actions: ActionMap,
}

/// The persisted preferences and their validated effective values. Settings
/// updates are transactional: a failed write leaves this instance unchanged.
#[derive(Debug)]
pub struct PlayerSettings {
    path: PathBuf,
    languages: Vec<LanguageIdentifier>,
    defaults: EffectiveSettings,
    file: SettingsFile,
    effective: EffectiveSettings,
}

impl PlayerSettings {
    /// A missing or invalid settings file is non-fatal. The manifest's defaults
    /// are used, and an invalid file is left alone until the player saves.
    pub fn load(project: &Project) -> Self {
        Self::load_at(project, project.settings_path())
    }

    pub fn load_at(project: &Project, path: PathBuf) -> Self {
        let defaults = EffectiveSettings {
            language: project.default_language().clone(),
            ui_scale: 1.0,
            actions: project.actions().clone(),
        };
        let languages = project.languages().to_vec();
        let loaded = fs::read(&path)
            .map_err(|source| io_error("read", &path, source))
            .and_then(|bytes| {
                ron::de::from_bytes::<SettingsFile>(&bytes)
                    .map_err(|source| SettingsError::Parse(Box::new(source)))
            })
            .and_then(|file| {
                let effective = compile(&file, &defaults, &languages)?;
                Ok((file, effective))
            });
        let (file, effective) = match loaded {
            Ok((file, effective)) => {
                warn_shared_buttons(
                    file.actions.buttons.keys().map(String::as_str),
                    |name| file.actions.buttons.contains_key(name),
                    &effective.actions,
                );
                (file, effective)
            }
            Err(error) => {
                if !matches!(
                    &error,
                    SettingsError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound
                ) {
                    tracing::warn!(path = %dunce::simplified(&path).display(), %error,
                        cause = ?error, "using project settings defaults");
                }
                (
                    SettingsFile::default(),
                    EffectiveSettings {
                        language: defaults.language.clone(),
                        ui_scale: defaults.ui_scale,
                        actions: defaults.actions.clone(),
                    },
                )
            }
        };
        Self {
            path,
            languages,
            defaults,
            file,
            effective,
        }
    }

    pub fn actions(&self) -> &ActionMap {
        &self.effective.actions
    }

    pub fn language(&self) -> &LanguageIdentifier {
        &self.effective.language
    }

    pub fn ui_scale(&self) -> f32 {
        self.effective.ui_scale
    }

    pub fn volume(&self, bus: AudioBus) -> f32 {
        self.file.audio_volumes.get(&bus).copied().unwrap_or(1.0)
    }

    pub fn set_volume(&mut self, bus: AudioBus, volume: f32) -> Result<(), SettingsError> {
        if self.volume(bus) == volume {
            return Ok(());
        }
        let mut file = self.file.clone();
        if volume == 1.0 {
            file.audio_volumes.remove(&bus);
        } else {
            file.audio_volumes.insert(bus, volume);
        }
        self.save(file)
    }

    pub fn bindings(&self, action: &str) -> Option<&[ButtonBinding]> {
        self.actions().buttons().get(action).map(Vec::as_slice)
    }

    /// Display the primary binding (the first one in manifest order).
    pub fn binding_label(&self, action: &str) -> Option<String> {
        self.bindings(action)
            .and_then(|bindings| bindings.first().copied())
            .map(binding_label)
    }

    /// Replace the button's alternative bindings with the captured input.
    /// Reusing a key across actions is allowed and logged; some actions may
    /// intentionally use the same physical control in different game states.
    pub fn rebind(&mut self, action: &str, binding: ButtonBinding) -> Result<(), SettingsError> {
        let mut file = self.file.clone();
        file.actions
            .buttons
            .insert(action.into(), vec![Button::from(binding)]);
        self.save(file)?;
        warn_shared_buttons(std::iter::once(action), |_| false, self.actions());
        Ok(())
    }

    pub fn set_ui_scale(&mut self, scale: f32) -> Result<(), SettingsError> {
        if self.ui_scale() == scale {
            return Ok(());
        }
        let mut file = self.file.clone();
        file.ui_scale = Some(scale);
        self.save(file)
    }

    pub fn set_language(&mut self, language: &str) -> Result<(), SettingsError> {
        let language = parse_language(language, &self.languages)?;
        if *self.language() == language {
            return Ok(());
        }
        let mut file = self.file.clone();
        file.language = Some(language.to_string());
        self.save(file)
    }

    pub fn set_axis(&mut self, action: &str, binding: AxisBinding) -> Result<(), SettingsError> {
        if self.actions().axes().get(action) == Some(&binding) {
            return Ok(());
        }
        let mut file = self.file.clone();
        file.actions.axes.insert(action.into(), Axis::from(binding));
        self.save(file)
    }

    /// The current mouse sensitivity of an axis; `None` for a keyboard axis.
    pub fn axis_sensitivity(&self, action: &str) -> Option<f32> {
        match *self.actions().axes().get(action)? {
            AxisBinding::MouseDelta { sensitivity, .. }
            | AxisBinding::MouseWheel { sensitivity } => Some(sensitivity),
            AxisBinding::Keys { .. } => None,
        }
    }

    pub fn set_axis_sensitivity(
        &mut self,
        action: &str,
        sensitivity: f32,
    ) -> Result<(), SettingsError> {
        let binding = self
            .actions()
            .axes()
            .get(action)
            .ok_or_else(|| SettingsError::UnknownAxis(action.into()))?;
        self.set_axis(
            action,
            match *binding {
                AxisBinding::MouseDelta { axis, .. } => {
                    AxisBinding::MouseDelta { axis, sensitivity }
                }
                AxisBinding::MouseWheel { .. } => AxisBinding::MouseWheel { sensitivity },
                AxisBinding::Keys { .. } => {
                    return Err(SettingsError::NoMouseSensitivity(action.into()));
                }
            },
        )
    }

    pub fn reset(&mut self) -> Result<(), SettingsError> {
        self.save(SettingsFile::default())
    }

    fn save(&mut self, file: SettingsFile) -> Result<(), SettingsError> {
        let effective = compile(&file, &self.defaults, &self.languages)?;
        let contents = ron::ser::to_string_pretty(&file, PrettyConfig::default())?;
        write_atomically(&self.path, contents.as_bytes())?;
        self.file = file;
        self.effective = effective;
        Ok(())
    }
}

/// Stable, layout-independent label for an input binding.
pub fn binding_label(binding: ButtonBinding) -> String {
    match binding {
        ButtonBinding::Key(key) => key.name().into(),
        ButtonBinding::Mouse(button) => match button {
            MouseButton::Left => "MouseLeft".into(),
            MouseButton::Right => "MouseRight".into(),
            MouseButton::Middle => "MouseMiddle".into(),
            MouseButton::Back => "MouseBack".into(),
            MouseButton::Forward => "MouseForward".into(),
            MouseButton::Other(button) => format!("Mouse{button}"),
        },
    }
}

fn parse_language(
    value: &str,
    languages: &[LanguageIdentifier],
) -> Result<LanguageIdentifier, SettingsError> {
    value
        .parse::<LanguageIdentifier>()
        .ok()
        .filter(|language| languages.contains(language))
        .ok_or_else(|| SettingsError::Language(value.into()))
}

fn compile(
    file: &SettingsFile,
    defaults: &EffectiveSettings,
    languages: &[LanguageIdentifier],
) -> Result<EffectiveSettings, SettingsError> {
    if file.version != VERSION {
        return Err(SettingsError::Version(file.version));
    }
    let language = file
        .language
        .as_deref()
        .map(|value| parse_language(value, languages))
        .transpose()?
        .unwrap_or_else(|| defaults.language.clone());
    let ui_scale = file.ui_scale.unwrap_or(defaults.ui_scale);
    if !(UI_SCALE_MIN..=UI_SCALE_MAX).contains(&ui_scale) {
        return Err(SettingsError::UiScale(ui_scale));
    }
    for (&bus, &volume) in &file.audio_volumes {
        if !(0.0..=1.0).contains(&volume) {
            return Err(SettingsError::Volume { bus, volume });
        }
    }
    let overrides = file.actions.clone().compile()?;
    let mut buttons = defaults.actions.buttons().clone();
    let mut axes = defaults.actions.axes().clone();
    for (name, bindings) in overrides.buttons() {
        *buttons
            .get_mut(name)
            .ok_or_else(|| SettingsError::UnknownButton(name.clone()))? = bindings.clone();
    }
    for (name, binding) in overrides.axes() {
        *axes
            .get_mut(name)
            .ok_or_else(|| SettingsError::UnknownAxis(name.clone()))? = *binding;
    }
    let actions = ActionMap::new(buttons, axes).map_err(ProjectError::from)?;
    Ok(EffectiveSettings {
        language,
        ui_scale,
        actions,
    })
}

// Warn when preferences are loaded or a key is deliberately rebound, not
// every time an unrelated menu setting (for example UI scale) changes.
fn warn_shared_buttons<'a>(
    changed: impl Iterator<Item = &'a str>,
    is_changed: impl Fn(&str) -> bool,
    map: &ActionMap,
) {
    let buttons = map.buttons();
    for name in changed {
        let Some(bindings) = buttons.get(name) else {
            continue;
        };
        for (other, other_bindings) in buttons {
            if name == other || (name > other.as_str() && is_changed(other)) {
                continue;
            }
            for binding in bindings
                .iter()
                .copied()
                .filter(|binding| other_bindings.contains(binding))
            {
                tracing::warn!(action = %name, other = %other, binding = %binding_label(binding),
                    "key is assigned to multiple button actions");
            }
        }
    }
}

fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), SettingsError> {
    let directory = path
        .parent()
        .expect("the settings path is a file under a project configuration directory");
    fs::create_dir_all(directory)
        .map_err(|source| io_error("create the directory for", path, source))?;
    let mut temp =
        NamedTempFile::new_in(directory).map_err(|source| io_error("stage", path, source))?;
    temp.write_all(contents)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|source| io_error("write", path, source))?;
    temp.persist(path)
        .map_err(|error| io_error("replace", path, error.error))?;
    Ok(())
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> SettingsError {
    SettingsError::Io {
        operation,
        path: path.into(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use engine_core::{InputState, Key};
    use tempfile::tempdir;

    use super::*;

    fn demo_project() -> Result<Project> {
        Ok(Project::open(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        )?)
    }

    #[test]
    fn bus_gains_persist_reset_and_reject_invalid_values() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("game"), "Sound settings", None)?;
        let path = temp.path().join("settings.ron");
        let mut settings = PlayerSettings::load_at(&project, path.clone());
        assert_eq!(settings.volume(AudioBus::Music), 1.0);
        settings.set_volume(AudioBus::Music, 0.25)?;
        settings.set_volume(AudioBus::Ui, 0.0)?;
        assert!(settings.set_volume(AudioBus::Music, f32::NAN).is_err());
        assert_eq!(settings.volume(AudioBus::Music), 0.25);
        let mut restored = PlayerSettings::load_at(&project, path);
        assert_eq!(restored.volume(AudioBus::Music), 0.25);
        assert_eq!(restored.volume(AudioBus::Ui), 0.0);
        assert_eq!(restored.volume(AudioBus::Sfx), 1.0);
        restored.reset()?;
        assert_eq!(restored.volume(AudioBus::Ui), 1.0);
        Ok(())
    }

    #[test]
    fn missing_and_broken_files_use_defaults_without_overwriting() -> Result<()> {
        let project = demo_project()?;
        let config = tempdir()?;
        let path = config.path().join("settings.ron");
        let mut settings = PlayerSettings::load_at(&project, path.clone());
        assert_eq!(settings.binding_label("interact").as_deref(), Some("E"));
        assert_eq!(settings.language(), project.default_language());
        assert_eq!(settings.ui_scale(), 1.0);
        // Setting what is already set does not write the file.
        let sensitivity = settings
            .axis_sensitivity("look_x")
            .context("a mouse axis")?;
        settings.set_axis_sensitivity("look_x", sensitivity)?;
        settings.set_ui_scale(1.0)?;
        assert!(!path.exists());
        fs::write(&path, "not even RON")?;
        let settings = PlayerSettings::load_at(&project, path.clone());
        assert_eq!(settings.actions(), project.actions());
        assert_eq!(fs::read_to_string(&path)?, "not even RON");
        Ok(())
    }

    #[test]
    fn named_button_and_inverted_axis_persist_and_reset() -> Result<()> {
        let project = demo_project()?;
        let config = tempdir()?;
        let path = config.path().join("settings.ron");
        let mut settings = PlayerSettings::load_at(&project, path.clone());
        settings.rebind("jump", ButtonBinding::Key(Key::F12))?;
        settings.set_axis_sensitivity("look_y", -0.004)?;
        assert_eq!(settings.axis_sensitivity("look_y"), Some(-0.004));
        assert_eq!(settings.axis_sensitivity("move_x"), None);
        settings.set_language("ru")?;
        settings.set_ui_scale(1.5)?;
        let reloaded = PlayerSettings::load_at(&project, path.clone());
        assert_eq!(reloaded.language().to_string(), "ru");
        assert_eq!(reloaded.ui_scale(), 1.5);
        assert_eq!(reloaded.binding_label("jump").as_deref(), Some("F12"));
        let mut input = InputState::default();
        input.press(Key::F12);
        input.add_mouse_delta([0.0, 10.0].into());
        assert_eq!(
            reloaded.actions().action_just_pressed(&input, "jump"),
            Some(true)
        );
        assert_eq!(
            reloaded.actions().axis(&input, "look_y"),
            Some(-0.004 * 10.0)
        );
        assert_eq!(reloaded.actions().axis(&input, "look_x"), Some(0.0));
        settings.reset()?;
        let reloaded = PlayerSettings::load_at(&project, path);
        assert_eq!(reloaded.actions(), project.actions());
        assert_eq!(reloaded.language(), project.default_language());
        assert_eq!(
            config.path().read_dir()?.count(),
            1,
            "atomic staging cleaned up"
        );
        Ok(())
    }

    #[test]
    fn different_button_actions_may_share_a_binding() -> Result<()> {
        let project = demo_project()?;
        let config = tempdir()?;
        let path = config.path().join("settings.ron");
        let mut settings = PlayerSettings::load_at(&project, path.clone());
        settings.rebind("jump", ButtonBinding::Key(Key::E))?;
        let reloaded = PlayerSettings::load_at(&project, path);
        let mut input = InputState::default();
        input.press(Key::E);
        assert_eq!(
            reloaded.actions().action_just_pressed(&input, "jump"),
            Some(true)
        );
        assert_eq!(
            reloaded.actions().action_just_pressed(&input, "interact"),
            Some(true)
        );
        Ok(())
    }

    #[test]
    fn invalid_updates_and_failed_writes_do_not_change_effective_settings() -> Result<()> {
        let project = demo_project()?;
        let config = tempdir()?;
        let unusable_path = config.path().join("settings.ron");
        fs::create_dir(&unusable_path)?;
        let mut settings = PlayerSettings::load_at(&project, unusable_path);
        assert!(matches!(
            settings.set_ui_scale(f32::NAN),
            Err(SettingsError::UiScale(_))
        ));
        assert!(matches!(
            settings.set_language("es"),
            Err(SettingsError::Language(_))
        ));
        assert!(matches!(
            settings.rebind("typo", ButtonBinding::Key(Key::A)),
            Err(SettingsError::UnknownButton(_))
        ));
        assert!(matches!(
            settings.set_ui_scale(2.0),
            Err(SettingsError::Io { .. })
        ));
        assert_eq!(settings.ui_scale(), 1.0);
        assert_eq!(settings.actions(), project.actions());
        Ok(())
    }
}
