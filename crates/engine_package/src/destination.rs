//! A package folder is staged beside its destination and moved there at the
//! end. Only a folder with the marker of the same package is ever replaced.

use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
};

use engine_project::{EXPORT_MARKER, Project};
use tempfile::TempDir;

use crate::{PackageError, Result, TARGET, at, project_files::PROJECT_DIRS};

pub struct Destination {
    out: PathBuf,
    path: PathBuf,
    marker: String,
    marker_file: &'static str,
    force: bool,
}

impl Destination {
    /// The folder of an exported game inside `out`. `force` allows it to
    /// replace an earlier export of the same project.
    pub fn for_game(project: &Project, out: &Path, force: bool) -> Result<Self> {
        Self::resolve_game(project, out, force)?.ready()
    }

    pub fn for_package(
        out: &Path,
        projects: &[&Project],
        name: &str,
        marker_file: &'static str,
        marker: String,
        force: bool,
    ) -> Result<Self> {
        Self::resolve(out, projects, OsStr::new(name), marker_file, marker, force)?.ready()
    }

    fn resolve_game(project: &Project, out: &Path, force: bool) -> Result<Self> {
        let id = project.id();
        let marker = format!("engine-export-v1\nproject={id}\ntarget={TARGET}\n");
        let resolve =
            |out, name| Self::resolve(out, &[project], name, EXPORT_MARKER, marker.clone(), force);
        // An earlier export may have been renamed or copied. Choosing it means
        // that same folder and not a place for another one inside.
        let chosen = canonical_output_path(out)?;
        if let (Some(parent), Some(name)) = (chosen.parent(), chosen.file_name())
            && has_marker(&chosen, EXPORT_MARKER, &marker)?
        {
            return resolve(parent, name);
        }
        resolve(&chosen, OsStr::new(&format!("{id}-{TARGET}")))
    }

    fn resolve(
        out: &Path,
        projects: &[&Project],
        name: &OsStr,
        marker_file: &'static str,
        marker: String,
        force: bool,
    ) -> Result<Self> {
        let out = canonical_output_path(out)?;
        let path = out.join(name);
        for project in projects {
            check_outside_project(project, &out)?;
            check_not_replaced(project, &path)?;
        }
        Ok(Self {
            path,
            out,
            marker,
            marker_file,
            force,
        })
    }

    fn ready(self) -> Result<Self> {
        fs::create_dir_all(&self.out).map_err(at("create", &self.out))?;
        self.check_existing(&self.path)?;
        Ok(self)
    }

    /// The folder the package was asked to be in.
    pub fn out(&self) -> &Path {
        &self.out
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn marker(&self) -> &str {
        &self.marker
    }

    /// A temporary folder on the same disk with an empty `package` inside.
    pub fn stage(&self, prefix: &str) -> Result<TempDir> {
        let staged = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(&self.out)
            .map_err(at("create a temporary folder in", &self.out))?;
        let package = staged.path().join("package");
        fs::create_dir(&package).map_err(at("create", &package))?;
        Ok(staged)
    }

    fn check_existing(&self, path: &Path) -> Result<bool> {
        let Some(info) = metadata(path)? else {
            return Ok(false);
        };
        if !self.force {
            return Err(PackageError::Exists(path.to_owned()));
        }
        let foreign = |reason| PackageError::Foreign {
            path: path.to_owned(),
            reason,
        };
        if !info.is_dir() || is_link(&info) {
            return Err(foreign("it is a file or a link, not a folder"));
        }
        if !has_marker(path, self.marker_file, &self.marker)? {
            return Err(foreign("it has no marker of this package"));
        }
        Ok(true)
    }

    pub fn publish(&self, staged: TempDir) -> Result<()> {
        let package = staged.path().join("package");
        let previous = staged.path().join("previous");
        let had_previous = self.check_existing(&self.path)?;
        if had_previous {
            fs::rename(&self.path, &previous)
                .map_err(|error| set_aside_error(&self.path, error))?;
        }
        let install = (|| {
            if had_previous {
                // Check the actual directory moved out, in case the destination
                // changed between the previous check and the rename.
                self.check_existing(&previous)?;
            }
            publish_new(&package, &self.path, self.marker_file)
        })();
        if let Err(failure) = install {
            if had_previous && let Err(source) = fs::rename(&previous, &self.path) {
                return Err(PackageError::Restore {
                    failure: Box::new(failure),
                    backup: staged.keep().join("previous"),
                    source,
                });
            }
            return Err(failure);
        }
        let folder = staged.path().to_owned();
        staged
            .close()
            .map_err(at("remove the temporary folder", &folder))
    }
}

fn has_marker(folder: &Path, file: &str, marker: &str) -> Result<bool> {
    let path = folder.join(file);
    Ok(metadata(&path)?
        .is_some_and(|info| info.is_file() && !is_link(&info) && info.len() == marker.len() as u64)
        && fs::read(&path).is_ok_and(|bytes| bytes == marker.as_bytes()))
}

/// Windows does not move a folder while a program in it runs or its files are open.
fn set_aside_error(path: &Path, source: io::Error) -> PackageError {
    const SHARING_VIOLATION: i32 = 32;
    if cfg!(windows)
        && (source.kind() == io::ErrorKind::PermissionDenied
            || source.raw_os_error() == Some(SHARING_VIOLATION))
    {
        return PackageError::InUse {
            path: path.to_owned(),
            source,
        };
    }
    at("set aside", path)(source)
}

/// The folder that an export to `out` makes, and whether it replaces an earlier
/// export there. An error says why the game cannot go there. Nothing on the
/// disk changes.
pub fn previous_export(project: &Project, out: &Path) -> Result<(PathBuf, bool)> {
    let destination = Destination::resolve_game(project, out, true)?;
    let exists = destination.check_existing(&destination.path)?;
    Ok((destination.path, exists))
}

fn canonical_output_path(out: &Path) -> Result<PathBuf> {
    let invalid = |source| PackageError::Io {
        action: "resolve",
        path: out.to_owned(),
        source,
    };
    let absolute = std::path::absolute(out).map_err(invalid)?;
    let mut missing = Vec::new();
    for ancestor in absolute.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(mut prefix) => {
                prefix.extend(missing.into_iter().rev());
                return Ok(prefix);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => match ancestor.file_name() {
                Some(name) => missing.push(name),
                None => return Err(invalid(error)),
            },
            Err(error) => return Err(invalid(error)),
        }
    }
    Err(invalid(io::ErrorKind::NotFound.into()))
}

fn check_outside_project(project: &Project, out: &Path) -> Result<()> {
    for source in std::iter::once(project.assets_root().to_owned()).chain(
        PROJECT_DIRS
            .iter()
            .map(|directory| project.root().join(directory)),
    ) {
        match fs::canonicalize(&source) {
            Ok(tree) if out.starts_with(&tree) => {
                return Err(PackageError::Source {
                    path: source,
                    reason: format!(
                        "the destination {} is inside it",
                        dunce::simplified(out).display()
                    ),
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(at("resolve", &source)(error)),
        }
    }
    Ok(())
}

/// The project in an earlier export can be opened and edited like any other.
/// An export over it would leave nothing of what never goes to players.
fn check_not_replaced(project: &Project, package: &Path) -> Result<()> {
    let root = fs::canonicalize(project.root()).map_err(at("resolve", project.root()))?;
    if root.starts_with(package) {
        return Err(PackageError::Source {
            path: root,
            reason: format!(
                "it is inside {}, which this export would replace. Choose another folder",
                dunce::simplified(package).display()
            ),
        });
    }
    Ok(())
}

// create_dir is an exclusive reservation of the final name. In particular,
// rename on Unix must not silently overwrite an unrelated empty directory.
fn publish_new(staged: &Path, target: &Path, marker: &str) -> Result<()> {
    fs::create_dir(target).map_err(at("create", target))?;
    let install = (|| {
        for entry in fs::read_dir(staged)? {
            let entry = entry?;
            if entry.file_name() != marker {
                fs::rename(entry.path(), target.join(entry.file_name()))?;
            }
        }
        // An interrupted install is not marked as a completed package.
        fs::rename(staged.join(marker), target.join(marker))
    })();
    let Err(source) = install else {
        return Ok(());
    };
    let action = if fs::remove_dir_all(target).is_ok() {
        "move the package to"
    } else {
        "move the package or remove its incomplete copy at"
    };
    Err(at(action, target)(source))
}

pub fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at("check", path)(error)),
    }
}

pub fn is_link(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points are not all reported as symlinks.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        info.is_symlink()
    }
}
