//! What a game or a distribution folder consists of and how it replaces an
//! earlier one. Shared by `xtask` and the editor.

mod destination;
mod layout;
mod project_files;

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use engine_project::{EXPORT_MARKER, Project, ProjectError};
use thiserror::Error;

pub use destination::{Destination, is_link, metadata, previous_export};
pub use layout::{EDITOR, Program, RUNTIME, package_commit, runtime_beside};
pub use project_files::copy_project;

/// The platform this program was built for. Games are made for the same one.
pub const TARGET: &str = env!("ENGINE_TARGET");

const ENGINE_LICENSE: &str = include_str!("../../../LICENSE");

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("could not {action} {}", dunce::simplified(.path).display())]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{} already exists", dunce::simplified(.0).display())]
    Exists(PathBuf),
    #[error("refusing to replace {}: {reason}", dunce::simplified(.path).display())]
    Foreign { path: PathBuf, reason: &'static str },
    #[error(
        "{} is in use. Close the game and the programs that have its files open, then try again. \
         The folder was not changed",
        dunce::simplified(.path).display()
    )]
    InUse {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot package {}: {reason}", dunce::simplified(.path).display())]
    Source { path: PathBuf, reason: String },
    #[error("invalid project theme: {0}")]
    Theme(String),
    #[error("{} is not a complete project", dunce::simplified(.path).display())]
    Incomplete {
        path: PathBuf,
        #[source]
        source: Box<ProjectError>,
    },
    #[error(
        "{failure}; the previous package could not be put back ({source}) and is kept at {}",
        dunce::simplified(.backup).display()
    )]
    Restore {
        failure: Box<PackageError>,
        backup: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the export was stopped")]
    Stopped,
}

pub type Result<T, E = PackageError> = std::result::Result<T, E>;

pub(crate) fn at<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl FnOnce(io::Error) -> PackageError + use<'a> {
    move |source| PackageError::Io {
        action,
        path: path.to_owned(),
        source,
    }
}

/// Make a folder a player can run: the runtime under the name of the project
/// and the project beside it. `keep_going` hears about every copied file and
/// can stop the work. Any failure leaves an earlier export as it was.
pub fn export_game(
    project: &Project,
    destination: &Destination,
    runtime: &Path,
    commit: &str,
    date: &str,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<()> {
    let staged = destination.stage(".engine-export-")?;
    let root = staged.path().join("package");
    let game = layout::game(TARGET, project.id());
    game.program.create(&root, runtime, project.name())?;
    let packaged = root.join(&game.project);
    copy_project(project, &packaged, keep_going)?;
    check_copy(&packaged)?;
    game.program.seal(&root)?;
    write(
        &root.join("BUILD.txt"),
        &build_info(commit, "Export date", date),
    )?;
    write_engine_license(&root)?;
    write(&root.join(EXPORT_MARKER), destination.marker())?;
    destination.publish(staged)
}

/// The file that starts an exported game: a program, or its bundle on macOS.
pub fn game_program(project: &Project, exported: &Path) -> PathBuf {
    exported.join(layout::game(TARGET, project.id()).program.opens())
}

pub fn check_copy(packaged: &Path) -> Result<()> {
    Project::open(packaged)
        .map(|_| ())
        .map_err(|source| PackageError::Incomplete {
            path: packaged.to_owned(),
            source: Box::new(source),
        })
}

pub fn build_info(commit: &str, dated: &str, date: &str) -> String {
    format!(
        "{}{commit}\nTarget: {TARGET}\n{dated} (UTC): {date}\n",
        layout::COMMIT_LINE
    )
}

/// A project may use its own license; the engine carries its MIT notice
/// independently.
pub fn write_engine_license(root: &Path) -> Result<()> {
    write(&root.join("ENGINE-LICENSE.txt"), ENGINE_LICENSE)
}

/// Copy the contents and the permissions of a file, and nothing else.
///
/// `fs::copy` also brings the mark that the file was downloaded: a quarantine
/// attribute on macOS, a second stream on Windows. A game would ask for trust
/// because of the editor it was made with. On macOS it brings the Finder tags
/// too, with which a bundle cannot be sealed.
pub(crate) fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::write(to, fs::read(from)?)?;
    fs::set_permissions(to, fs::metadata(from)?.permissions())
}

pub(crate) fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).map_err(at("write", path))
}

pub fn utc_date(now: SystemTime) -> String {
    let mut days = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 86_400;
    let leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let months = [
        31,
        28 + u64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1;
    for length in months {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    format!("{year:04}-{month:02}-{:02}", days + 1)
}

#[cfg(test)]
mod tests;
