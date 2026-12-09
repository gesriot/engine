use std::{path::Path, time::Duration};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key};
use engine_game::Simulation;
use engine_scene::{
    CameraComponent, ColliderComponent, ColliderShape, ComponentRegistry, DeserializeContext,
    Entity, RigidBodyComponent, Scene, SceneFile, Transform,
};
use glam::Vec3;

#[path = "../examples/support/main_scene.rs"]
mod main_scene;

#[test]
fn shipped_main_scene_matches_its_generator_byte_for_byte() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    assert_eq!(
        main_scene::generate(&root)?.to_ron()?.as_bytes(),
        include_bytes!("../../../assets/scenes/main.ron")
    );
    Ok(())
}

fn position(scene: &Scene, entity: Entity) -> Result<Vec3> {
    Ok(scene
        .component::<Transform>(entity)
        .context("scene entity has no Transform")?
        .position)
}

#[test]
fn shipped_level_runs_120_headless_ticks_and_player_stands_on_imported_floor() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(&root)?;
    let scene = SceneFile::read(&root.join("scenes/main.ron"))?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    let find = |name| -> Result<_> {
        scene
            .find_by_name(name)
            .with_context(|| format!("missing {name} in main scene"))
    };
    let player_id = find("Player")?;
    let camera_id = find("Chase camera")?;
    let floor_id = find("Courtyard floor")?;
    let level_id = find("demo_level")?;
    let cube_id = find("Vermilion cube")?;
    let mover_id = find("Blueprint mover")?;
    let entity = |id| -> Result<_> {
        scene
            .entity_by_uuid(id)
            .context("missing main scene entity")
    };
    let player = entity(player_id)?;
    let camera = entity(camera_id)?;
    let floor = entity(floor_id)?;
    let cube = entity(cube_id)?;
    let mover = entity(mover_id)?;
    let level = entity(level_id)?;
    let mut camera_traversal = Vec::new();
    let (camera_world, lens) = scene
        .first_render_camera(&mut camera_traversal)
        .context("runtime camera selection cannot find the chase camera")?;
    assert_eq!(
        lens,
        *scene
            .component::<CameraComponent>(camera)
            .context("missing camera lens")?
    );
    assert_eq!(
        camera_world.0.transform_point3(Vec3::ZERO),
        position(&scene, camera)?
    );
    assert_eq!(scene.parent(floor), Some(level));
    assert!(scene.component::<RigidBodyComponent>(level).is_none());
    assert!(scene.component::<RigidBodyComponent>(floor).is_none());
    let floor_collider = scene
        .component::<ColliderComponent>(floor)
        .context("missing imported floor collider")?;
    let ColliderShape::TriMesh {
        mesh,
        source_mesh_path: None,
    } = floor_collider.shape
    else {
        anyhow::bail!("imported floor should have a loaded TriMesh");
    };
    assert_eq!(
        assets
            .mesh_path(mesh)
            .context("missing floor mesh path")?
            .to_string(),
        "models/demo_level.glb#mesh0.0"
    );
    let y_before = position(&scene, cube)?.y;
    let x_mover_before = position(&scene, mover)?.x;
    drop(floor_collider);

    let mut simulation = Simulation::new(scene);
    let tick = Duration::from_nanos(16_666_667);
    for _ in 0..120 {
        simulation.tick(tick, &assets)?;
    }
    assert!(!simulation.is_script_faulted(player_id));
    assert!(!simulation.is_script_faulted(camera_id));
    assert!(!simulation.is_script_faulted(mover_id));

    let scene = simulation.scene();
    let player_position = position(scene, player)?;
    let camera_position = position(scene, camera)?;
    assert!(
        (player_position.y - 0.8).abs() < 0.035,
        "player must be resting on the floor: {player_position:?}"
    );
    assert!(
        position(scene, cube)?.y < y_before - 1.0,
        "authored dynamic prop did not fall"
    );
    let mover_settled = position(scene, mover)?;
    assert!(
        mover_settled.x > x_mover_before + 0.5,
        "generated OnUpdate hook must move the blueprint actor"
    );
    assert!(
        (camera_position - player_position).abs_diff_eq(Vec3::new(4.4, 5.4, 6.8), 0.035),
        "scripted chase camera must track the settled player: {camera_position:?} vs {player_position:?}"
    );
    let ground = simulation
        .physics()
        .raycast(player_position - Vec3::Y * 0.82, Vec3::NEG_Y, 0.18)
        .context("player's below-feet probe must hit the imported level")?;
    assert_eq!(ground.entity, floor);

    let mut input = InputState::default();
    input.press(Key::W);
    input.press(Key::Space);
    input.press(Key::J);
    for _ in 0..8 {
        simulation.tick_with_input(tick, &assets, &mut input)?;
    }
    let moved = position(simulation.scene(), player)?;
    assert!(
        moved.y > player_position.y + 0.25,
        "Space must jump from this TriMesh floor"
    );
    assert!(moved.z < player_position.z - 0.06, "W must move toward -Z");
    assert!(
        position(simulation.scene(), mover)?.y > mover_settled.y + 0.08,
        "J must trigger the generated blueprint's jump impulse"
    );
    Ok(())
}
