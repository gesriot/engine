mod dist;
mod export;

use std::{env, ffi::OsString, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

const USAGE: &str = "Usage: cargo run --locked -p xtask -- export --project DIR --out DIR [--force]\n       cargo run --locked -p xtask -- dist --out DIR [--zip] [--force]";

#[derive(Debug, PartialEq, Eq)]
struct ExportOptions {
    project: PathBuf,
    out: PathBuf,
    force: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct DistOptions {
    out: PathBuf,
    force: bool,
    zip: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Options {
    Export(ExportOptions),
    Dist(DistOptions),
}

fn options(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>> {
    let mut args = args.into_iter();
    let command = args.next();
    let distribution = match command.as_deref().and_then(|arg| arg.to_str()) {
        Some("export") => false,
        Some("dist") => true,
        None if command.is_none() => return Ok(None),
        Some("--help" | "-h") => return Ok(None),
        _ => bail!("{USAGE}"),
    };
    let (mut project, mut out, mut force, mut zip) = (None, None, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--force") => {
                ensure!(!force, "--force may be specified only once");
                force = true;
            }
            Some("--zip") if distribution => {
                ensure!(!zip, "--zip may be specified only once");
                zip = true;
            }
            Some(flag) if flag == "--out" || (flag == "--project" && !distribution) => {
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
            _ => bail!("unknown option {arg:?}\n{USAGE}"),
        }
    }
    let out = out.context("--out is required")?;
    Ok(Some(if distribution {
        Options::Dist(DistOptions { out, force, zip })
    } else {
        Options::Export(ExportOptions {
            project: project.context("--project is required")?,
            out,
            force,
        })
    }))
}

fn main() -> Result<()> {
    match options(env::args_os().skip(1))? {
        None => println!("{USAGE}"),
        Some(Options::Export(options)) => {
            let path = export::export(options)?;
            println!("Exported {}", dunce::simplified(&path).display());
        }
        Some(Options::Dist(options)) => {
            let (folder, archive) = dist::dist(options)?;
            println!("Packaged {}", dunce::simplified(&folder).display());
            if let Some(archive) = archive {
                println!("Archived {}", dunce::simplified(&archive).display());
            }
        }
    }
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
            Some(Options::Export(ExportOptions {
                project: "деревня".into(),
                out: "my builds".into(),
                force: true,
            }))
        );
        assert_eq!(
            parse(&["dist", "--zip", "--out", "my builds", "--force"])?,
            Some(Options::Dist(DistOptions {
                out: "my builds".into(),
                force: true,
                zip: true,
            })),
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
            &["export", "--project", "one", "--out", "dist", "--zip"],
            &["dist", "--project", "one", "--out", "dist"],
            &["dist", "--zip"],
            &["dist", "--out", "one", "--zip", "--zip"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        Ok(())
    }
}
