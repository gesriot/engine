use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, Metadata},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use engine_project::Project;
use tempfile::TempDir;

use crate::ExportOptions;

pub(crate) const TARGET: &str = env!("XTASK_TARGET");
const MARKER: &str = ".engine-export";
const RUNTIME_BIN: &str = "engine_runtime_export";
const PROJECT_FILES: &[&str] = &[
    "project.ron",
    "facts.ron",
    "ui.ron",
    "CREDITS.md",
    "LICENSE",
];
const PROJECT_DIRS: &[&str] = &["locales", "fonts"];

pub(crate) struct Destination {
    pub(crate) out: PathBuf,
    pub(crate) path: PathBuf,
    pub(crate) marker: String,
    marker_file: &'static str,
    force: bool,
}

impl Destination {
    fn new(project: &Project, out: &Path, force: bool) -> Result<Self> {
        let marker = format!(
            "engine-export-v1\nproject={}\ntarget={TARGET}\n",
            project.id()
        );
        Self::for_package(
            out,
            &[project],
            &format!("{}-{TARGET}", project.id()),
            MARKER,
            marker,
            force,
        )
    }

    pub(crate) fn for_package(
        out: &Path,
        projects: &[&Project],
        name: &str,
        marker_file: &'static str,
        marker: String,
        force: bool,
    ) -> Result<Self> {
        let out = canonical_output_path(out)?;
        for project in projects {
            check_outside_project(project, &out)?;
        }
        fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
        let path = out.join(name);
        let destination = Self {
            out,
            path,
            marker,
            marker_file,
            force,
        };
        destination.check_existing(&destination.path)?;
        Ok(destination)
    }

    fn check_existing(&self, path: &Path) -> Result<bool> {
        let Some(info) = metadata(path)? else {
            return Ok(false);
        };
        ensure!(
            self.force,
            "{} already exists; use --force to replace a previous package",
            path.display()
        );
        ensure!(
            info.is_dir() && !is_link(&info),
            "refusing to replace non-directory or linked destination {}",
            path.display(),
        );
        let marker = path.join(self.marker_file);
        ensure!(
            metadata(&marker)?.is_some_and(|info| {
                info.is_file() && !is_link(&info) && info.len() == self.marker.len() as u64
            }) && fs::read(&marker).is_ok_and(|bytes| bytes == self.marker.as_bytes()),
            "refusing to replace {}: no matching package marker",
            path.display(),
        );
        Ok(true)
    }

    pub(crate) fn publish(&self, staged: TempDir) -> Result<()> {
        let package = staged.path().join("package");
        let previous = staged.path().join("previous");
        let had_previous = self.check_existing(&self.path)?;
        if had_previous {
            fs::rename(&self.path, &previous)
                .with_context(|| format!("setting aside {}", self.path.display()))?;
        }
        let install = (|| {
            if had_previous {
                // Check the actual directory moved out, in case the destination
                // changed between the previous check and the rename.
                self.check_existing(&previous)?;
            }
            publish_new(&package, &self.path, self.marker_file)
        })();
        if let Err(error) = install {
            if had_previous && let Err(restore) = fs::rename(&previous, &self.path) {
                let backup = staged.keep().join("previous");
                return Err(error.context(format!(
                    "restoring the previous package failed ({restore}); kept its backup at {}",
                    backup.display(),
                )));
            }
            return Err(error);
        }
        staged
            .close()
            .context("removing the package staging directory")
    }
}

fn canonical_output_path(out: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(out)?;
    let mut missing = Vec::new();
    for ancestor in absolute.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(mut prefix) => {
                prefix.extend(missing.into_iter().rev());
                return Ok(prefix);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .with_context(|| format!("invalid output directory {}", out.display()))?,
                );
            }
            Err(error) => {
                return Err(error).with_context(|| format!("resolving {}", out.display()));
            }
        }
    }
    bail!("could not resolve output directory {}", out.display());
}

fn check_outside_project(project: &Project, out: &Path) -> Result<()> {
    for source in std::iter::once(project.assets_root())
        .map(Path::to_owned)
        .chain(
            PROJECT_DIRS
                .iter()
                .map(|directory| project.root().join(directory)),
        )
    {
        match fs::canonicalize(&source) {
            Ok(tree) => ensure!(
                !out.starts_with(&tree),
                "output directory {} is inside the exported project tree {}",
                out.display(),
                source.display(),
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("resolving {}", source.display()));
            }
        }
    }
    Ok(())
}

// create_dir is an exclusive reservation of the final name. In particular,
// rename on Unix must not silently overwrite an unrelated empty directory.
fn publish_new(staged: &Path, target: &Path, marker: &str) -> Result<()> {
    fs::create_dir(target).with_context(|| format!("reserving {}", target.display()))?;
    let result = (|| {
        for entry in fs::read_dir(staged)? {
            let entry = entry?;
            if entry.file_name() != marker {
                fs::rename(entry.path(), target.join(entry.file_name()))?;
            }
        }
        // An interrupted install is not marked as a completed export.
        fs::rename(staged.join(marker), target.join(marker))
    })();
    if let Err(error) = result {
        let cleanup = fs::remove_dir_all(target);
        return Err(error)
            .with_context(|| format!("installing package at {}", target.display()))
            .with_context(|| match cleanup {
                Ok(()) => "the incomplete package was removed".into(),
                Err(error) => format!("could not remove incomplete package: {error}"),
            });
    }
    Ok(())
}

pub(crate) fn export(options: ExportOptions) -> Result<PathBuf> {
    let project = Project::open(options.project).context("validating the source project")?;
    let destination = Destination::new(&project, &options.out, options.force)?;
    let checkout = checkout()?;
    let commit = engine_commit(&checkout)?;
    let executable = build_runtime(&checkout)?;
    let output = destination.path.clone();
    package(
        &project,
        destination,
        &executable,
        &commit,
        &utc_date(SystemTime::now())?,
    )?;
    Ok(output)
}

fn package(
    project: &Project,
    destination: Destination,
    runtime: &Path,
    commit: &str,
    date: &str,
) -> Result<()> {
    let staged = tempfile::Builder::new()
        .prefix(".engine-export-")
        .tempdir_in(&destination.out)?;
    let root = staged.path().join("package");
    fs::create_dir(&root)?;
    let (launcher, contents) = match TARGET {
        t if t.contains("-apple-darwin") => {
            let contents = root.join(format!("{}.app", project.id())).join("Contents");
            fs::create_dir_all(contents.join("MacOS"))?;
            fs::write(
                contents.join("Info.plist"),
                app_info(
                    project.id(),
                    &format!("engine.export.{}", project.id()),
                    project.name(),
                ),
            )?;
            (
                contents.join("MacOS").join(project.id()),
                contents.join("Resources"),
            )
        }
        t if t.contains("-windows-") => (root.join(format!("{}.exe", project.id())), root.clone()),
        _ => (root.join(project.id()), root.clone()),
    };
    fs::copy(runtime, &launcher)
        .with_context(|| format!("copying {} to {}", runtime.display(), launcher.display()))?;
    let packaged_project = contents.join("project");
    copy_project(project, &packaged_project)?;
    Project::open(&packaged_project).context("validating the staged project layout")?;
    fs::write(
        root.join("BUILD.txt"),
        format!("Engine commit: {commit}\nTarget: {TARGET}\nExport date (UTC): {date}\n"),
    )?;
    // A project may use its own license; the runtime distribution carries
    // the engine's MIT notice independently.
    fs::write(
        root.join("ENGINE-LICENSE.txt"),
        include_str!("../../LICENSE"),
    )?;
    fs::write(root.join(MARKER), &destination.marker)?;
    destination.publish(staged)
}

pub(crate) fn copy_project(project: &Project, into: &Path) -> Result<()> {
    fs::create_dir_all(into)?;
    let source = fs::canonicalize(project.root())?;
    let assets = fs::canonicalize(project.assets_root())?;
    let relative = assets.strip_prefix(&source).with_context(|| {
        format!(
            "asset root {} is not inside {}",
            assets.display(),
            source.display()
        )
    })?;
    if relative.as_os_str().is_empty() {
        // With asset_root = ".", the project explicitly declares its whole
        // directory as the asset tree, subject to the same exclusion policy.
        copy_source_tree(&source, into)?;
    } else {
        ensure!(
            !relative
                .components()
                .any(|component| excluded(component.as_os_str())),
            "the project's asset root {} is in a directory excluded from export",
            assets.display(),
        );
        copy_source_tree(&assets, &into.join(relative))?;
        for name in PROJECT_FILES.iter().chain(PROJECT_DIRS) {
            let entry = source.join(name);
            if metadata(&entry)?.is_some() {
                copy_source_tree(&entry, &into.join(name))?;
            }
        }
    }

    // The theme can explicitly name project fonts outside fonts/ or the
    // asset tree. Read through the normal theme loader's path sandbox, and
    // copy only those declared files rather than their surrounding directories.
    let (theme, fonts, report) = engine_localization::load_theme(&source);
    ensure!(
        report.is_ok(),
        "invalid project theme: {}",
        report
            .diagnostics()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
    );
    if !theme.fonts.is_empty() {
        for (relative, bytes) in fonts {
            let relative = Path::new(&relative);
            ensure!(
                !relative
                    .components()
                    .any(|component| excluded(component.as_os_str())),
                "theme font {} is in a path excluded from export",
                relative.display(),
            );
            let to = into.join(relative);
            if !to.exists() {
                fs::create_dir_all(to.parent().context("project font path has no parent")?)?;
                fs::write(&to, bytes).with_context(|| format!("writing {}", to.display()))?;
            }
        }
    }
    Ok(())
}

fn copy_source_tree(from: &Path, to: &Path) -> Result<()> {
    let info = fs::symlink_metadata(from).with_context(|| format!("reading {}", from.display()))?;
    ensure!(
        !is_link(&info),
        "refusing to export symbolic link or reparse point {}",
        from.display()
    );
    if info.is_dir() {
        fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            if !excluded(&name) {
                copy_source_tree(&entry.path(), &to.join(name))?;
            }
        }
    } else if info.is_file() {
        fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    } else {
        bail!("refusing to export non-regular file {}", from.display());
    }
    Ok(())
}

fn excluded(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git"
                | ".gitignore"
                | ".gitattributes"
                | "target"
                | "saves"
                | "settings.ron"
                | ".ds_store"
                | "thumbs.db"
        ) || (name.starts_with("slot-") && name.ends_with(".ron"))
            || name.starts_with(".tmp")
            || name.starts_with(".engine-export")
            || name.starts_with(".engine-dist")
            || name.ends_with(".tmp")
            || name.ends_with(".swp")
            || name.ends_with(".recovered.ron")
            || name.ends_with('~')
    })
}

pub(crate) fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("checking {}", path.display())),
    }
}

pub(crate) fn is_link(info: &Metadata) -> bool {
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

fn build_runtime(checkout: &Path) -> Result<PathBuf> {
    let [runtime] = build_release(
        checkout,
        &[
            "--package",
            "engine_runtime",
            "--features",
            "export-launcher",
        ],
        [RUNTIME_BIN],
    )?;
    Ok(runtime)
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

pub(crate) fn utc_date(now: SystemTime) -> Result<String> {
    let mut days = now.duration_since(UNIX_EPOCH)?.as_secs() / 86_400;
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
    Ok(format!("{year:04}-{month:02}-{:02}", days + 1))
}

pub(crate) fn app_info(executable: &str, identifier: &str, name: &str) -> String {
    // The validated ID is ASCII, but the display name is arbitrary text.
    let name = name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>{executable}</string>
  <key>CFBundleIdentifier</key>
  <string>{identifier}</string>
  <key>CFBundleName</key>
  <string>{name}</string>
  <key>CFBundleDisplayName</key>
  <string>{name}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.2</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests;
