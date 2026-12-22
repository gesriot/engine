use std::{fs, time::Duration};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key};
use engine_gameplay::Fact;
use engine_scene::{
    CameraComponent, ColliderComponent, ColliderShape, Interactable, ScriptComponent, Tag,
    Transform,
};
use glam::{Quat, Vec3};

use super::*;
use crate::Simulation;

fn at(scene: &mut Scene, id: u128, position: Vec3) -> Result<Entity> {
    let entity = scene.spawn_with_uuid(Uuid::from_u128(id))?;
    scene.set_transform(
        entity,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    Ok(entity)
}

fn block(scene: &mut Scene, entity: Entity, is_sensor: bool) -> Result<()> {
    scene.set_collider(
        entity,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(0.14, 0.25, 0.12),
            },
            is_sensor,
            ..Default::default()
        },
    )?;
    Ok(())
}

#[test]
fn cone_visibility_reach_and_uuid_determine_interaction() -> Result<()> {
    let mut scene = Scene::new();
    let assets = AssetServer::new()?;
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_interactor(
        actor,
        Interactor {
            use_camera: false,
            ..Default::default()
        },
    )?;

    let body = at(&mut scene, 2, Vec3::new(0.0, 0.0, -0.1))?;
    scene.set_parent(body, Some(actor))?;
    block(&mut scene, body, false)?; // Own geometry must not hide the scene.

    let right = at(&mut scene, 12, Vec3::new(0.5, 0.0, -2.0))?;
    let left = at(&mut scene, 11, Vec3::new(-0.5, 0.0, -2.0))?;
    let hidden = at(&mut scene, 13, Vec3::new(0.0, 0.0, -1.3))?;
    let outside_cone = at(&mut scene, 9, Vec3::new(0.6, 0.0, 0.0))?;
    let outside_reach = at(&mut scene, 10, Vec3::new(0.0, 0.0, -0.5))?;
    for entity in [right, left, hidden, outside_cone, outside_reach] {
        scene.set_interactable(
            entity,
            Interactable {
                range: if entity == outside_reach { 0.3 } else { 2.5 },
                ..Default::default()
            },
        )?;
    }
    let target_collider = at(&mut scene, 3, Vec3::ZERO)?;
    scene.set_parent(target_collider, Some(left))?;
    block(&mut scene, target_collider, false)?; // This geometry belongs to the target.

    let wall = at(&mut scene, 4, Vec3::new(0.0, 0.0, -0.85))?;
    block(&mut scene, wall, false)?;
    let trigger = at(&mut scene, 5, Vec3::new(-0.34, 0.0, -1.5))?;
    block(&mut scene, trigger, true)?;
    scene.propagate_transforms();
    let mut physics = PhysicsWorld::new();
    physics.sync_in(&mut scene, &assets)?;

    let actor = scene.first_interactor().context("interaction actor")?;
    let target = |scene: &Scene, physics: &PhysicsWorld| {
        choose_target(scene, physics, None, actor).map(|selected| selected.target)
    };
    // Both reachable side candidates are visible. The left has a smaller UUID
    // although it was spawned after the right and sits behind a sensor.
    assert_eq!(target(&scene, &physics), scene.uuid(left));
    scene.despawn_recursive(wall)?;
    physics.sync_in(&mut scene, &assets)?;
    assert_eq!(target(&scene, &physics), scene.uuid(hidden));
    // A disabled one gives its place to the next best.
    scene.set_interactable_enabled(hidden, false)?;
    assert_eq!(target(&scene, &physics), scene.uuid(left));
    scene.set_interactable_enabled(hidden, true)?;
    assert_eq!(target(&scene, &physics), scene.uuid(hidden));
    Ok(())
}

#[test]
fn camera_aim_uses_view_orientation_but_actor_reach() -> Result<()> {
    let mut scene = Scene::new();
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_interactor(actor, Interactor::default())?;
    let camera = at(&mut scene, 2, Vec3::NEG_Z * 5.0)?;
    scene.set_transform(
        camera,
        Transform {
            position: Vec3::NEG_Z * 5.0,
            rotation: Quat::from_rotation_y(std::f32::consts::PI),
            ..Default::default()
        },
    )?;
    scene.set_camera(camera, CameraComponent::default())?;
    let target = at(&mut scene, 3, Vec3::Z)?;
    scene.set_interactable(target, Interactable::default())?;
    let physics = PhysicsWorld::new();
    let default_aim = scene.first_interactor().context("camera actor")?;
    assert_eq!(
        choose_target(&scene, &physics, None, default_aim).map(|selected| selected.target),
        scene.uuid(target)
    );
    scene.set_interactor(
        actor,
        Interactor {
            use_camera: false,
            ..Default::default()
        },
    )?;
    let forward_aim = scene.first_interactor().context("entity forward actor")?;
    assert_eq!(choose_target(&scene, &physics, None, forward_aim), None);
    Ok(())
}

#[test]
fn camera_ignores_a_closer_target_between_it_and_the_actor() -> Result<()> {
    let mut scene = Scene::new();
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_interactor(actor, Interactor::default())?;
    let camera = at(&mut scene, 2, Vec3::Z * 4.0)?;
    scene.set_camera(camera, CameraComponent::default())?;
    let behind = at(&mut scene, 3, Vec3::Z * 0.5)?;
    let ahead = at(&mut scene, 4, Vec3::NEG_Z)?;
    scene.set_interactable(behind, Interactable::default())?;
    scene.set_interactable(ahead, Interactable::default())?;
    let actor = scene.first_interactor().context("camera actor")?;
    let physics = PhysicsWorld::new();
    let target =
        |scene: &Scene| choose_target(scene, &physics, None, actor).map(|selected| selected.target);
    assert_eq!(target(&scene), scene.uuid(ahead));
    scene.despawn_recursive(ahead)?;
    assert_eq!(target(&scene), None);
    Ok(())
}

#[test]
fn held_or_repeated_key_delivers_only_the_edge_to_the_target_script() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join("scripts"))?;
    fs::write(
        root.path().join("scripts/target.luau"),
        r#"
        return {
            on_interact = function(self, actor)
                assert(actor == Scene.find_by_name("Player"))
                local current = Interaction.current()
                assert(current.target == self.entity)
                assert(current.verb == "interaction-use" and current.hint == "interaction-use-hint")
                State.add("edge_count", 1)
            end
        }
    "#,
    )?;
    let assets = AssetServer::with_root(root.path())?;
    let mut scene = Scene::new();
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_tag(actor, Tag("Player".into()))?;
    scene.set_interactor(actor, Interactor::default())?;
    let target = at(&mut scene, 2, Vec3::NEG_Z)?;
    scene.set_interactable(target, Interactable::default())?;
    scene.set_script(target, ScriptComponent::new("scripts/target.luau"))?;
    let mut sim = Simulation::new(scene);
    let mut input = InputState::default();
    // Eight-millisecond frames include frames with no fixed step as well as
    // frames with multiple scripted invocations before the next press.
    for _ in 0..12 {
        input.press(Key::E);
        sim.tick_with_input(Duration::from_millis(8), &assets, &mut input)?;
    }
    assert!(!sim.is_script_faulted(Uuid::from_u128(2)));
    assert_eq!(
        sim.context().game.facts.get("edge_count")?,
        Some(&Fact::Number(1.0))
    );
    input.release(Key::E);
    sim.tick_with_input(Duration::from_millis(8), &assets, &mut input)?;
    input.press(Key::E);
    sim.tick_with_input(Duration::from_millis(8), &assets, &mut input)?;
    assert_eq!(
        sim.context().game.facts.get("edge_count")?,
        Some(&Fact::Number(2.0))
    );
    Ok(())
}

#[test]
fn initial_substep_frame_already_checks_occlusion() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_interactor(actor, Interactor::default())?;
    let target = at(&mut scene, 2, Vec3::NEG_Z)?;
    scene.set_interactable(target, Interactable::default())?;
    let wall = at(&mut scene, 3, Vec3::NEG_Z * 0.5)?;
    block(&mut scene, wall, false)?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::from_millis(1), &assets)?;
    assert!(sim.interaction_target().is_none());
    sim.scene_mut().despawn_recursive(wall)?;
    sim.tick(Duration::from_millis(17), &assets)?;
    assert_eq!(
        sim.interaction_target().map(|selected| selected.target),
        Some(Uuid::from_u128(2))
    );
    Ok(())
}

#[test]
fn steep_camera_pitch_does_not_reject_high_targets_in_front_of_actor() -> Result<()> {
    let mut scene = Scene::new();
    let actor = at(&mut scene, 1, Vec3::ZERO)?;
    scene.set_interactor(actor, Interactor::default())?;
    let camera = at(&mut scene, 2, Vec3::ZERO)?;
    let rotation = Quat::from_rotation_x(-70.0_f32.to_radians());
    scene.set_transform(
        camera,
        Transform {
            position: rotation * Vec3::Z * 4.0,
            rotation,
            ..Default::default()
        },
    )?;
    scene.set_camera(camera, CameraComponent::default())?;
    let target = at(&mut scene, 3, Vec3::new(0.0, 0.8, -0.2))?;
    scene.set_interactable(target, Interactable::default())?;
    let config = scene.first_interactor().context("camera actor")?;
    assert_eq!(
        choose_target(&scene, &PhysicsWorld::new(), None, config).map(|selected| selected.target),
        scene.uuid(target)
    );
    Ok(())
}
