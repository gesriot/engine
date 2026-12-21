use std::{io::Read, process::Command};

use tempfile::TempDir;

use super::*;

const COMMIT: &str = "5f74de1f4e5b43fb4672e957128134e59ea95949";

struct Fixture {
    _temp: TempDir,
    projects: [Project; 2],
    binaries: [PathBuf; 2],
    out: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let projects = [
            Project::create(
                temp.path().join("checkout"),
                "Engine Demo",
                Some(PROJECTS[0]),
            )?,
            Project::create(
                temp.path().join("checkout/examples/village"),
                "Alderbrook",
                Some(PROJECTS[1]),
            )?,
        ];
        for project in &projects {
            for path in [
                ".git/config",
                "target/private",
                "saves/slot-demo.ron",
                "settings.ron",
                "src/sensitive.rs",
                "assets/scenes/main.recovered.ron",
                "assets/models/my-scratch.glb",
            ] {
                let file = project.root().join(path);
                fs::create_dir_all(file.parent().context("fixture source file has parent")?)?;
                fs::write(file, "must not be packaged")?;
            }
        }
        let binaries = BINARIES.map(|binary| temp.path().join(binary));
        for binary in &binaries {
            fs::write(binary, b"fixture program")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(binary, fs::Permissions::from_mode(0o755))?;
            }
        }
        let out = temp.path().join("standalone copy");
        Ok(Self {
            _temp: temp,
            projects,
            binaries,
            out,
        })
    }

    fn destination(&self, force: bool) -> Result<Destination> {
        destination(
            &DistOptions {
                out: self.out.clone(),
                force,
                zip: false,
            },
            &self.projects,
            COMMIT,
        )
    }

    fn package(&self, force: bool, zip: bool) -> Result<(PathBuf, Option<PathBuf>)> {
        let destination = self.destination(force)?;
        let archive = zip.then(|| destination.path.with_extension("zip"));
        let untracked = self
            .projects
            .each_ref()
            .map(|project| project.root().join("assets/models/my-scratch.glb"));
        package(
            &self.projects,
            &untracked,
            &destination,
            &self.binaries,
            archive.as_deref(),
            force,
            &build_info(COMMIT, "2026-12-14"),
        )?;
        Ok((destination.path, archive))
    }
}

#[test]
fn packs_two_self_contained_projects_sizes_and_licenses() -> Result<()> {
    let fixture = Fixture::new()?;
    let (path, archive_path) = fixture.package(false, true)?;
    assert!(path.ends_with(format!("engine-5f74de1-{TARGET}")));
    let archive_path = archive_path.context("fixture requested a ZIP")?;
    assert_eq!(archive_path.parent(), path.parent());
    let mut zip = ZipArchive::new(File::open(&archive_path)?)?;
    let folder_name = path
        .file_name()
        .and_then(OsStr::to_str)
        .context("package name")?;
    for id in PROJECTS {
        let project = path.join("projects").join(id);
        assert_eq!(Project::open(&project)?.id(), id);
        for name in [
            "project.ron",
            "assets/scenes/main.ron",
            "locales/en/main.ftl",
            "fonts/OFL.txt",
        ] {
            assert!(project.join(name).is_file(), "{name}");
            assert!(
                zip.by_name(&format!("{folder_name}/projects/{id}/{name}"))
                    .is_ok()
            );
        }
        for name in [
            ".git",
            "target",
            "saves",
            "settings.ron",
            "src",
            "assets/scenes/main.recovered.ron",
            "assets/models/my-scratch.glb",
        ] {
            assert!(!project.join(name).exists(), "{name}");
            assert!(
                zip.by_name(&format!("{folder_name}/projects/{id}/{name}"))
                    .is_err()
            );
        }
    }
    for (binary, app) in BINARIES.into_iter().zip(APPS) {
        let (exe, _) = app_layout(TARGET, binary, app);
        assert_eq!(fs::read(path.join(&exe))?, b"fixture program");
        let mut archived = zip.by_name(&format!(
            "{folder_name}/{}",
            exe.to_string_lossy().replace('\\', "/")
        ))?;
        #[cfg(unix)]
        assert_eq!(
            archived.unix_mode().context("ZIP Unix permissions")? & 0o777,
            0o755
        );
        let mut contents = Vec::new();
        archived.read_to_end(&mut contents)?;
        assert_eq!(contents, b"fixture program");
    }
    assert!(fs::read_to_string(path.join("BUILD.txt"))?.contains(COMMIT));
    assert!(path.join("ENGINE-LICENSE.txt").is_file());
    assert!(path.join("THIRD_PARTY_NOTICES.md").is_file());
    let archive_bytes = fs::metadata(&archive_path)?.len();
    let readme_document = fs::read_to_string(path.join("README.txt"))?;
    assert_eq!(
        readme_document,
        readme(folder_bytes(&path)?, Some(archive_bytes))
    );
    let mut archived_readme = String::new();
    zip.by_name(&format!("{folder_name}/README.txt"))?
        .read_to_string(&mut archived_readme)?;
    assert_eq!(readme_document, archived_readme);
    Ok(())
}

#[test]
fn force_refuses_unmarked_folders_and_archives_preserving_neighbors() -> Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.destination(false)?.path;
    fs::create_dir(&path)?;
    fs::write(path.join("keep"), "unrelated folder")?;
    assert!(fixture.package(false, true).is_err());
    assert!(fixture.package(true, true).is_err());
    assert_eq!(fs::read_to_string(path.join("keep"))?, "unrelated folder");
    fs::remove_dir_all(&path)?;

    let archive = path.with_extension("zip");
    fs::write(&archive, "unrelated archive")?;
    assert!(fixture.package(false, true).is_err());
    assert!(fixture.package(true, true).is_err());
    assert_eq!(fs::read_to_string(&archive)?, "unrelated archive");
    assert!(!path.exists());
    fs::remove_file(&archive)?;

    let neighbor = fixture.out.join("keep");
    fs::write(&neighbor, "untouched")?;
    fixture.package(false, true)?;
    assert!(fixture.package(false, true).is_err());
    fs::write(path.join("old-build"), b"previous distribution")?;
    fs::write(&fixture.binaries[0], b"new executable")?;
    fixture.package(true, true)?;
    assert!(!path.join("old-build").exists());
    assert_eq!(fs::read_to_string(neighbor)?, "untouched");
    Ok(())
}

#[test]
fn macos_bundle_has_portable_names_and_minimum() -> Result<()> {
    for (binary, app) in BINARIES.into_iter().zip(APPS) {
        let (executable, plist) = app_layout("aarch64-apple-darwin", binary, app);
        assert_eq!(
            executable,
            PathBuf::from(format!("{app}.app/Contents/MacOS/{binary}"))
        );
        let (path, doc) = plist.context("macOS package metadata")?;
        assert_eq!(
            path,
            PathBuf::from(format!("{app}.app/Contents/Info.plist"))
        );
        assert!(doc.contains("<key>LSMinimumSystemVersion</key>\n  <string>14.2</string>"));
        assert!(doc.contains(&format!(
            "<key>CFBundleExecutable</key>\n  <string>{binary}</string>"
        )));
        assert!(doc.contains(&format!(
            "<key>CFBundleDisplayName</key>\n  <string>{app}</string>"
        )));
    }
    Ok(())
}

#[test]
#[ignore = "builds release editor and runtime for a full relocation smoke test"]
fn portable_runtime_checks_both_projects_from_a_foreign_working_directory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (path, _) = dist(DistOptions {
        out: temp.path().join("packages"),
        force: false,
        zip: false,
    })?;
    let foreign = temp.path().join("cwd");
    fs::create_dir(&foreign)?;
    let runtime = app_layout(TARGET, BINARIES[1], APPS[1]).0;
    let output = Command::new(path.join(runtime))
        .arg("--check")
        .current_dir(&foreign)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let transcript = format!("{stdout}\n{stderr}");
    for name in ["Engine Demo", "Alderbrook"] {
        assert!(
            transcript.contains(&format!("Project check passed: {name}")),
            "missing successful check for {name}: {transcript}"
        );
    }
    Ok(())
}
