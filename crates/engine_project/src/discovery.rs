use std::{
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
};

use directories::BaseDirs;
use serde::{Deserialize, Serialize};

use crate::{
    Project, ProjectError,
    project::{MANIFEST, io_error},
};

const RECENT_PROJECTS: &str = "recent-projects.ron";
const RECENT_LIMIT: usize = 12;

/// Lies beside an exported game, written after everything else.
pub const EXPORT_MARKER: &str = ".engine-export";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecentProject {
    pub root: PathBuf,
    pub name: String,
}

/// Default project discovery does not read the working directory or a build-time path.
#[derive(Debug, Eq, PartialEq)]
pub enum ProjectResolution {
    Explicit(PathBuf),
    Adjacent(PathBuf),
    Packaged(Vec<PathBuf>),
    Checkout(PathBuf),
    Recent(PathBuf),
    Choose,
}

pub fn resolve_project(
    explicit: Option<&Path>,
    executable: &Path,
    recents: &[RecentProject],
) -> ProjectResolution {
    if let Some(path) = explicit {
        // Do not hide a wrong explicit argument by opening another project.
        return ProjectResolution::Explicit(path.to_owned());
    }
    if let Some(dir) = distribution_dir(executable) {
        if has_manifest(dir) {
            return ProjectResolution::Adjacent(dir.to_owned());
        }
        let adjacent = dir.join("project");
        if has_manifest(&adjacent) {
            return ProjectResolution::Adjacent(adjacent);
        }
    }
    let packaged = packaged_projects(executable);
    if !packaged.is_empty() {
        return ProjectResolution::Packaged(packaged);
    }
    if let Some(root) = development_checkout(executable) {
        return ProjectResolution::Checkout(root.to_owned());
    }
    if let Some(recent) = recents.iter().find(|entry| recent_project_exists(entry)) {
        return ProjectResolution::Recent(recent.root.clone());
    }
    ProjectResolution::Choose
}

/// The project of an exported game, if `executable` is one. The folders beside a
/// packaged, a compiled or a copied runtime lack the marker of an export.
/// The project itself may be broken; opening it says so.
pub fn exported_project(executable: &Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    if distribution_dir(executable)? != directory {
        // A player may keep only the bundle, without the folder around it.
        let project = directory.parent()?.join("Resources/project");
        return project.is_dir().then_some(project);
    }
    directory
        .join(EXPORT_MARKER)
        .is_file()
        .then(|| directory.join("project"))
}

/// Projects in the distribution's `projects/` directory, in a stable order for the chooser.
pub fn packaged_projects(executable: &Path) -> Vec<PathBuf> {
    let mut result = distribution_dir(executable)
        .into_iter()
        .flat_map(|dir| fs::read_dir(dir.join("projects")).into_iter().flatten())
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| has_manifest(path))
        .collect::<Vec<_>>();
    result.sort_unstable();
    result
}

fn has_manifest(path: &Path) -> bool {
    path.join(MANIFEST).is_file()
}

/// The folder that holds a program, or its bundle on macOS.
pub fn distribution_dir(executable: &Path) -> Option<&Path> {
    let executable_dir = executable.parent()?;
    // <distribution>/EngineRuntime.app/Contents/MacOS/engine_runtime
    // Check the path shape, not the host OS, so the logic can be tested on any host.
    if executable_dir.ends_with("MacOS")
        && let Some(contents) = executable_dir.parent()
        && contents.ends_with("Contents")
        && let Some(app) = contents.parent()
        && app.extension().is_some_and(|ext| ext == "app")
    {
        return app.parent();
    }
    Some(executable_dir)
}

pub(crate) fn development_checkout(executable: &Path) -> Option<&Path> {
    executable.ancestors().skip(1).find(|root| {
        executable.starts_with(root.join("target"))
            && root.join(".git").exists()
            && root.join("crates/engine_project/Cargo.toml").is_file()
            && has_manifest(root)
    })
}

/// Engine-wide settings and editor logs, separate from any game's user data.
pub fn engine_config_dir() -> Result<PathBuf, ProjectError> {
    let base = BaseDirs::new().ok_or(ProjectError::EngineConfigDirectory)?;
    Ok(base.config_dir().join("Gesriot").join("Engine"))
}

pub fn load_recent_projects() -> Result<Vec<RecentProject>, ProjectError> {
    load_recent_projects_in(&engine_config_dir()?)
}

pub fn remember_project(project: &Project) -> Result<(), ProjectError> {
    remember_project_in(&engine_config_dir()?, project)
}

fn recent_project_exists(entry: &RecentProject) -> bool {
    entry.root.is_absolute() && has_manifest(&entry.root)
}

fn load_recent_projects_in(dir: &Path) -> Result<Vec<RecentProject>, ProjectError> {
    let path = dir.join(RECENT_PROJECTS);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error("read recent projects", &path, error)),
    };
    let mut recents: Vec<RecentProject> =
        ron::de::from_bytes(&bytes).map_err(|source| ProjectError::InvalidRecentProjects {
            path,
            source: Box::new(source),
        })?;
    recents.retain(recent_project_exists);
    recents.truncate(RECENT_LIMIT);
    Ok(recents)
}

fn remember_project_in(dir: &Path, project: &Project) -> Result<(), ProjectError> {
    let path = dir.join(RECENT_PROJECTS);
    let mut recents = match load_recent_projects_in(dir) {
        Ok(recents) => recents,
        Err(error @ ProjectError::InvalidRecentProjects { .. }) => {
            // The list is just a cache: a successfully opened project repairs a broken one.
            tracing::warn!(%error, "resetting unreadable recent projects list");
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    recents.retain(|entry| entry.root != project.root());
    recents.insert(
        0,
        RecentProject {
            root: project.root().to_owned(),
            name: project.name().to_owned(),
        },
    );
    recents.truncate(RECENT_LIMIT);
    let data = ron::ser::to_string_pretty(&recents, ron::ser::PrettyConfig::default())?;
    fs::create_dir_all(dir)
        .map_err(|error| io_error("create engine settings directory", dir, error))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|error| io_error("create temporary recent projects file", &path, error))?;
    temp.write_all(data.as_bytes())
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|error| io_error("write recent projects", &path, error))?;
    temp.persist(&path)
        .map_err(|error| io_error("publish recent projects", &path, error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::*;

    #[test]
    fn recents_round_trip_in_engine_directory_and_skip_stale_paths() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let config = workspace.path().join("engine-config");
        assert!(load_recent_projects_in(&config)?.is_empty());
        assert!(!config.exists());
        let first = Project::create(workspace.path().join("first"), "First", None)?;
        let second = Project::create(workspace.path().join("second"), "Second", None)?;
        remember_project_in(&config, &first)?;
        remember_project_in(&config, &second)?;
        remember_project_in(&config, &first)?;
        let entries = load_recent_projects_in(&config)?;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].root, first.root());
        assert_eq!(entries[0].name, "First");
        assert_eq!(entries[1].root, second.root());
        assert!(!first.root().join(RECENT_PROJECTS).exists());

        fs::remove_file(first.root().join(MANIFEST))?;
        assert_eq!(load_recent_projects_in(&config)?, entries[1..]);
        fs::write(config.join(RECENT_PROJECTS), b"invalid configuration")?;
        assert!(matches!(
            load_recent_projects_in(&config),
            Err(ProjectError::InvalidRecentProjects { .. })
        ));
        remember_project_in(&config, &second)?;
        assert_eq!(load_recent_projects_in(&config)?, entries[1..]);
        Ok(())
    }
}
