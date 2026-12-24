//! Shared native startup and project selection for the editor and runtime.

mod chooser;
mod native;
mod open;
mod process;
mod theme;

use std::path::PathBuf;

use engine_project::ProjectError;

pub use chooser::{Choice, StartupMode, choose_project};
pub use native::{create_project, pick_export_folder, pick_project_folder, show_error};
pub use open::{open_file, show_in_folder, start_game};

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("could not run the project chooser: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    #[error("could not create the project chooser window: {0}")]
    Window(#[from] winit::error::OsError),
    #[error("could not render the project chooser: {0:#}")]
    Graphics(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error(
        "could not derive a project name from {0}; use a named folder or --new-project DIR --name NAME --id ID"
    )]
    FolderName(PathBuf),
}

pub use process::{attach_parent_console, open_rotating_log, program_path};
pub use theme::install_tool_theme;
