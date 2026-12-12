mod export;

use std::{env, ffi::OsString, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

const USAGE: &str =
    "Usage: cargo run --locked -p xtask -- export --project DIR --out DIR [--force]";

#[derive(Debug, PartialEq, Eq)]
struct ExportOptions {
    project: PathBuf,
    out: PathBuf,
    force: bool,
}

fn options(args: impl IntoIterator<Item = OsString>) -> Result<Option<ExportOptions>> {
    let mut args = args.into_iter();
    let command = args.next();
    if command
        .as_deref()
        .is_none_or(|arg| arg == "--help" || arg == "-h")
    {
        return Ok(None);
    }
    ensure!(
        command.as_deref().is_some_and(|arg| arg == "export"),
        "{USAGE}"
    );
    let (mut project, mut out, mut force) = (None, None, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--force") => {
                ensure!(!force, "--force may be specified only once");
                force = true;
            }
            Some(flag @ ("--project" | "--out")) => {
                let slot = if flag == "--project" {
                    &mut project
                } else {
                    &mut out
                };
                ensure!(slot.is_none(), "{flag} may be specified only once");
                *slot = Some(
                    args.next()
                        .filter(|value| {
                            !value.is_empty() && !value.to_string_lossy().starts_with("--")
                        })
                        .with_context(|| format!("{flag} requires a directory"))?
                        .into(),
                );
            }
            _ => bail!("unknown export option {arg:?}\n{USAGE}"),
        }
    }
    Ok(Some(ExportOptions {
        project: project.context("--project is required")?,
        out: out.context("--out is required")?,
        force,
    }))
}

fn main() -> Result<()> {
    let Some(options) = options(env::args_os().skip(1))? else {
        println!("{USAGE}");
        return Ok(());
    };
    let path = export::export(options)?;
    println!("Exported {}", dunce::simplified(&path).display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paths_and_force_and_rejects_incomplete_requests() -> Result<()> {
        let parse = |args: &[&str]| options(args.iter().map(OsString::from));
        assert_eq!(
            parse(&[
                "export",
                "--out",
                "my builds",
                "--force",
                "--project",
                "деревня"
            ])?,
            Some(ExportOptions {
                project: "деревня".into(),
                out: "my builds".into(),
                force: true,
            })
        );
        assert!(parse(&["--help"])?.is_none());
        for args in [
            &["export", "--project", "--out", "dist"][..],
            &["export", "--out", "dist"],
            &[
                "export",
                "--project",
                "one",
                "--project",
                "two",
                "--out",
                "dist",
            ],
            &[
                "export",
                "--project",
                "one",
                "--out",
                "dist",
                "--force",
                "--force",
            ],
            &[
                "export",
                "--project",
                "one",
                "--out",
                "dist",
                "--target",
                "linux",
            ],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        Ok(())
    }
}
