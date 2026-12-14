use std::time::Duration;

use super::*;

struct Fixture {
    _temp: TempDir,
    project: Project,
    runtime: PathBuf,
    out: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let project =
            Project::create(temp.path().join("test project"), "Village", Some("village"))?;
        let runtime = temp.path().join("example-runtime");
        let out = temp.path().join("my builds");
        fs::write(&runtime, b"fixture-runtime")?;
        Ok(Self {
            _temp: temp,
            project,
            runtime,
            out,
        })
    }

    fn destination(&self, force: bool) -> Result<Destination> {
        Destination::new(&self.project, &self.out, force)
    }

    fn package(&self, force: bool) -> Result<PathBuf> {
        let destination = self.destination(force)?;
        let result = destination.path.clone();
        package(
            &self.project,
            destination,
            &self.runtime,
            "a1b2c3",
            "2026-12-13",
        )?;
        Ok(result)
    }

    fn contents_and_launcher(&self, result: &Path) -> (PathBuf, PathBuf) {
        if cfg!(target_os = "macos") {
            let contents = result.join("village.app/Contents");
            (contents.join("Resources"), contents.join("MacOS/village"))
        } else {
            let executable = if cfg!(windows) {
                "village.exe"
            } else {
                "village"
            };
            (result.to_owned(), result.join(executable))
        }
    }
}

#[test]
fn copies_project_schema_only_and_skips_user_state_and_temporary_files() -> Result<()> {
    let fixture = Fixture::new()?;
    let project = fixture.project.root();
    for file in [
        "saves/slot-quick.ron",
        "settings.ron",
        ".git/config",
        "target/private.bin",
        "README.md",
        "assets/saves/slot-quick.ron",
        "assets/A.SETTINGS.tmp",
        "assets/settings.ron",
        "assets/scenes/main.recovered.ron",
        "assets/scenes/.tmp-abandoned",
        "assets/scenes/slot-stale.ron",
        "locales/en/edit.ftl~",
        "fonts/font.ttf.swp",
    ] {
        let path = project.join(file);
        fs::create_dir_all(path.parent().context("fixture file has a parent")?)?;
        fs::write(path, b"not for export")?;
    }
    fs::write(project.join("CREDITS.md"), "project credits")?;
    let terrain_files = [
        "assets/terrains/view.terrain.ron",
        "assets/terrains/view.height.png",
        "assets/terrains/view.splat.png",
    ];
    fs::create_dir(project.join("assets/terrains"))?;
    for relative in terrain_files {
        fs::write(project.join(relative), relative.as_bytes())?;
    }
    let output = fixture.package(false)?;
    let (contents, launcher) = fixture.contents_and_launcher(&output);
    assert_eq!(fs::read(launcher)?, b"fixture-runtime");
    assert_eq!(
        fs::read_to_string(output.join("ENGINE-LICENSE.txt"))?,
        include_str!("../../../LICENSE")
    );
    assert_eq!(
        fs::read_to_string(output.join("BUILD.txt"))?,
        format!("Engine commit: a1b2c3\nTarget: {TARGET}\nExport date (UTC): 2026-12-13\n")
    );
    let copied = contents.join("project");
    assert_eq!(Project::open(&copied)?.id(), "village");
    for relative in terrain_files {
        assert_eq!(fs::read(copied.join(relative))?, relative.as_bytes());
    }
    for relative in [
        "project.ron",
        "facts.ron",
        "ui.ron",
        "assets/scenes/main.ron",
        "locales/en/main.ftl",
        "fonts/OFL.txt",
        "CREDITS.md",
    ] {
        assert!(copied.join(relative).is_file(), "{relative}");
    }
    for relative in [
        "saves",
        "settings.ron",
        ".git",
        "target",
        "README.md",
        "assets/saves",
        "assets/A.SETTINGS.tmp",
        "assets/settings.ron",
        "assets/scenes/main.recovered.ron",
        "assets/scenes/.tmp-abandoned",
        "assets/scenes/slot-stale.ron",
        "locales/en/edit.ftl~",
        "fonts/font.ttf.swp",
    ] {
        assert!(!copied.join(relative).exists(), "{relative}");
    }
    Ok(())
}

#[test]
fn copies_manifest_asset_root_and_theme_fonts_without_new_source_tree() -> Result<()> {
    let fixture = Fixture::new()?;
    let root = fixture.project.root();
    fs::rename(root.join("assets"), root.join("game data"))?;
    let manifest = fs::read_to_string(root.join("project.ron"))?.replace("assets", "game data");
    fs::write(root.join("project.ron"), manifest)?;
    fs::create_dir(root.join("typography"))?;
    fs::copy(
        root.join("fonts/NotoSans-GameUI.ttf"),
        root.join("typography/body.ttf"),
    )?;
    fs::write(root.join("typography/not-referenced.txt"), "not a font")?;
    fs::write(root.join("ui.ron"), r#"(fonts: ["typography/body.ttf"],)"#)?;
    let project = Project::open(root)?;
    let destination = Destination::new(&project, &fixture.out, false)?;
    let path = destination.path.clone();
    package(
        &project,
        destination,
        &fixture.runtime,
        "a1b2c3",
        "2026-12-13",
    )?;
    let exported = fixture.contents_and_launcher(&path).0.join("project");
    assert_eq!(
        Project::open(&exported)?
            .assets_root()
            .file_name()
            .context("asset root")?,
        "game data"
    );
    assert!(exported.join("typography/body.ttf").is_file());
    assert!(!exported.join("typography/not-referenced.txt").exists());
    Ok(())
}

#[test]
fn refuses_existing_or_unmarked_destinations_without_touching_neighbors() -> Result<()> {
    let fixture = Fixture::new()?;
    let destination = fixture.destination(false)?.path;
    fs::create_dir(&destination)?;
    fs::write(destination.join("keep.txt"), "keep")?;
    let neighbor = fixture.out.join("neighbor");
    fs::write(&neighbor, "also keep")?;
    assert!(fixture.package(false).is_err());
    assert!(fixture.package(true).is_err());
    fs::write(destination.join(MARKER), "the wrong marker")?;
    assert!(fixture.package(true).is_err());
    assert_eq!(fs::read_to_string(destination.join("keep.txt"))?, "keep");
    assert_eq!(fs::read_to_string(neighbor)?, "also keep");
    Ok(())
}

#[test]
fn force_only_replaces_a_marked_export_after_staging_succeeds() -> Result<()> {
    let fixture = Fixture::new()?;
    let result = fixture.package(false)?;
    fs::write(result.join("previous"), "old export")?;
    let neighbor = fixture.out.join("neighbor");
    fs::write(&neighbor, "keep")?;
    assert!(fixture.package(false).is_err());
    // A build/staging error must preserve an already working export.
    fs::remove_file(&fixture.runtime)?;
    assert!(fixture.package(true).is_err());
    assert!(result.join("previous").is_file());
    fs::write(&fixture.runtime, "updated binary")?;
    assert_eq!(fixture.package(true)?, result);
    assert!(!result.join("previous").exists());
    assert_eq!(
        fs::read_to_string(fixture.contents_and_launcher(&result).1)?,
        "updated binary"
    );
    assert_eq!(fs::read_to_string(neighbor)?, "keep");
    Ok(())
}

#[test]
fn rejects_output_directory_within_any_copied_tree() -> Result<()> {
    let fixture = Fixture::new()?;
    for root in [
        fixture.project.assets_root(),
        &fixture.project.root().join("fonts"),
    ] {
        assert!(Destination::new(&fixture.project, &root.join("dist"), false).is_err());
        assert!(!root.join("dist").exists());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn source_or_destination_symlinks_do_not_export_or_delete_external_files() -> Result<()> {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new()?;
    let outside = fixture.out.with_file_name("outside");
    fs::create_dir(&outside)?;
    let destination = fixture.destination(true)?;
    fs::write(outside.join(MARKER), &destination.marker)?;
    fs::write(outside.join("keep"), "private")?;
    symlink(&outside, &destination.path)?;
    assert!(fixture.package(true).is_err());
    fs::remove_file(&destination.path)?;
    fs::create_dir(&destination.path)?;
    symlink(outside.join(MARKER), destination.path.join(MARKER))?;
    assert!(fixture.package(true).is_err());
    fs::remove_dir_all(&destination.path)?;
    symlink(&outside, fixture.project.assets_root().join("do-not-copy"))?;
    assert!(fixture.package(false).is_err());
    assert!(!destination.path.exists());
    assert_eq!(fs::read_to_string(outside.join("keep"))?, "private");
    Ok(())
}

#[test]
fn build_metadata_uses_utc_date_and_declares_minimum_macos() -> Result<()> {
    assert_eq!(utc_date(UNIX_EPOCH)?, "1970-01-01");
    assert_eq!(
        utc_date(UNIX_EPOCH + Duration::from_secs(951_782_400))?,
        "2000-02-29"
    );
    let plist = app_info(
        "village",
        "engine.export.village",
        "Ольховый ручей & <Alderbrook>",
    );
    assert!(plist.contains("<key>LSMinimumSystemVersion</key>\n  <string>14.2</string>"));
    assert!(plist.contains("<key>CFBundleExecutable</key>\n  <string>village</string>"));
    assert!(
        plist.contains("<key>CFBundleIdentifier</key>\n  <string>engine.export.village</string>")
    );
    for key in ["CFBundleName", "CFBundleDisplayName"] {
        assert!(plist.contains(&format!(
            "<key>{key}</key>\n  <string>Ольховый ручей &amp; &lt;Alderbrook&gt;</string>"
        )));
    }
    Ok(())
}

#[test]
fn build_checkout_comes_from_cwd_or_the_running_executable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    fs::create_dir_all(root.join("xtask"))?;
    fs::create_dir_all(root.join("crates/engine_project"))?;
    for name in [
        "Cargo.toml",
        "project.ron",
        "xtask/Cargo.toml",
        "crates/engine_project/Cargo.toml",
    ] {
        fs::write(root.join(name), "placeholder")?;
    }
    let cwd = temp.path().join("outside");
    let exe = cwd.join("xtask");
    assert_eq!(locate_checkout(&cwd, &exe), None);
    assert_eq!(
        locate_checkout(&root.join("xtask"), &exe),
        Some(root.clone())
    );
    assert_eq!(
        locate_checkout(&cwd, &root.join("target/debug/xtask")),
        Some(root)
    );
    Ok(())
}
