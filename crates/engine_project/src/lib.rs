//! Project manifests, scoped paths and project scaffolding.

mod actions;
mod clock;
mod discovery;
mod project;
mod scaffold;
mod settings;

pub use clock::ClockConfig;
pub use discovery::{
    ProjectResolution, RecentProject, engine_config_dir, load_recent_projects, packaged_projects,
    remember_project, resolve_project,
};
pub use project::{Project, ProjectError};
pub use settings::{PlayerSettings, SettingsError, binding_label};
