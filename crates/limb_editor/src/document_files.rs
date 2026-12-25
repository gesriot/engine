//! Stage every replacement before publishing a related set of project files.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;

/// Walk actual project directories so both reads and writes stay confined.
pub(crate) fn contained_file(root: &Path, relative: &Path, create: bool) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .with_context(|| format!("opening {}", root.display()))?;
    let mut out = root.clone();
    for part in relative.parent().context("missing file directory")? {
        let dir = out.join(part);
        match fs::symlink_metadata(&dir) {
            Ok(_) => {
                let canonical = dir.canonicalize()?;
                ensure!(
                    canonical.is_dir() && canonical.starts_with(&root),
                    "directory escapes project: {}",
                    dir.display()
                );
                out = canonical;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if create {
                    fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
                }
                out = dir;
            }
            Err(err) => return Err(err).with_context(|| format!("reading {}", dir.display())),
        }
    }
    let file = out.join(relative.file_name().context("missing filename")?);
    match fs::symlink_metadata(&file) {
        Ok(meta) => ensure!(
            meta.file_type().is_file(),
            "not a regular project file: {}",
            file.display()
        ),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("reading {}", file.display())),
    }
    Ok(file)
}

/// Write a file that is not there yet. Returns false, and leaves the contents
/// alone, when it is.
pub(crate) fn create_file(root: &Path, relative: &Path, contents: &[u8]) -> Result<bool> {
    let path = contained_file(root, relative, true)?;
    let folder = path.parent().context("missing file directory")?;
    let mut file = NamedTempFile::new_in(folder)
        .with_context(|| format!("creating a file in {}", folder.display()))?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(&path) {
        Ok(_) => Ok(true),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.error).with_context(|| format!("creating {}", path.display())),
    }
}

struct Staged {
    path: PathBuf,
    replacement: NamedTempFile,
    backup: Option<NamedTempFile>,
}

pub(crate) fn write_set(outputs: Vec<(PathBuf, Vec<u8>)>) -> Result<()> {
    let mut destinations = BTreeSet::new();
    for (path, _) in &outputs {
        ensure!(
            destinations.insert(path),
            "multiple edits target {}",
            path.display()
        );
    }
    publish_set(stage_set(outputs)?)
}

fn stage_set(outputs: Vec<(PathBuf, Vec<u8>)>) -> Result<Vec<Staged>> {
    let mut staged = Vec::with_capacity(outputs.len());
    for (path, source) in outputs {
        let parent = path.parent().context("document file has no parent")?;
        let temp =
            || NamedTempFile::new_in(parent).with_context(|| format!("staging {}", path.display()));
        let mut replacement = temp()?;
        replacement.write_all(&source)?;
        replacement.as_file().sync_all()?;
        let backup = match File::open(&path) {
            Ok(mut original) => {
                let mut backup = temp()?;
                io::copy(&mut original, &mut backup)?;
                backup.as_file().sync_all()?;
                Some(backup)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err).with_context(|| format!("backing up {}", path.display())),
        };
        staged.push(Staged {
            path,
            replacement,
            backup,
        });
    }
    Ok(staged)
}

fn publish_set(staged: Vec<Staged>) -> Result<()> {
    let mut published = Vec::<(PathBuf, Option<NamedTempFile>)>::new();
    for Staged {
        path,
        replacement,
        backup,
    } in staged
    {
        let publish = if backup.is_some() {
            replacement.persist(&path)
        } else {
            replacement.persist_noclobber(&path)
        };
        if let Err(failure) = publish {
            let mut rollback_errors = Vec::new();
            for (written, backup) in published.into_iter().rev() {
                let result = if let Some(original) = backup {
                    match original.persist(&written) {
                        Ok(_) => Ok(()),
                        Err(err) => {
                            // Retain original on disk if the destination
                            // has become unwritable even during rollback.
                            let (error, file) = (err.error, err.file);
                            let retained = match file.keep() {
                                Ok((_, retained)) => {
                                    format!("; original retained at {}", retained.display())
                                }
                                Err(_) => "; could not retain original".to_owned(),
                            };
                            Err(format!("{error}{retained}"))
                        }
                    }
                } else {
                    fs::remove_file(&written).map_err(|err| err.to_string())
                };
                if let Err(err) = result {
                    rollback_errors.push(format!("{}: {err}", written.display()));
                }
            }
            let mut error =
                anyhow::Error::new(failure.error).context(format!("replacing {}", path.display()));
            if !rollback_errors.is_empty() {
                error = error.context(format!("rollback failed: {}", rollback_errors.join("; ")));
            }
            return Err(error);
        }
        published.push((path, backup));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failing_to_publish_a_later_file_restores_the_originals() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("first.ftl");
        let later = temp.path().join("later.ron");
        fs::write(&first, "original")?;
        let staged = stage_set(vec![
            (first.clone(), b"replacement".to_vec()),
            (later.clone(), b"new graph".to_vec()),
        ])?;
        // Simulate another process making the destination unusable after all
        // bytes and backups were staged, but before publication ran.
        fs::create_dir(&later)?;
        assert!(publish_set(staged).is_err());
        assert_eq!(fs::read_to_string(&first)?, "original");
        assert!(later.is_dir());
        Ok(())
    }
}
