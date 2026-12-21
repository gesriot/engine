use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use engine_project::Project;
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    DistOptions,
    export::{
        Destination, TARGET, app_info, build_release, checkout, copy_project, engine_commit,
        is_link, metadata, utc_date,
    },
};

const MARKER: &str = ".engine-dist";
const PROJECTS: [&str; 2] = ["engine-demo", "village"];
const BINARIES: [&str; 2] = ["engine_editor", "engine_runtime"];
const APPS: [&str; 2] = ["EngineEditor", "EngineRuntime"];

pub(crate) fn dist(options: DistOptions) -> Result<(PathBuf, Option<PathBuf>)> {
    let checkout = checkout()?;
    let projects = [
        Project::open(&checkout)?,
        Project::open(checkout.join("examples/village"))?,
    ];
    let commit = engine_commit(&checkout)?;
    let destination = destination(&options, &projects, &commit)?;
    let archive = options.zip.then(|| destination.path.with_extension("zip"));
    if let Some(archive) = &archive {
        check_archive(
            archive,
            destination_name(&destination)?,
            &destination.marker,
            options.force,
        )?;
    }
    let binaries = build_release(
        &checkout,
        &["--package", "engine_editor", "--package", "engine_runtime"],
        BINARIES,
    )?;
    let untracked = untracked_files(&checkout)?;
    package(
        &projects,
        &untracked,
        &destination,
        &binaries,
        archive.as_deref(),
        options.force,
        &build_info(&commit, &utc_date(SystemTime::now())?),
    )?;
    Ok((destination.path, archive))
}

fn destination(
    options: &DistOptions,
    projects: &[Project; 2],
    commit: &str,
) -> Result<Destination> {
    let short = commit.get(..7).context("engine commit is too short")?;
    ensure!(
        short.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid engine commit"
    );
    let name = format!("engine-{short}-{TARGET}");
    let marker = format!("engine-dist-v1\ncommit={short}\ntarget={TARGET}\n");
    Destination::for_package(
        &options.out,
        &[&projects[0], &projects[1]],
        &name,
        MARKER,
        marker,
        options.force,
    )
}

fn destination_name(destination: &Destination) -> Result<&str> {
    destination
        .path
        .file_name()
        .and_then(OsStr::to_str)
        .context("distribution path has no UTF-8 package name")
}

fn build_info(commit: &str, date: &str) -> String {
    format!("Engine commit: {commit}\nTarget: {TARGET}\nDistribution date (UTC): {date}\n")
}

/// Local files in the checkout must not travel with the bundled projects.
fn untracked_files(checkout: &Path) -> Result<Vec<PathBuf>> {
    let result = Command::new("git")
        .args(["ls-files", "--others", "-z"])
        .args(["--", "assets", "locales", "fonts", "examples/village"])
        .current_dir(checkout)
        .output()
        .context("running git to find untracked project files")?;
    ensure!(
        result.status.success(),
        "listing untracked files failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let names = String::from_utf8(result.stdout).context("untracked file names")?;
    // Project roots are resolved, so a symlinked checkout must be too.
    let checkout = dunce::canonicalize(checkout).context("resolving the source checkout")?;
    Ok(names
        .split_terminator('\0')
        .map(|name| checkout.join(name))
        .collect())
}

fn package(
    projects: &[Project; 2],
    untracked: &[PathBuf],
    destination: &Destination,
    binaries: &[PathBuf; 2],
    archive_path: Option<&Path>,
    force: bool,
    build_info: &str,
) -> Result<()> {
    let staged = tempfile::Builder::new()
        .prefix(".engine-dist-")
        .tempdir_in(&destination.out)?;
    let root = staged.path().join("package");
    fs::create_dir(&root)?;
    for ((binary, app_name), source) in BINARIES.into_iter().zip(APPS).zip(binaries) {
        let (relative, plist) = app_layout(TARGET, binary, app_name);
        if let Some((relative, document)) = plist {
            let plist = root.join(relative);
            fs::create_dir_all(plist.parent().context("app metadata directory")?)?;
            fs::write(plist, document)?;
        }
        let target = root.join(relative);
        fs::create_dir_all(target.parent().context("launcher directory")?)?;
        fs::copy(source, &target)
            .with_context(|| format!("copying {} to {}", source.display(), target.display()))?;
    }
    for (project, id) in projects.iter().zip(PROJECTS) {
        let packaged = root.join("projects").join(id);
        copy_project(project, &packaged)?;
        for relative in untracked
            .iter()
            .filter_map(|path| path.strip_prefix(project.root()).ok())
        {
            let copy = packaged.join(relative);
            if copy.is_file() {
                eprintln!("skipping untracked {}", relative.display());
                fs::remove_file(&copy).with_context(|| format!("removing {}", copy.display()))?;
            }
        }
        Project::open(&packaged).with_context(|| format!("validating packaged project {id}"))?;
    }
    fs::write(root.join("BUILD.txt"), build_info)?;
    fs::write(
        root.join("ENGINE-LICENSE.txt"),
        include_str!("../../LICENSE"),
    )?;
    fs::write(
        root.join("THIRD_PARTY_NOTICES.md"),
        include_str!("../../THIRD_PARTY_NOTICES.md"),
    )?;
    fs::write(root.join(MARKER), &destination.marker)?;

    // A fixed-width, stored README keeps both sizes exact, including the
    // README's own bytes in the folder and archive counts.
    let readme_path = root.join("README.txt");
    fs::write(&readme_path, readme(0, archive_path.map(|_| 0)))?;
    let folder_bytes = folder_bytes(&root)?;
    fs::write(&readme_path, readme(folder_bytes, archive_path.map(|_| 0)))?;
    let name = destination_name(destination)?;
    let archive = if let Some(archive_path) = archive_path {
        check_archive(archive_path, name, &destination.marker, force)?;
        let mut archive = NamedTempFile::new_in(&destination.out)?;
        write_archive(archive.as_file_mut(), name, &root)?;
        let archive_bytes = archive.as_file().metadata()?.len();
        fs::write(&readme_path, readme(folder_bytes, Some(archive_bytes)))?;
        write_archive(archive.as_file_mut(), name, &root)?;
        ensure!(
            archive.as_file().metadata()?.len() == archive_bytes,
            "ZIP size changed while writing README.txt"
        );
        Some((archive, archive_path))
    } else {
        None
    };
    destination.publish(staged)?;
    if let Some((archive, archive_path)) = archive {
        publish_archive(archive, archive_path, name, &destination.marker, force)?;
    }
    Ok(())
}

fn app_layout(target: &str, binary: &str, app_name: &str) -> (PathBuf, Option<(PathBuf, String)>) {
    if target.contains("-apple-darwin") {
        let contents = PathBuf::from(format!("{app_name}.app/Contents"));
        let plist = app_info(
            binary,
            &format!("engine.dist.{}", binary.trim_start_matches("engine_")),
            app_name,
        );
        (
            contents.join("MacOS").join(binary),
            Some((contents.join("Info.plist"), plist)),
        )
    } else if target.contains("-windows-") {
        (format!("{binary}.exe").into(), None)
    } else {
        (binary.into(), None)
    }
}

fn folder_bytes(root: &Path) -> Result<u64> {
    let mut bytes = 0;
    for child in fs::read_dir(root)? {
        let child = child?;
        bytes += if child.file_type()?.is_dir() {
            folder_bytes(&child.path())?
        } else {
            child.metadata()?.len()
        };
    }
    Ok(bytes)
}

fn readme(folder_bytes: u64, archive_bytes: Option<u64>) -> String {
    let archive_en =
        archive_bytes.map_or_else(|| "not requested".into(), |bytes| bytes.to_string());
    let archive_ru = archive_bytes.map_or_else(|| "не запрошен".into(), |bytes| bytes.to_string());
    format!(
        "Engine portable distribution / Переносимая сборка движка\n\n\
        ENGLISH\n\
        Extract or copy the entire folder to a location you can write to.\n\
        Double-click engine_editor.exe or EngineEditor.app to edit a project,\n\
        or engine_runtime.exe or EngineRuntime.app to run it. Choose Engine Demo\n\
        or Alderbrook. On Linux use engine_editor or engine_runtime.\n\
        The programs work without the source checkout, Rust, Cargo, or internet.\n\
        The editor writes project files into projects/<id>/. Gameplay save slots\n\
        and player settings stay in the project's system data/settings folders.\n\
        The runtime writes runtime.log in the project's system data folder.\n\
        The editor writes editor.log and records recent projects in the engine's\n\
        system settings folder under Gesriot/Engine. Logs rotate to *.prev.log on the next launch.\n\
        System locations: %APPDATA% on Windows, ~/Library/Application Support\n\
        on macOS, XDG data/config folders on Linux. Slots are under saves/.\n\
        The executables are unsigned. Only if you trust this build, use\n\
        More info > Run anyway in SmartScreen (if your policy allows it),\n\
        or Open Anyway in Privacy & Security on macOS after the first attempt.\n\
        macOS 14.2 or newer is required.\n\
        Folder bytes: {folder_bytes:>20}\n\
        ZIP bytes:    {archive_en:>20}\n\n\
        РУССКИЙ\n\
        Распакуйте или скопируйте всю папку туда, где разрешена запись.\n\
        Дважды щёлкните engine_editor.exe или EngineEditor.app для редактирования,\n\
        engine_runtime.exe или EngineRuntime.app для игры. Выберите Engine Demo\n\
        или Alderbrook. В Linux запускайте engine_editor или engine_runtime.\n\
        Клон исходников, Rust, Cargo и интернет не нужны.\n\
        Редактор сохраняет файлы проекта в projects/<id>/. Игровые слоты и\n\
        настройки игрока остаются в системных каталогах проекта.\n\
        Рантайм пишет runtime.log в системный каталог данных проекта, редактор\n\
        пишет editor.log и список недавних проектов в настройки Gesriot/Engine.\n\
        При новом запуске предыдущий журнал переименовывается в *.prev.log.\n\
        Системные каталоги: %APPDATA% в Windows, ~/Library/Application Support\n\
        в macOS и каталоги XDG data/config в Linux. Слоты лежат в saves/.\n\
        Бинарники не подписаны. Если вы доверяете сборке, в SmartScreen выберите\n\
        «Подробнее» → «Выполнить в любом случае», если это разрешено политикой\n\
        ПК. В macOS после первой попытки откройте «Конфиденциальность и\n\
        безопасность» → «Всё равно открыть». Нужна macOS 14.2 или новее.\n\
        Папка, байт: {folder_bytes:>20}\n\
        ZIP, байт:   {archive_ru:>20}\n"
    )
}

fn write_archive(file: &mut File, name: &str, root: &Path) -> Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    let mut writer = ZipWriter::new(file);
    let prefix = format!("{name}/");
    writer.add_directory(&prefix, SimpleFileOptions::default())?;
    zip_children(&mut writer, &prefix, root)?;
    writer.finish()?;
    Ok(())
}

fn zip_children(writer: &mut ZipWriter<&mut File>, prefix: &str, folder: &Path) -> Result<()> {
    let mut children = fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    children.sort_by_key(fs::DirEntry::file_name);
    for child in children {
        let name = child.file_name();
        let filename = name.to_str().context("ZIP entry is not UTF-8")?;
        ensure!(
            !filename.contains(['\\', ':']),
            "ZIP entry name is not portable: {filename}"
        );
        let path = child.path();
        let info = fs::symlink_metadata(&path)?;
        ensure!(
            !is_link(&info),
            "refusing to archive linked file {}",
            path.display()
        );
        let options = SimpleFileOptions::default();
        let full = format!("{prefix}{filename}");
        if info.is_dir() {
            let prefix = format!("{full}/");
            writer.add_directory(&prefix, options)?;
            zip_children(writer, &prefix, &path)?;
        } else {
            ensure!(
                info.is_file(),
                "refusing to archive non-regular file {}",
                path.display()
            );
            #[cfg(unix)]
            let options = {
                use std::os::unix::fs::PermissionsExt;
                options.unix_permissions(info.permissions().mode())
            };
            let method = if filename == "README.txt" {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            };
            writer.start_file(
                full,
                options
                    .compression_method(method)
                    .large_file(info.len() >= u64::from(u32::MAX)),
            )?;
            io::copy(&mut File::open(&path)?, writer)?;
        }
    }
    Ok(())
}

fn check_archive(path: &Path, name: &str, marker: &str, force: bool) -> Result<bool> {
    let Some(info) = metadata(path)? else {
        return Ok(false);
    };
    ensure!(
        force,
        "{} already exists; use --force to replace the previous archive",
        path.display()
    );
    ensure!(
        info.is_file() && !is_link(&info),
        "refusing to replace a linked or non-file archive {}",
        path.display()
    );
    let verify = || -> Result<()> {
        let mut zip = ZipArchive::new(File::open(path)?)?;
        let entry = zip.by_name(&format!("{name}/{MARKER}"))?;
        ensure!(
            entry.size() == marker.len() as u64,
            "marker has incorrect size"
        );
        let mut bytes = Vec::new();
        entry
            .take(marker.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes == marker.as_bytes(),
            "marker does not match this distribution"
        );
        Ok(())
    };
    verify().with_context(|| {
        format!(
            "refusing to replace {}: no matching package marker in ZIP",
            path.display()
        )
    })?;
    Ok(true)
}

fn publish_archive(
    archive: NamedTempFile,
    path: &Path,
    name: &str,
    marker: &str,
    force: bool,
) -> Result<()> {
    let previous = if check_archive(path, name, marker, force)? {
        let dir = tempfile::tempdir_in(path.parent().context("archive output directory")?)?;
        fs::rename(path, dir.path().join("previous.zip"))?;
        Some(dir)
    } else {
        None
    };
    let install = (|| -> Result<()> {
        if let Some(previous) = &previous {
            check_archive(&previous.path().join("previous.zip"), name, marker, force)?;
        }
        archive
            .persist_noclobber(path)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    })();
    if let Err(error) = install {
        if let Some(previous) = previous {
            let backup = previous.path().join("previous.zip");
            // On Unix rename may clobber a concurrent creation. Backup and
            // output are on the same filesystem, so reserve with a hard link.
            if let Err(restore) = fs::hard_link(backup, path) {
                let saved = previous.keep().join("previous.zip");
                return Err(error.context(format!(
                    "restoring the previous ZIP failed ({restore}); backup at {}",
                    saved.display()
                )));
            }
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
