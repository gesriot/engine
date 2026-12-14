use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result};
use engine_assets::{AssetPath, AssetServer};
use engine_core::{InputState, Key};
use engine_gameplay::SlotStore;
use engine_project::Project;
use engine_scene::{
    ComponentRegistry, DeserializeContext, MeshComponent, PrefabAsset, PrefabInstance, Scene,
    SceneFile, ScriptComponent, ScriptPropValue, Tag, Transform, Uuid, prefab_node_uuid,
};
use glam::Vec3;

use crate::{PrefabWatcher, Simulation};

#[path = "../examples/support/prefab_demo.rs"]
mod demo;

#[test]
fn prefab_demo_fixtures_round_trip_and_p_spawns_a_new_instance_after_the_hook() -> Result<()> {
    let project = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let root = project.assets_root();
    let (prefabs, source_scene) = demo::build(root)?;
    for (path, expected) in prefabs {
        assert_eq!(fs::read_to_string(root.join(path))?, expected.to_ron()?);
    }
    let address: AssetPath = demo::DEMO.parse()?;
    assert_eq!(
        fs::read_to_string(root.join(demo::DEMO))?,
        source_scene.to_ron()?
    );
    let mut assets = AssetServer::with_root(root)?;
    let scene = source_scene.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    for (instance, tint) in [(0x401, 4), (0x402, 5), (0x403, 7)] {
        let vane = prefab_node_uuid(Uuid::from_u128(instance), Uuid::from_u128(0x111));
        let entity = scene.entity_by_uuid(vane).context("projected vane")?;
        let mesh = scene
            .component::<MeshComponent>(entity)
            .context("vane mesh")?;
        assert_eq!(
            assets.material_path(mesh.material),
            Some(&format!("models/demo_level.glb#mat{tint}").parse()?)
        );
    }
    let count = scene.entity_count();
    let first = prefab_node_uuid(Uuid::from_u128(0x401), Uuid::from_u128(0x110));
    let second = prefab_node_uuid(Uuid::from_u128(0x402), Uuid::from_u128(0x110));
    let first_entity = scene.entity_by_uuid(first).context("first spinner")?;
    let second_entity = scene.entity_by_uuid(second).context("second spinner")?;
    assert_eq!(
        scene
            .component::<ScriptComponent>(first_entity)
            .context("first script")?
            .props
            .get("speed"),
        Some(&ScriptPropValue::Number(0.4))
    );
    assert_eq!(
        scene
            .component::<ScriptComponent>(second_entity)
            .context("second script")?
            .props
            .get("speed"),
        Some(&ScriptPropValue::Number(-2.0))
    );

    let directory = tempfile::tempdir()?;
    let store = SlotStore::new(directory.path().join("saves"), project.id().into());
    let mut simulation = Simulation::for_project_with_slots(scene, &project, Some(address), store);
    let mut input = InputState::default();
    let dt = Duration::from_millis(16);
    input.press(Key::P);
    simulation.tick_project_with_input(dt, &mut assets, &mut input)?;
    assert_eq!(simulation.scene().entity_count(), count + 3);
    let controller = simulation
        .scene()
        .find_by_name("Spawn controller (P)")
        .context("spawn script")?;
    assert!(!simulation.is_script_faulted(controller));
    let inserted = simulation
        .scene()
        .roots()
        .last()
        .copied()
        .context("new root")?;
    let inserted_uuid = simulation.scene().uuid(inserted).context("new root UUID")?;
    assert_ne!(inserted_uuid, first);
    assert_ne!(inserted_uuid, second);
    assert!(simulation.scene().prefab_instance(inserted_uuid).is_some());
    assert_eq!(
        simulation
            .scene()
            .component::<Transform>(inserted)
            .context("spawn position")?
            .position,
        Vec3::new(-1.5, 0.0, -3.0)
    );

    input.release(Key::P);
    simulation.tick_project_with_input(dt, &mut assets, &mut input)?;
    assert!(!simulation.is_script_faulted(inserted_uuid));
    assert!(
        simulation
            .scene()
            .component::<Transform>(inserted)
            .context("spawn rotation")?
            .rotation
            .y
            > 0.0
    );
    assert!(
        simulation
            .scene()
            .component::<Transform>(first_entity)
            .context("first rotation")?
            .rotation
            .y
            > 0.0
    );
    assert!(
        simulation
            .scene()
            .component::<Transform>(second_entity)
            .context("second rotation")?
            .rotation
            .y
            < 0.0
    );
    Ok(())
}

#[test]
fn hot_reload_keeps_last_good_asset_and_publishes_next_valid_source() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::create_dir(tmp.path().join("prefabs"))?;
    let disk = tmp.path().join("prefabs/marker.prefab.ron");
    let address: AssetPath = demo::MARKER.parse()?;
    let mut assets = AssetServer::with_root(tmp.path())?;
    let registry = ComponentRegistry::new();
    let mut author = Scene::new();
    let root = author.spawn()?;
    author.set_tag(root, Tag("Old marker".into()))?;
    let source = |author: &Scene| {
        engine_scene::PrefabAsset::from_subtree(
            author,
            root,
            &engine_scene::SerializeContext { assets: &assets },
            &registry,
        )
    };
    let original = source(&author)?;
    original.write_atomic(&disk)?;
    author.set_tag(root, Tag("New marker".into()))?;
    let edited = source(&author)?;
    let mut scene = Scene::new();
    let root = scene.instantiate_prefab(
        &original,
        PrefabInstance::new(Uuid::new_v4(), address, Transform::default()),
        None,
        &mut DeserializeContext::new(&mut assets),
        &registry,
    )?;
    let mut watcher = PrefabWatcher::default();
    assert_eq!(watcher.refresh(&mut scene, &mut assets), 0);
    fs::write(&disk, "not a prefab")?;
    watcher.reset();
    assert_eq!(watcher.refresh(&mut scene, &mut assets), 0);
    assert_eq!(
        scene
            .component::<Tag>(root)
            .context("old root stays live")?
            .0,
        "Old marker"
    );

    edited.write_atomic(&disk)?;
    watcher.reset();
    assert_eq!(watcher.refresh(&mut scene, &mut assets), 1);
    assert_eq!(
        scene
            .component::<Tag>(root)
            .context("same root after reload")?
            .0,
        "New marker"
    );
    assert_eq!(PrefabAsset::read(&disk)?, edited);

    let snapshot = SceneFile::from_scene_flattened(
        &scene,
        &engine_scene::SerializeContext { assets: &assets },
        &registry,
    )?;
    fs::remove_file(disk)?;
    let restored = snapshot.into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
    let root = restored
        .roots()
        .first()
        .copied()
        .context("restored flat root")?;
    assert_eq!(
        restored
            .component::<Tag>(root)
            .context("flattened root after asset removed")?
            .0,
        "New marker"
    );
    assert_eq!(restored.prefab_paths().count(), 0);
    Ok(())
}
