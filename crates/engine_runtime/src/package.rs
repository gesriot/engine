use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub(crate) const EXPORTED: bool =
    matches!(env!("CARGO_BIN_NAME").as_bytes(), b"engine_runtime_export");

pub(crate) fn project_root(executable: &Path) -> Result<Option<PathBuf>> {
    if !EXPORTED {
        return Ok(None);
    }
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
    Ok(Some(project))
}
