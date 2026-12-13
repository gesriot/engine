use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_project::Project;
use engine_scene::{
    ComponentRegistry, DeserializeContext, PrefabAsset, PrefabInstance, Scene, SceneFile,
    SerializeContext, Transform, Uuid,
};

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

#[test]
fn check_reports_unknown_equipment_slot_model_and_bone() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = Project::create(temp.path().join("game"), "Equipment Check", None)?;
    let manifest = project.root().join("project.ron");
    let mut source = fs::read_to_string(&manifest)?;
    source.insert_str(
        source
            .rfind(')')
            .expect("project manifest closes its struct"),
        "    equipment_slots: [\"hand_right\"],\n",
    );
    fs::write(manifest, source)?;
    let assets = project.assets_root();
    for dir in ["items", "prefabs", "models"] {
        fs::create_dir_all(assets.join(dir))?;
    }
    let item = assets.join("items/lantern.item.ron");
    let model = assets.join("prefabs/lantern.prefab.ron");
    fs::write(
        &model,
        r#"(version: 1, entities: [(uuid: "00000000-0000-0000-0000-000000000001", parent: None, components: {})])"#,
    )?;
    fs::write(
        assets.join("items/lantern.png"),
        include_bytes!("../../shared/terrain_fixtures/probe.splat.png"),
    )?;
    fs::write(
        assets.join("models/skinned_townsfolk.glb"),
        include_bytes!("../../../assets/models/skinned_townsfolk.glb"),
    )?;
    fs::write(
        assets.join("scenes/carrier.ron"),
        r#"(version: 1, entities: [(uuid: "00000000-0000-0000-0000-000000000002", parent: None, components: {
            "Animator": {"model": Some("models/skinned_townsfolk.glb"), "skin": 0, "node": 0},
            "Equipment": {"slots": {"hand_right": {"id": "lantern"}}},
        })])"#,
    )?;
    let write_item = |slot: &str, model: &str, bone: &str| {
        fs::write(
            &item,
            format!(
                r#"(name: "project-welcome", description: "interaction-use", icon: "items/lantern.png",
                    world: "prefabs/lantern.prefab.ron", stack: 1,
                    equip: Some((slot: "{slot}", model: "{model}", bone: "{bone}")))"#
            ),
        )
    };
    write_item("hand_right", "prefabs/lantern.prefab.ron", "right.hand")?;
    let valid = check(project.root())?;
    assert!(valid.status.success(), "{valid:?}");

    for (slot, model, bone, message, file) in [
        (
            "belt",
            "prefabs/lantern.prefab.ron",
            "right.hand",
            "unknown equipment slot \"belt\"",
            "lantern.item.ron",
        ),
        (
            "hand_right",
            "prefabs/missing.prefab.ron",
            "right.hand",
            "equip model prefab",
            "lantern.item.ron",
        ),
        (
            "hand_right",
            "prefabs/lantern.prefab.ron",
            "missing.bone",
            "unknown bone \"missing.bone\"",
            "carrier.ron",
        ),
    ] {
        write_item(slot, model, bone)?;
        let invalid = check(project.root())?;
        assert_eq!(invalid.status.code(), Some(1));
        let stdout = String::from_utf8(invalid.stdout)?;
        assert!(
            stdout.contains(message) && stdout.contains(file),
            "{stdout}"
        );
    }

    // Removing only the Animator from an instance also invalidates the
    // inherited Equipment. Check the effective components, not each override
    // in isolation.
    write_item("hand_right", "prefabs/lantern.prefab.ron", "right.hand")?;
    let path = "prefabs/carrier.prefab.ron".parse()?;
    fs::copy(
        assets.join("scenes/carrier.ron"),
        assets.join("prefabs/carrier.prefab.ron"),
    )?;
    let registry = ComponentRegistry::new();
    let mut server = AssetServer::with_root(assets)?;
    let mut scene = Scene::new();
    let carrier = PrefabAsset::load(&path, assets)?;
    let entity = scene.instantiate_prefab(
        &carrier,
        PrefabInstance::new(Uuid::new_v4(), path, Transform::default()),
        None,
        &mut DeserializeContext::new(&mut server),
        &registry,
    )?;
    let uuid = scene.uuid(entity).context("carrier UUID")?;
    scene.remove_animator(entity)?;
    assert!(
        scene
            .capture_prefab_instance(uuid, &SerializeContext { assets: &server }, &registry)?
            .overrides
            .values()
            .any(|overrides| overrides.contains_key("Animator"))
    );
    SceneFile::from_scene(&scene, &SerializeContext { assets: &server }, &registry)?
        .write_atomic(&assets.join("scenes/instance.ron"))?;
    let invalid = check(project.root())?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8(invalid.stdout)?;
    for text in [
        "instance.ron",
        "prefab instance",
        "equipped items require an Animator",
    ] {
        assert!(stdout.contains(text), "{stdout}");
    }
    Ok(())
}
