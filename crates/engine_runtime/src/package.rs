use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::ErrorKind,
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
    let previous = data.join("runtime.prev.log");
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_file(),
                "{} is not a regular file",
                path.display()
            );
            fs::rename(&path, &previous).with_context(|| {
                format!("rotating {} to {}", path.display(), previous.display())
            })?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("checking {}", path.display())),
    }
    File::options()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("creating {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn keeps_only_current_and_previous_startup_logs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path().join("player data");
        let current = data.join("runtime.log");
        let previous = data.join("runtime.prev.log");

        create_log(&data)?.write_all(b"first run")?;
        assert!(!previous.exists());
        create_log(&data)?.write_all(b"second run")?;
        assert_eq!(fs::read(&previous)?, b"first run");
        create_log(&data)?.write_all(b"third run")?;
        assert_eq!(fs::read(&current)?, b"third run");
        assert_eq!(fs::read(&previous)?, b"second run");
        assert_eq!(fs::read_dir(data)?.count(), 2);
        Ok(())
    }
}
