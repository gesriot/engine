//! A game folder made by the packaging code, checked by the ordinary runtime.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Result, ensure};
use engine_package::{Destination, export_game};
use engine_project::Project;

const RUNTIME: &str = env!("CARGO_BIN_EXE_engine_runtime");

/// Export a project and move the folder, as a player would.
fn exported(project: &Path, temp: &Path) -> Result<PathBuf> {
    let project = Project::open(project)?;
    let destination = Destination::for_game(&project, &temp.join("builds"), false)?;
    export_game(
        &project,
        &destination,
        Path::new(RUNTIME),
        "a1b2c3",
        "2026-12-23",
        &mut || true,
    )?;
    let moved = temp.join("moved export деревня");
    fs::rename(destination.path(), &moved)?;
    Ok(moved)
}

fn passed(output: &Output, name: &str) -> Result<()> {
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{text}");
    ensure!(
        text.contains(&format!("Project check passed: {name}")),
        "{text}"
    );
    Ok(())
}

#[test]
fn an_exported_and_moved_alderbrook_passes_the_check_from_another_folder() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let village = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/village");
    let game = exported(&village, temp.path())?;
    let project = if cfg!(target_os = "macos") {
        game.join("village.app/Contents/Resources/project")
    } else {
        game.join("project")
    };
    // The launcher itself would write into the real save folder of Alderbrook.
    let output = Command::new(RUNTIME)
        .args(["--check", "--project"])
        .arg(project)
        .current_dir(temp.path())
        .output()?;
    passed(&output, "Alderbrook")
}

// Only Linux lets a test choose the data folder.
#[cfg(target_os = "linux")]
#[test]
fn the_launcher_finds_its_own_project_and_keeps_two_logs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    Project::create(&source, "Exported Village", Some("village"))?;
    let folder = exported(&source, temp.path())?;
    let third_party = temp.path().join("unrelated directory");
    fs::create_dir(&third_party)?;
    fs::write(third_party.join("project.ron"), "not this project")?;
    let data = temp.path().join("player data");
    let check = || {
        Command::new(folder.join("village"))
            .arg("--check")
            .current_dir(&third_party)
            .env("XDG_DATA_HOME", &data)
            .output()
    };
    passed(&check()?, "Exported Village")?;
    let current_log = data.join("village/runtime.log");
    let previous_log = data.join("village/runtime.prev.log");
    let first_log = fs::read_to_string(&current_log)?;
    assert!(first_log.contains("Project check passed: Exported Village"));
    assert!(!previous_log.exists());

    let first_log = format!("{first_log}first launch only\n");
    fs::write(&current_log, &first_log)?;
    passed(&check()?, "Exported Village")?;
    assert_eq!(fs::read_to_string(previous_log)?, first_log);
    let second_log = fs::read_to_string(current_log)?;
    assert!(second_log.contains("Project check passed: Exported Village"));
    assert!(!second_log.contains("first launch only"));
    fs::remove_file(folder.join("project/assets/scenes/main.ron"))?;
    assert!(
        !check()?.status.success(),
        "the bundled asset tree must be used"
    );
    Ok(())
}
