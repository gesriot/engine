use std::{ffi::OsString, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};
use engine_project::Project;

const USAGE: &str = "\
Usage: engine_editor [--project DIR]
       engine_editor --new-project DIR --name NAME [--id ID]
       engine_editor --help";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Launch {
    Demo,
    Project(PathBuf),
    NewProject {
        directory: PathBuf,
        name: String,
        id: Option<String>,
    },
    Help,
}

impl Launch {
    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut args = args.into_iter();
        let (mut project, mut new_project, mut name, mut id) = (None, None, None, None);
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
                Some("--name") => {
                    set_option(&mut name, text_value(&mut args, "--name")?, "--name")?;
                }
                Some("--id") => {
                    set_option(&mut id, text_value(&mut args, "--id")?, "--id")?;
                }
                _ => bail!("unknown editor argument {flag:?}\n{USAGE}"),
            }
        }
        if let Some(directory) = new_project {
            ensure!(
                project.is_none(),
                "--project and --new-project are mutually exclusive"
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
        Ok(project.map_or(Self::Demo, |path| Self::Project(path.into())))
    }

    pub(crate) fn open(self) -> Result<Option<Project>> {
        let project = match self {
            Self::Help => {
                println!("{USAGE}");
                return Ok(None);
            }
            Self::Demo => Project::open_demo()?,
            Self::Project(path) => Project::open(path)?,
            Self::NewProject {
                directory,
                name,
                id,
            } => Project::create(directory, &name, id.as_deref())?,
        };
        Ok(Some(project))
    }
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
        assert_eq!(parse(&[])?, Launch::Demo);
        assert_eq!(parse(&["--help"])?, Launch::Help);
        assert_eq!(
            parse(&["--project", "Город с мостом"])?,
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
    fn invalid_project_flags_are_reported_before_open_or_creation() {
        for (args, expected) in [
            (&["--project"][..], "requires a value"),
            (&["--new-project", "here"][..], "requires --name"),
            (&["--id", "hi"][..], "require --new-project"),
            (&["--project", "a", "--project", "b"][..], "more than once"),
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
