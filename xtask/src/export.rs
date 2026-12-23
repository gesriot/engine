use std::{
    env,
    ffi::OsString,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};
use engine_package::{Destination, PackageError, TARGET, export_game, utc_date};
use engine_project::Project;

use crate::ExportOptions;

pub(crate) fn export(options: ExportOptions) -> Result<PathBuf> {
    let project = Project::open(options.project).context("validating the source project")?;
    let destination =
        Destination::for_game(&project, &options.out, options.force).map_err(suggest_force)?;
    let checkout = checkout()?;
    let commit = engine_commit(&checkout)?;
    let [runtime] = build_release(
        &checkout,
        &[
            "--package",
            "engine_runtime",
            "--features",
            "export-launcher",
        ],
        ["engine_runtime_export"],
    )?;
    export_game(
        &project,
        &destination,
        &runtime,
        &commit,
        &utc_date(SystemTime::now()),
        &mut || true,
    )?;
    Ok(destination.path().to_owned())
}

pub(crate) fn suggest_force(error: PackageError) -> anyhow::Error {
    let exists = matches!(error, PackageError::Exists(_));
    let error = anyhow::Error::from(error);
    if exists {
        error.context("use --force to replace a previous package")
    } else {
        error
    }
}

pub(crate) fn engine_commit(checkout: &Path) -> Result<String> {
    let result = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(checkout)
        .output()
        .context("running git to identify the engine build")?;
    ensure!(
        result.status.success(),
        "identifying the engine commit failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let commit = String::from_utf8(result.stdout)?.trim().to_owned();
    let changes = Command::new("git")
        .args([
            "diff",
            "--quiet",
            "HEAD",
            "--",
            "Cargo.toml",
            "Cargo.lock",
            "crates",
            "xtask",
        ])
        .current_dir(checkout)
        .status()
        .context("checking for engine source changes")?;
    match changes.code() {
        Some(0) => Ok(commit),
        Some(1) => Ok(format!("{commit}-dirty")),
        _ => bail!("git could not determine whether engine source has local changes"),
    }
}

pub(crate) fn checkout() -> Result<PathBuf> {
    locate_checkout(&env::current_dir()?, &env::current_exe()?)
        .context("run xtask from the engine source checkout")
}

fn locate_checkout(cwd: &Path, executable: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .chain(executable.parent().into_iter().flat_map(Path::ancestors))
        .find(|path| {
            path.join("Cargo.toml").is_file()
                && path.join("project.ron").is_file()
                && path.join("xtask/Cargo.toml").is_file()
                && path.join("crates/engine_project/Cargo.toml").is_file()
        })
        .map(Path::to_path_buf)
}

pub(crate) fn build_release<const N: usize>(
    checkout: &Path,
    selection: &[&str],
    binaries: [&str; N],
) -> Result<[PathBuf; N]> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    command
        .current_dir(checkout)
        .args(["build", "--locked", "--release", "--target", TARGET])
        .args(selection)
        .args(binaries.iter().flat_map(|bin| ["--bin", *bin]))
        .arg("--message-format=json")
        .stdout(Stdio::piped());
    if TARGET.contains("-apple-darwin") {
        command.env("MACOSX_DEPLOYMENT_TARGET", "14.2");
    }
    if TARGET.contains("-windows-msvc") {
        static_windows_crt(&mut command);
    }
    let mut cargo = command.spawn().context("building release binaries")?;
    let output = cargo
        .stdout
        .take()
        .context("capturing Cargo build output")?;
    let mut executables: [Option<PathBuf>; N] = std::array::from_fn(|_| None);
    for line in BufReader::new(output).lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            eprintln!("{line}");
            continue;
        };
        if message["reason"] == "compiler-artifact"
            && let Some(index) = binaries
                .iter()
                .position(|bin| message["target"]["name"] == *bin)
            && let Some(path) = message["executable"].as_str()
        {
            executables[index] = Some(PathBuf::from(path));
        } else if message["reason"] == "compiler-message"
            && let Some(diagnostic) = message["message"]["rendered"].as_str()
        {
            eprint!("{diagnostic}");
        }
    }
    ensure!(cargo.wait()?.success(), "the release build failed");
    for (binary, path) in binaries.into_iter().zip(&executables) {
        ensure!(path.is_some(), "Cargo did not report a {binary} executable");
    }
    Ok(executables.map(|path| path.expect("each release executable was reported")))
}

fn static_windows_crt(command: &mut Command) {
    // Match Cargo's precedence and preserve existing compiler flags. A clean
    // Windows install should not have to install the VC++ redistributable.
    const FLAG: &str = "-Ctarget-feature=+crt-static";
    let target_flags = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        TARGET.replace('-', "_").to_ascii_uppercase()
    );
    if let Some(mut flags) = env::var_os("CARGO_ENCODED_RUSTFLAGS") {
        if !flags.is_empty() {
            flags.push("\u{1f}");
        }
        flags.push(FLAG);
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
    } else if let Some((name, mut flags)) = ["RUSTFLAGS", &target_flags]
        .into_iter()
        .find_map(|name| env::var_os(name).map(|flags| (name, flags)))
    {
        if !flags.is_empty() {
            flags.push(" ");
        }
        flags.push(FLAG);
        command.env(name, flags);
    } else {
        command.args(["--config", &format!("target.{TARGET}.rustflags=[{FLAG:?}]")]);
    }
}

#[cfg(test)]
mod tests;
