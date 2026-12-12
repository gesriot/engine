//! Project manifests, scoped paths and project scaffolding.

mod actions;
mod project;
mod scaffold;
mod settings;

pub use project::{Project, ProjectError};
pub use settings::{PlayerSettings, SettingsError, binding_label};
