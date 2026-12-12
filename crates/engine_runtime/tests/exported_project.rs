#![cfg(all(feature = "export-launcher", target_os = "linux"))]

use std::{fs, process::Command};

use anyhow::Result;
use engine_project::Project;

#[test]
fn the_packaged_launcher_checks_its_own_project_from_another_working_directory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("moved export деревня");
    let project = Project::create(folder.join("project"), "Exported Village", Some("village"))?;
    let third_party = temp.path().join("unrelated directory");
    fs::create_dir(&third_party)?;
    fs::write(third_party.join("project.ron"), "not this project")?;
    let launcher = folder.join("village");
    fs::copy(env!("CARGO_BIN_EXE_engine_runtime_export"), &launcher)?;
    let data = temp.path().join("player data");
    let check = || {
        Command::new(&launcher)
            .arg("--check")
            .current_dir(&third_party)
            .env("XDG_DATA_HOME", &data)
            .output()
    };
    let output = check()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Project check passed: Exported Village")
    );
    let current_log = data.join("village/runtime.log");
    let previous_log = data.join("village/runtime.prev.log");
    let first_log = fs::read_to_string(&current_log)?;
    assert!(first_log.contains("Project check passed: Exported Village"));
    assert!(!previous_log.exists());

    let first_log = format!("{first_log}first launch only\n");
    fs::write(&current_log, &first_log)?;
    let output = check()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(previous_log)?, first_log);
    let second_log = fs::read_to_string(current_log)?;
    assert!(second_log.contains("Project check passed: Exported Village"));
    assert!(!second_log.contains("first launch only"));
    fs::remove_file(project.startup_scene_path())?;
    assert!(
        !check()?.status.success(),
        "the bundled asset tree must be used"
    );
    Ok(())
}
