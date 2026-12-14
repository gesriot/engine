use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use engine_project::{Project, ProjectResolution};

pub(crate) const USAGE: &str = "\
Usage: engine_editor [[--project] DIR|project.ron]
       engine_editor --new-project DIR --name NAME [--id ID]
       engine_editor [[--project] DIR|project.ron] --generate-item-icon ID
       engine_editor --help";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Launch {
    Auto,
    Project(PathBuf),
    NewProject {
        directory: PathBuf,
        name: String,
        id: Option<String>,
    },
    GenerateItemIcon {
        project: Option<PathBuf>,
        id: String,
    },
    Help,
}

impl Launch {
    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut args = args.into_iter();
        let (mut project, mut new_project, mut name, mut id) = (None, None, None, None);
        let mut generate = None;
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("-h" | "--help") => return Ok(Self::Help),
                Some("--project") => {
                    set_option(
                        &mut project,
                        flag_value(&mut args, "--project")?,
                        "--project",
                    )?;
                }
                Some("--new-project") => {
                    set_option(
                        &mut new_project,
                        flag_value(&mut args, "--new-project")?,
                        "--new-project",
                    )?;
                }
                Some("--generate-item-icon") => {
                    set_option(
                        &mut generate,
                        text_value(&mut args, "--generate-item-icon")?,
                        "--generate-item-icon",
                    )?;
                }
                Some("--name") => {
                    set_option(&mut name, text_value(&mut args, "--name")?, "--name")?;
                }
                Some("--id") => {
                    set_option(&mut id, text_value(&mut args, "--id")?, "--id")?;
                }
                _ if !flag.as_encoded_bytes().starts_with(b"-") && !flag.is_empty() => {
                    set_option(&mut project, flag, "project path")?;
                }
                _ => bail!("unknown editor argument {flag:?}\n{USAGE}"),
            }
        }
        if let Some(directory) = new_project {
            ensure!(
                project.is_none() && generate.is_none(),
                "--new-project is mutually exclusive with --project and --generate-item-icon"
            );
            return Ok(Self::NewProject {
                directory: directory.into(),
                name: name.context("--new-project requires --name NAME")?,
                id,
            });
        }
        ensure!(
            name.is_none() && id.is_none(),
            "--name and --id require --new-project"
        );
        if let Some(id) = generate {
            return Ok(Self::GenerateItemIcon {
                project: project.map(PathBuf::from),
                id,
            });
        }
        Ok(project.map_or(Self::Auto, |path| Self::Project(path.into())))
    }
}

/// Open a selected project without launching interactive UI. The editor only
/// uses the packaged list directly for a headless command with one candidate.
pub(crate) fn open_project(path: &Path) -> Result<Project> {
    Project::open(path).with_context(|| format!("opening project {}", path.display()))
}

pub(crate) fn open_for_icon(resolved: ProjectResolution) -> Result<Project> {
    let path = match resolved {
        ProjectResolution::Explicit(path)
        | ProjectResolution::Adjacent(path)
        | ProjectResolution::Checkout(path)
        | ProjectResolution::Recent(path) => path,
        ProjectResolution::Packaged(mut paths) if paths.len() == 1 => {
            paths.pop().context("missing packaged project")?
        }
        ProjectResolution::Packaged(_) | ProjectResolution::Choose => {
            bail!("choose the project for --generate-item-icon with --project DIR");
        }
    };
    open_project(&path)
}

fn flag_value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString> {
    args.next()
        .filter(|value| !value.is_empty() && !value.as_encoded_bytes().starts_with(b"--"))
        .with_context(|| format!("{flag} requires a value"))
}

fn text_value(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String> {
    flag_value(args, flag)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("{flag} requires Unicode text"))
}

fn set_option<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<()> {
    ensure!(slot.is_none(), "{flag} was provided more than once");
    *slot = Some(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Launch> {
        Launch::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn project_flags_preserve_unicode_and_spaces() -> Result<()> {
        assert_eq!(parse(&[])?, Launch::Auto);
        assert_eq!(parse(&["--help"])?, Launch::Help);
        assert_eq!(
            parse(&[
                "--project",
                "Город с мостом",
                "--generate-item-icon",
                "apple"
            ])?,
            Launch::GenerateItemIcon {
                project: Some("Город с мостом".into()),
                id: "apple".into()
            }
        );
        assert_eq!(
            parse(&["--project", "Город с мостом"])?,
            Launch::Project("Город с мостом".into())
        );
        assert_eq!(
            parse(&["Город с мостом/project.ron"])?,
            Launch::Project("Город с мостом/project.ron".into())
        );
        assert_eq!(
            parse(&["Город с мостом"])?,
            Launch::Project("Город с мостом".into())
        );
        assert_eq!(
            parse(&[
                "--new-project",
                "Новая игра",
                "--name",
                "Маяк у моря",
                "--id",
                "seaside-lighthouse",
            ])?,
            Launch::NewProject {
                directory: "Новая игра".into(),
                name: "Маяк у моря".into(),
                id: Some("seaside-lighthouse".into()),
            }
        );
        Ok(())
    }

    #[test]
    fn headless_icon_resolves_a_manifest_and_does_not_require_a_chooser() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("Проект игры"), "Game", None)?;
        let opened = open_for_icon(ProjectResolution::Explicit(
            project.root().join("project.ron"),
        ))?;
        assert_eq!(opened.root(), project.root());
        let opened = open_for_icon(ProjectResolution::Packaged(vec![project.root().into()]))?;
        assert_eq!(opened.root(), project.root());
        assert!(open_for_icon(ProjectResolution::Choose).is_err());
        Ok(())
    }

    #[test]
    fn invalid_project_flags_are_reported_before_open_or_creation() {
        for (args, expected) in [
            (&["--project"][..], "requires a value"),
            (&["--new-project", "here"][..], "requires --name"),
            (&["--id", "hi"][..], "require --new-project"),
            (&["--project", "a", "--project", "b"][..], "more than once"),
            (&["--project", "a", "b"][..], "more than once"),
            (&["a", "b"][..], "more than once"),
            (
                &["--project", "a", "--new-project", "b", "--name", "Hi"][..],
                "mutually exclusive",
            ),
            (&["--something"][..], "unknown editor argument"),
        ] {
            let error = parse(args).expect_err("invalid arguments cannot reach project opening");
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}
