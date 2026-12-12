use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    path::Path,
};

use anyhow::{Context, Result};
use engine_project::Project;

pub(crate) const EXPORTED: bool =
    matches!(env!("CARGO_BIN_NAME").as_bytes(), b"engine_runtime_export");

pub(crate) fn project_arguments() -> Result<Vec<OsString>> {
    if !EXPORTED {
        return Ok(Vec::new());
    }
    let executable = env::current_exe().context("locating the exported game executable")?;
    let directory = executable
        .parent()
        .context("the exported game executable has no directory")?;
    let project = if cfg!(target_os = "macos") {
        directory
            .parent()
            .context("the exported game is not inside a .app bundle")?
            .join("Resources/project")
    } else {
        directory.join("project")
    };
    Ok(vec![OsString::from("--project"), project.into_os_string()])
}

pub(crate) fn open_log(project: &Project) -> Result<File> {
    create_log(project.data_dir())
}

fn create_log(data: &Path) -> Result<File> {
    fs::create_dir_all(data).with_context(|| format!("creating {}", data.display()))?;
    let path = data.join("runtime.log");
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))
}
