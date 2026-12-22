use std::{fs, process::Command};

use anyhow::Result;
use engine_project::Project;

#[test]
fn check_reports_marker_files_that_do_not_fit_their_model() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = Project::create(temp.path().join("game"), "Marker Report", None)?;
    let models = project.assets_root().join("models");
    fs::create_dir_all(&models)?;
    fs::write(
        models.join("walker.glb"),
        include_bytes!("../../../assets/models/skinned_townsfolk.glb"),
    )?;
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_engine_runtime"))
            .args(["--check", "--project"])
            .arg(project.root())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
    };
    let markers = models.join("walker.markers.ron");
    fs::write(
        &markers,
        r#"(version: 1, clips: {"walk": [(name: "step", time: 0.0), (name: "step", time: 0.5)]})"#,
    )?;
    let valid = check()?;
    assert!(valid.status.success(), "{valid:?}");

    fs::write(
        &markers,
        r#"(version: 1, clips: {"walk": [(name: "end", time: 0.5), (name: "", time: 9.0)], "swim": []})"#,
    )?;
    fs::write(models.join("nobody.markers.ron"), "(version: 1, clips: {})")?;
    let invalid = check()?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8(invalid.stdout)?;
    for line in [
        "walker.markers.ron",
        r#"unknown clip "swim"; available clips: idle, walk, attack, block, hurt, death"#,
        r#"marker 1 is named "end""#,
        "marker 2 has an empty name",
        r#"marker "" at 9 s is outside 0..=1 s"#,
        "nobody.markers.ron: there is no .glb or .gltf model of this name",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }
    Ok(())
}
