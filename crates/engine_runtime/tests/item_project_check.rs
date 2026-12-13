use std::{fs, path::Path, process::Command};

use anyhow::Result;
use engine_project::Project;

fn check(path: &Path) -> Result<std::process::Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_engine_runtime"))
        .args(["--check", "--project"])
        .arg(path)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()?)
}

#[test]
fn check_reports_catalog_assets_localization_and_scene_stacks() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = Project::create(temp.path().join("game"), "Item Report", None)?;
    let assets = project.assets_root();
    for dir in ["items", "prefabs"] {
        fs::create_dir_all(assets.join(dir))?;
    }
    let item = assets.join("items/log.item.ron");
    let icon = assets.join("items/log.png");
    let world = assets.join("prefabs/log.prefab.ron");
    fs::write(
        &item,
        r#"(name: "project-welcome", description: "interaction-use", icon: "items/log.png", world: "prefabs/log.prefab.ron", stack: 3)"#,
    )?;
    fs::write(
        &icon,
        include_bytes!("../../shared/terrain_fixtures/probe.splat.png"),
    )?;
    fs::write(
        &world,
        r#"(version: 1, entities: [(uuid: "00000000-0000-0000-0000-000000000001", parent: None, components: {})])"#,
    )?;
    let valid = check(project.root())?;
    assert!(valid.status.success(), "{valid:?}");

    fs::write(
        &item,
        r#"(name: "missing-item-name", description: "interaction-use", icon: "items/log.png", world: "prefabs/log.prefab.ron", stack: 3)"#,
    )?;
    fs::write(icon, b"not an image")?;
    fs::remove_file(world)?;
    fs::write(
        assets.join("scenes/chest.ron"),
        r#"(version: 1, entities: [(uuid: "00000000-0000-0000-0000-000000000002", parent: None, components: {
            "Inventory": (stacks: [(id: "log", count: 4)]),
            "ItemPickup": (id: "missing-item", count: 1),
        })])"#,
    )?;
    let invalid = check(project.root())?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8(invalid.stdout)?;
    for line in [
        "log.item.ron",
        "en: missing item name localization key",
        "ru: missing item name localization key",
        "could not decode UI image",
        "world prefab prefabs/log.prefab.ron",
        "chest.ron",
        "Inventory stack 1: item \"log\" stack has 4 items, over the maximum of 3",
        "ItemPickup: item \"missing-item\" is not in the project catalog",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }
    Ok(())
}
