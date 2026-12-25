use std::time::Duration;

use anyhow::{Context, Result};
use engine_project::exported_project;
use tempfile::TempDir;

use super::*;

struct Fixture {
    _temp: TempDir,
    project: Project,
    runtime: PathBuf,
    out: PathBuf,
}

fn write_file(path: &Path, text: &str) -> Result<()> {
    fs::create_dir_all(path.parent().context("fixture file has a parent")?)?;
    Ok(fs::write(path, text)?)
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

    fn destination(&self, force: bool) -> crate::Result<Destination> {
        Destination::for_game(&self.project, &self.out, force)
    }

    fn package(&self, force: bool) -> crate::Result<PathBuf> {
        self.package_while(force, &mut || true)
    }

    fn package_while(
        &self,
        force: bool,
        keep_going: &mut dyn FnMut() -> bool,
    ) -> crate::Result<PathBuf> {
        let destination = self.destination(force)?;
        export_game(
            &self.project,
            &destination,
            &self.runtime,
            "a1b2c3",
            "2026-12-13",
            keep_going,
        )?;
        Ok(destination.path().to_owned())
    }

    fn launcher(&self, result: &Path) -> PathBuf {
        result.join(layout::game(TARGET, "village").program.executable())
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
        "assets/A.SETTINGS.tmp",
        "assets/scenes/main.recovered.ron",
        "assets/scenes/.tmp-abandoned",
        "locales/en/edit.ftl~",
        "fonts/font.ttf.swp",
    ] {
        write_file(&project.join(file), "not for export")?;
    }
    // Inside the assets the same names are the author's.
    let content = [
        "assets/scripts/target/aim.luau",
        "assets/scripts/saves/shrine.luau",
        "assets/prefabs/slot-helmet.prefab.ron",
        "assets/ui/settings.ron",
    ];
    for file in content {
        write_file(&project.join(file), file)?;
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
    let launcher = fixture.launcher(&output);
    assert_eq!(fs::read(&launcher)?, b"fixture-runtime");
    assert_eq!(
        fs::read_to_string(output.join("ENGINE-LICENSE.txt"))?,
        include_str!("../../../LICENSE")
    );
    assert_eq!(
        fs::read_to_string(output.join("BUILD.txt"))?,
        format!("Engine commit: a1b2c3\nTarget: {TARGET}\nExport date (UTC): 2026-12-13\n")
    );
    let copied = exported_project(&launcher).context("the runtime recognizes the export")?;
    assert_eq!(Project::open(&copied)?.id(), "village");
    for relative in terrain_files {
        assert_eq!(fs::read(copied.join(relative))?, relative.as_bytes());
    }
    for relative in content {
        assert_eq!(fs::read_to_string(copied.join(relative))?, relative);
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
        "assets/A.SETTINGS.tmp",
        "assets/scenes/main.recovered.ron",
        "assets/scenes/.tmp-abandoned",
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
    let destination = Destination::for_game(&project, &fixture.out, false)?;
    export_game(
        &project,
        &destination,
        &fixture.runtime,
        "a1b2c3",
        "2026-12-13",
        &mut || true,
    )?;
    let exported = exported_project(&fixture.launcher(destination.path())).context("export")?;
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
fn a_project_that_is_its_own_asset_folder_leaves_only_its_own_litter() -> Result<()> {
    let fixture = Fixture::new()?;
    let root = fixture.project.root();
    let manifest = fs::read_to_string(root.join("project.ron"))?;
    let whole = manifest.replace("asset_root: \"assets\"", "asset_root: \".\"");
    assert_ne!(manifest, whole);
    fs::write(root.join("project.ron"), whole)?;
    write_file(&root.join("target/private.bin"), "a build")?;
    write_file(&root.join("scripts/target/aim.luau"), "return {}")?;
    let project = Project::open(root)?;
    let copy = fixture.out.join("copy");
    copy_project(&project, &copy, &mut || true)?;
    assert!(copy.join("scripts/target/aim.luau").is_file());
    assert!(!copy.join("target").exists());
    Ok(())
}

#[test]
fn refuses_existing_or_unmarked_destinations_without_touching_neighbors() -> Result<()> {
    let fixture = Fixture::new()?;
    let destination = fixture.destination(false)?.path().to_owned();
    fs::create_dir(&destination)?;
    fs::write(destination.join("keep.txt"), "keep")?;
    let neighbor = fixture.out.join("neighbor");
    fs::write(&neighbor, "also keep")?;
    assert!(fixture.package(false).is_err());
    assert!(fixture.package(true).is_err());
    fs::write(destination.join(EXPORT_MARKER), "the wrong marker")?;
    assert!(matches!(
        fixture.package(true),
        Err(PackageError::Foreign { .. })
    ));
    assert!(matches!(
        previous_export(&fixture.project, &fixture.out),
        Err(PackageError::Foreign { .. })
    ));
    assert_eq!(fs::read_to_string(destination.join("keep.txt"))?, "keep");
    assert_eq!(fs::read_to_string(neighbor)?, "also keep");
    Ok(())
}

#[test]
fn force_only_replaces_a_marked_export_after_staging_succeeds() -> Result<()> {
    let fixture = Fixture::new()?;
    assert!(!previous_export(&fixture.project, &fixture.out)?.1);
    assert!(!fixture.out.exists(), "a question must not create folders");
    let result = fixture.package(false)?;
    assert_eq!(
        previous_export(&fixture.project, &fixture.out)?,
        (result.clone(), true)
    );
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
        fs::read_to_string(fixture.launcher(&result))?,
        "updated binary"
    );
    assert_eq!(fs::read_to_string(neighbor)?, "keep");
    Ok(())
}

#[test]
fn a_renamed_export_is_replaced_where_it_is() -> Result<()> {
    let fixture = Fixture::new()?;
    let first = fixture.package(false)?;
    let renamed = first.with_file_name("Деревня 40");
    fs::rename(&first, &renamed)?;
    fs::write(&fixture.runtime, "updated binary")?;
    assert_eq!(
        previous_export(&fixture.project, &renamed)?,
        (renamed.clone(), true)
    );
    let replace = |force| -> crate::Result<PathBuf> {
        let destination = Destination::for_game(&fixture.project, &renamed, force)?;
        let program = &fixture.runtime;
        export_game(
            &fixture.project,
            &destination,
            program,
            "a1b2c3",
            "2026-12-13",
            &mut || true,
        )?;
        Ok(destination.path().to_owned())
    };
    assert!(matches!(replace(false), Err(PackageError::Exists(_))));
    assert_eq!(replace(true)?, renamed);
    assert_eq!(
        fs::read_to_string(fixture.launcher(&renamed))?,
        "updated binary"
    );
    let left: Vec<_> = fs::read_dir(&fixture.out)?.collect::<Result<_, _>>()?;
    assert_eq!(left.len(), 1);
    assert!(!first.exists() && !renamed.join(format!("village-{TARGET}")).exists());
    Ok(())
}

#[test]
fn an_export_is_not_replaced_while_its_own_project_is_the_source() -> Result<()> {
    let fixture = Fixture::new()?;
    let package = fixture.package(false)?;
    let root = exported_project(&fixture.launcher(&package)).context("the project inside")?;
    let notes = root.join("design-notes.txt");
    fs::write(&notes, "by hand")?;
    let inside = Project::open(&root)?;
    for out in [&fixture.out, &package] {
        assert!(matches!(
            previous_export(&inside, out),
            Err(PackageError::Source { .. })
        ));
        assert!(Destination::for_game(&inside, out, true).is_err());
    }
    let elsewhere = fixture.out.join("elsewhere");
    assert!(Destination::for_game(&inside, &elsewhere, false).is_ok());
    assert_eq!(fs::read_to_string(&notes)?, "by hand");
    Ok(())
}

#[test]
fn rejects_output_directory_within_any_copied_tree() -> Result<()> {
    let fixture = Fixture::new()?;
    for root in [
        fixture.project.assets_root(),
        &fixture.project.root().join("fonts"),
    ] {
        assert!(Destination::for_game(&fixture.project, &root.join("dist"), false).is_err());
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
    fs::write(outside.join(EXPORT_MARKER), destination.marker())?;
    fs::write(outside.join("keep"), "private")?;
    symlink(&outside, destination.path())?;
    assert!(fixture.package(true).is_err());
    fs::remove_file(destination.path())?;
    fs::create_dir(destination.path())?;
    symlink(
        outside.join(EXPORT_MARKER),
        destination.path().join(EXPORT_MARKER),
    )?;
    assert!(fixture.package(true).is_err());
    fs::remove_dir_all(destination.path())?;
    symlink(&outside, fixture.project.assets_root().join("do-not-copy"))?;
    assert!(fixture.package(false).is_err());
    assert!(!destination.path().exists());
    assert_eq!(fs::read_to_string(outside.join("keep"))?, "private");
    Ok(())
}

#[test]
fn build_metadata_uses_utc_date_and_declares_minimum_macos() {
    assert_eq!(utc_date(UNIX_EPOCH), "1970-01-01");
    assert_eq!(
        utc_date(UNIX_EPOCH + Duration::from_secs(951_782_400)),
        "2000-02-29"
    );
    let game = layout::game(MAC, "village").program;
    let plist = game.info("Ольховый ручей & <Alderbrook>");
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
}

const MAC: &str = "aarch64-apple-darwin";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const LINUX: &str = "x86_64-unknown-linux-gnu";

#[test]
fn programs_lie_where_each_system_expects_them() {
    for (target, editor, runtime, opens) in [
        (
            MAC,
            "EngineEditor.app/Contents/MacOS/engine_editor",
            "EngineRuntime.app/Contents/MacOS/engine_runtime",
            "EngineRuntime.app",
        ),
        (
            WINDOWS,
            "engine_editor.exe",
            "engine_runtime.exe",
            "engine_runtime.exe",
        ),
        (LINUX, "engine_editor", "engine_runtime", "engine_runtime"),
    ] {
        let package = Path::new("деревня one");
        let program = Program::of_engine(target, RUNTIME);
        assert_eq!(program.executable(), Path::new(runtime));
        assert_eq!(program.opens(), Path::new(opens));
        assert_eq!(
            runtime_beside(&package.join(editor)),
            Some(package.join(runtime)),
            "{target}"
        );
    }
    let bundle = Program::of_engine(MAC, EDITOR).info("EngineEditor");
    assert!(bundle.contains("<string>engine.dist.editor</string>"));
}

#[test]
fn a_game_is_recognized_in_its_layout_on_each_system() -> Result<()> {
    let temp = tempfile::tempdir()?;
    for (target, opens) in [
        (MAC, "village.app"),
        (WINDOWS, "village.exe"),
        (LINUX, "village"),
    ] {
        let root = temp.path().join(target);
        let game = layout::game(target, "village");
        assert_eq!(game.program.opens(), Path::new(opens));
        let project = root.join(game.project);
        fs::create_dir_all(&project)?;
        fs::write(root.join(EXPORT_MARKER), "")?;
        assert_eq!(
            exported_project(&root.join(game.program.executable())),
            Some(project)
        );
    }
    Ok(())
}

#[test]
fn the_engine_revision_comes_from_the_package_of_the_editor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let editors = [
        "engine_editor",
        "EngineEditor.app/Contents/MacOS/engine_editor",
    ];
    for editor in editors {
        assert_eq!(package_commit(&root.join(editor)), None);
    }
    fs::write(
        root.join("BUILD.txt"),
        build_info("a1b2c3-dirty", "Distribution date", "2026-12-23"),
    )?;
    for editor in editors {
        assert_eq!(
            package_commit(&root.join(editor)).as_deref(),
            Some("a1b2c3-dirty")
        );
    }
    Ok(())
}

#[test]
fn stopping_or_failing_halfway_keeps_the_earlier_game_and_leaves_no_litter() -> Result<()> {
    let fixture = Fixture::new()?;
    let result = fixture.package(false)?;
    fs::write(result.join("earlier"), "works")?;
    let mut copied = 0;
    let stopped = fixture.package_while(true, &mut || {
        copied += 1;
        copied < 4
    });
    assert!(matches!(stopped, Err(PackageError::Stopped)));
    assert_eq!(copied, 4);
    // The manifest disappears in the middle of the work.
    let manifest = fixture.project.root().join("project.ron");
    let text = fs::read(&manifest)?;
    let broken = fixture.package_while(true, &mut || {
        let _ = fs::remove_file(&manifest);
        true
    });
    assert!(broken.is_err());
    fs::write(&manifest, text)?;
    assert_eq!(fs::read_to_string(result.join("earlier"))?, "works");
    assert_eq!(fs::read_dir(&fixture.out)?.count(), 1);
    fixture.package(true)?;
    assert!(!result.join("earlier").exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_game_in_use_is_named_and_stays_playable() -> Result<()> {
    let fixture = Fixture::new()?;
    let result = fixture.package(false)?;
    let program = fixture.launcher(&result);
    let running = fs::File::open(&program)?;
    fs::write(&fixture.runtime, "updated binary")?;
    let error = fixture.package(true).expect_err("the folder cannot move");
    assert!(matches!(error, PackageError::InUse { .. }), "{error}");
    assert!(error.to_string().contains("village-"), "{error}");
    assert_eq!(fs::read(&program)?, b"fixture-runtime");
    assert_eq!(fs::read_dir(&fixture.out)?.count(), 1);
    drop(running);
    fixture.package(true)?;
    assert_eq!(fs::read(&program)?, b"updated binary");
    Ok(())
}

#[cfg(windows)]
#[test]
fn the_mark_of_a_download_stays_out_of_the_game() -> Result<()> {
    let mark = |path: &Path| -> PathBuf {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        stream.into()
    };
    let fixture = Fixture::new()?;
    let scene = fixture.project.startup_scene_path();
    for file in [fixture.runtime.as_path(), scene] {
        fs::write(mark(file), "[ZoneTransfer]\r\nZoneId=3\r\n")?;
        fs::read(mark(file)).context("this disk keeps no marks")?;
    }

    let output = fixture.package(false)?;
    let program = fixture.launcher(&output);
    let copied = exported_project(&program).context("the exported project")?;
    let copied = copied.join(scene.strip_prefix(fixture.project.root())?);
    for file in [&program, &copied] {
        assert!(fs::exists(file)?, "{}", file.display());
        assert!(fs::read(mark(file)).is_err(), "{}", file.display());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_bundle_is_sealed_without_finder_tags_and_the_mark_of_a_download() -> Result<()> {
    use std::process::Command;

    let run = |program: &str, arguments: &[&str], path: &Path| -> Result<String> {
        let output = Command::new(program).args(arguments).arg(path).output()?;
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        anyhow::ensure!(output.status.success(), "{program} {arguments:?}: {text}");
        Ok(String::from_utf8(output.stdout)?)
    };
    let fixture = Fixture::new()?;
    let tag = format!("{:064}", 0).replacen("0000", "000C", 5);
    let mut write_tag = Command::new("/usr/bin/xattr");
    write_tag.args(["-wx", "com.apple.FinderInfo", &tag]);
    let scene = fixture.project.startup_scene_path();
    assert!(write_tag.arg(scene).status()?.success());
    let mut write_mark = Command::new("/usr/bin/xattr");
    write_mark.args(["-w", "com.apple.quarantine", "0083;0;Safari;"]);
    assert!(write_mark.arg(&fixture.runtime).status()?.success());

    let output = fixture.package(false)?;
    let bundle = game_program(&fixture.project, &output);
    run(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict"],
        &bundle,
    )?;
    let left = run("/usr/bin/xattr", &["-r"], &bundle)?;
    assert!(
        !left.contains("FinderInfo") && !left.contains("quarantine"),
        "{left}"
    );
    Ok(())
}
