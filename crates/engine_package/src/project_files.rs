//! The files of a project that go to players.

use std::{ffi::OsStr, fs, path::Path};

use engine_project::Project;

use crate::{PackageError, Result, at, copy_file, is_link, metadata};

const PROJECT_FILES: &[&str] = &[
    "project.ron",
    "facts.ron",
    "ui.ron",
    "CREDITS.md",
    "LICENSE",
];
pub(crate) const PROJECT_DIRS: &[&str] = &["locales", "fonts"];

/// Left behind when an author has them beside project.ron. Deeper these are
/// ordinary names: scripts/target/aim.luau, prefabs/slot-helmet.prefab.ron.
const NOT_CONTENT: &[&str] = &["target", "saves", "settings.ron"];

/// Copy the declared content of a project, without saves, settings, version
/// control and temporary files.
pub fn copy_project(
    project: &Project,
    into: &Path,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<()> {
    fs::create_dir_all(into).map_err(at("create", into))?;
    let source = canonical(project.root())?;
    let assets = canonical(project.assets_root())?;
    let relative = assets
        .strip_prefix(&source)
        .map_err(|_| refused(&assets, "the asset root is outside the project"))?;
    if relative.as_os_str().is_empty() {
        // With asset_root = ".", the project explicitly declares its whole
        // directory as the asset tree, subject to the same exclusion policy.
        copy_source_tree(&source, into, NOT_CONTENT, keep_going)?;
    } else {
        if never_packaged(relative) {
            return Err(refused(
                &assets,
                "the asset root is in a folder that is never packaged",
            ));
        }
        copy_source_tree(&assets, &into.join(relative), &[], keep_going)?;
        for name in PROJECT_FILES.iter().chain(PROJECT_DIRS) {
            let entry = source.join(name);
            if metadata(&entry)?.is_some() {
                copy_source_tree(&entry, &into.join(name), &[], keep_going)?;
            }
        }
    }

    // The theme can explicitly name project fonts outside fonts/ or the
    // asset tree. Read through the normal theme loader's path sandbox, and
    // copy only those declared files rather than their surrounding directories.
    let (theme, fonts, report) = engine_localization::load_theme(&source);
    if !report.is_ok() {
        let problems: Vec<_> = report
            .diagnostics()
            .iter()
            .map(ToString::to_string)
            .collect();
        return Err(PackageError::Theme(problems.join("; ")));
    }
    if !theme.fonts.is_empty() {
        for (relative, bytes) in fonts {
            let relative = Path::new(&relative);
            if never_packaged(relative) {
                return Err(refused(
                    relative,
                    "the theme font is in a path that is never packaged",
                ));
            }
            let to = into.join(relative);
            if !to.exists() {
                let folder = to.parent().unwrap_or(into);
                fs::create_dir_all(folder).map_err(at("create", folder))?;
                fs::write(&to, bytes).map_err(at("write", &to))?;
            }
        }
    }
    Ok(())
}

fn canonical(path: &Path) -> Result<std::path::PathBuf> {
    fs::canonicalize(path).map_err(at("resolve", path))
}

fn refused(path: &Path, reason: &str) -> PackageError {
    PackageError::Source {
        path: path.to_owned(),
        reason: reason.to_owned(),
    }
}

/// `leave` names what stays behind directly in `from`, but not deeper.
fn copy_source_tree(
    from: &Path,
    to: &Path,
    leave: &[&str],
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<()> {
    let info = fs::symlink_metadata(from).map_err(at("read", from))?;
    if is_link(&info) {
        return Err(refused(from, "links are not packaged"));
    }
    if info.is_dir() {
        fs::create_dir_all(to).map_err(at("create", to))?;
        for entry in fs::read_dir(from).map_err(at("read", from))? {
            let entry = entry.map_err(at("read", from))?;
            let name = entry.file_name();
            if !excluded(&name) && !is_one_of(&name, leave) {
                copy_source_tree(&entry.path(), &to.join(name), &[], keep_going)?;
            }
        }
    } else if info.is_file() {
        if !keep_going() {
            return Err(PackageError::Stopped);
        }
        copy_file(from, to).map_err(at("copy", from))?;
    } else {
        return Err(refused(from, "it is not a regular file"));
    }
    Ok(())
}

/// `path` starts in the folder of the project.
fn never_packaged(path: &Path) -> bool {
    let mut parts = path.components().map(|component| component.as_os_str());
    parts
        .clone()
        .next()
        .is_some_and(|first| is_one_of(first, NOT_CONTENT))
        || parts.any(excluded)
}

fn is_one_of(name: &OsStr, names: &[&str]) -> bool {
    names.iter().any(|other| name.eq_ignore_ascii_case(other))
}

fn excluded(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git" | ".gitignore" | ".gitattributes" | ".ds_store" | "thumbs.db"
        ) || name.starts_with(".tmp")
            || name.starts_with(".engine-export")
            || name.starts_with(".engine-dist")
            || name.ends_with(".tmp")
            || name.ends_with(".swp")
            || name.ends_with(".recovered.ron")
            || name.ends_with('~')
    })
}
