use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result};
use engine_gameplay::Fact;
use engine_scene::{
    CharacterController, ColliderComponent, ColliderShape, Entity, Interactor, Resident,
    RigidBodyComponent, RigidBodyKind, ScriptComponent, Tag, Transform, Waypoint,
};
use glam::Vec3;

use super::*;

const STEP: Duration = Duration::from_nanos(16_666_667);
const SCHEDULE: &str = "schedules/test.schedule.ron";
const ARRIVAL: &str = "scripts/resident.luau";

fn files(root: &Path) -> Result<()> {
    for subdir in ["scripts", "schedules", "dialogues"] {
        fs::create_dir_all(root.join(subdir))?;
    }
    fs::write(
        root.join(SCHEDULE),
        r#"(version: 1, entries: [
            (at: "08:00", point: "east", activity: "work"),
            (at: "12:00", point: "middle", activity: "lunch"),
            (at: "20:00", point: "west", activity: "sleep"),
        ])"#,
    )?;
    fs::write(
        root.join("schedules/counter.schedule.ron"),
        r#"(version: 1, entries: [
            (at: "08:00", point: "west", activity: "work"),
            (at: "20:00", point: "east", activity: "sleep"),
        ])"#,
    )?;
    fs::write(
        root.join(ARRIVAL),
        r#"
        return {
            on_arrive = function(self, point, activity)
                State.add("arrivals", 1)
                State.set("point", point)
                State.set("activity", activity or "manual")
            end,
        }
        "#,
    )?;
    Ok(())
}

pub(super) fn put(scene: &mut Scene, position: Vec3) -> Result<(Entity, Uuid)> {
    let entity = scene.spawn()?;
    scene.set_transform(
        entity,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    Ok((entity, scene.uuid(entity).context("fixture UUID")?))
}

pub(super) fn corridor(scene: &mut Scene) -> Result<()> {
    for (name, x) in [("west", -3.0), ("middle", 0.0), ("east", 3.0)] {
        let (entity, _) = put(scene, Vec3::X * x)?;
        scene.set_waypoint(entity, Waypoint { name: name.into() })?;
    }
    for (position, half_extents) in [
        (Vec3::new(0.0, -0.5, 0.0), Vec3::new(10.0, 0.5, 4.0)),
        (Vec3::new(0.0, 1.0, -1.25), Vec3::new(5.0, 1.0, 0.25)),
        (Vec3::new(0.0, 1.0, 1.25), Vec3::new(5.0, 1.0, 0.25)),
    ] {
        let (entity, _) = put(scene, position)?;
        scene.set_collider(
            entity,
            ColliderComponent {
                shape: ColliderShape::Cuboid { half_extents },
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

pub(super) fn resident(scene: &mut Scene, x: f32, schedule: &str) -> Result<(Entity, Uuid)> {
    let (entity, uuid) = put(scene, Vec3::new(x, 0.91, 0.0))?;
    scene.set_character_controller(entity, CharacterController::default())?;
    scene.set_resident(
        entity,
        Resident {
            schedule: schedule.to_owned(),
            speed: 2.0,
            arrival_radius: 0.20,
            walk_clip: None,
        },
    )?;
    scene.set_script(entity, ScriptComponent::new(ARRIVAL))?;
    Ok((entity, uuid))
}

fn pos(sim: &Simulation, entity: Entity) -> Result<Vec3> {
    sim.scene()
        .world_position_now(entity)
        .context("fixture position")
}

#[test]
fn residents_pass_head_on_in_a_two_meter_corridor_without_extra_arrivals() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    let (first, first_id) = resident(&mut scene, -3.0, SCHEDULE)?;
    let (second, second_id) = resident(&mut scene, 3.0, "schedules/counter.schedule.ron")?;
    let mut simulation = Simulation::new(scene);
    for _ in 0..360 {
        simulation.tick(STEP, &assets)?;
    }
    let a = pos(&simulation, first)?;
    let b = pos(&simulation, second)?;
    anyhow::ensure!(
        (a.x - 3.0).abs() < 0.25 && (b.x + 3.0).abs() < 0.25,
        "capsules stopped at {a:?}, {b:?}"
    );
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(2.0))
    );
    for uuid in [first_id, second_id] {
        assert!(!simulation.resident(uuid).context("live resident")?.moving);
    }
    for _ in 0..20 {
        simulation.tick(STEP, &assets)?;
    }
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(2.0))
    );
    Ok(())
}

#[test]
fn manual_goal_debounces_errors_and_fires_on_arrive_with_no_activity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    fs::write(
        temp.path().join(ARRIVAL),
        r#"
        return {
          on_start = function(self)
            assert(self.entity:resident().scheduled)
            assert(not self.entity:go_to("unknown"))
            assert(not self.entity:go_to("unknown"))
            assert(self.entity:go_to("middle"))
          end,
          on_arrive = function(self, point, activity)
            if point == "middle" then
                assert(activity == nil)
                State.add("manual_arrivals", 1)
                self.entity:follow_schedule()
            elseif point == "east" then
                assert(activity == "work")
                State.add("scheduled_arrivals", 1)
            end
          end,
        }
        "#,
    )?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    let (_, uuid) = resident(&mut scene, -3.0, SCHEDULE)?;
    let mut simulation = Simulation::new(scene);
    for _ in 0..320 {
        simulation.tick(STEP, &assets)?;
    }
    assert!(!simulation.is_script_faulted(uuid));
    assert_eq!(
        simulation.facts().get("manual_arrivals")?,
        Some(&Fact::Number(1.0))
    );
    assert_eq!(
        simulation.facts().get("scheduled_arrivals")?,
        Some(&Fact::Number(1.0))
    );
    assert!(
        simulation
            .resident(uuid)
            .context("live resident")?
            .scheduled
    );
    Ok(())
}

#[test]
fn the_active_speaker_stops_and_resumes_its_route() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    fs::write(
        temp.path().join("dialogues/test.dialogue.ron"),
        r#"(version: 1, start: "start", nodes: {
            "start": Say(text: None, next: Choices([(id: "bye", text: "bye", target: "end")]))
        })"#,
    )?;
    fs::write(
        temp.path().join(ARRIVAL),
        r#"
        return { on_start = function(self)
          assert(Dialogue.start("dialogues/test.dialogue.ron", self.entity))
        end, on_update = function(self)
          if Input.is_key_just_pressed("J") then Dialogue.finish() end
        end }
        "#,
    )?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    let (entity, uuid) = resident(&mut scene, -3.0, SCHEDULE)?;
    let (player, _) = put(&mut scene, Vec3::new(-4.0, 0.9, 0.0))?;
    scene.set_interactor(player, Interactor::default())?;
    let mut simulation = Simulation::new(scene);
    simulation.tick(STEP, &assets)?;
    assert!(!simulation.is_script_faulted(uuid));
    assert_eq!(
        simulation
            .dialogue()
            .context("started conversation")?
            .speaker,
        uuid
    );
    let at = pos(&simulation, entity)?;
    let rotation = |simulation: &Simulation| -> Result<_> {
        Ok(simulation
            .scene()
            .component::<Transform>(entity)
            .context("speaker pose")?
            .rotation)
    };
    let mut previous = rotation(&simulation)?;
    for _ in 0..120 {
        simulation.tick(STEP, &assets)?;
        let current = rotation(&simulation)?;
        assert!(current.angle_between(previous).to_degrees() <= 4.01);
        previous = current;
    }
    assert!((pos(&simulation, entity)?.x - at.x).abs() < 1e-4);
    assert!((rotation(&simulation)? * -Vec3::Z).dot(-Vec3::X) > 0.98);
    simulation.context_mut().input.press(Key::J);
    simulation.tick(STEP, &assets)?;
    assert!(simulation.dialogue().is_none());
    previous = rotation(&simulation)?;
    for _ in 0..50 {
        simulation.tick(STEP, &assets)?;
        let current = rotation(&simulation)?;
        assert!(current.angle_between(previous).to_degrees() <= 4.01);
        previous = current;
    }
    assert!(pos(&simulation, entity)?.x > at.x + 0.5);
    assert!((rotation(&simulation)? * -Vec3::Z).dot(Vec3::X) > 0.98);
    Ok(())
}

#[test]
fn explicit_advance_visits_only_the_current_schedule_entry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    let (entity, uuid) = resident(&mut scene, -3.0, SCHEDULE)?;
    let mut simulation = Simulation::new(scene);
    simulation.tick(STEP, &assets)?;
    simulation.context_mut().game.clock.advance(13.0)?;
    simulation.tick(Duration::ZERO, &assets)?;
    assert_eq!(simulation.clock().time().hour, 21);
    assert_eq!(
        simulation.resident(uuid).context("live resident")?.point,
        Some("west")
    );
    assert_eq!(pos(&simulation, entity)?.x, -3.0);
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(1.0))
    );
    assert_eq!(
        simulation.facts().get("activity")?,
        Some(&Fact::String("sleep".into()))
    );
    Ok(())
}

#[test]
fn scene_return_and_v3_roundtrip_preserve_current_intent_then_catch_up_after_clock_jump()
-> Result<()> {
    use engine_gameplay::SlotStore;
    use engine_project::Project;
    use engine_scene::{ComponentRegistry, SceneFile, SerializeContext};
    use engine_scripting::GameCommand;

    let temp = tempfile::tempdir()?;
    let project = Project::create(temp.path().join("game"), "Navigation", None)?;
    files(project.assets_root())?;
    let mut assets = AssetServer::with_root(project.assets_root())?;
    let mut street = Scene::new();
    corridor(&mut street)?;
    let (_, uuid) = resident(&mut street, -3.0, SCHEDULE)?;
    let (spawn, _) = put(&mut street, Vec3::ZERO)?;
    street.set_tag(spawn, Tag("Spawn".into()))?;
    let mut house = Scene::new();
    let (spawn, _) = put(&mut house, Vec3::ZERO)?;
    house.set_tag(spawn, Tag("Spawn".into()))?;
    SceneFile::from_scene(
        &house,
        &SerializeContext { assets: &assets },
        &ComponentRegistry::new(),
    )?
    .write_atomic(&assets.root().join("scenes/house.ron"))?;
    let store = SlotStore::new(temp.path().join("saves"), project.id().to_owned());
    let mut simulation = Simulation::for_project_with_slots(
        street,
        &project,
        Some(project.startup_scene().clone()),
        store.clone(),
    );
    for _ in 0..40 {
        simulation.tick(STEP, &assets)?;
    }
    let saved = simulation
        .scene()
        .entity_by_uuid(uuid)
        .and_then(|entity| simulation.scene().world_position_now(entity))
        .context("walking resident")?;
    assert!(saved.x > -2.0 && saved.x < 0.0);
    let clock = simulation.clock().snapshot();
    simulation.apply_game_command(
        GameCommand::Save {
            slot: "test".into(),
            label: None,
        },
        &mut assets,
    )?;
    // Slots of older versions also hold the links of waypoints.
    let slot = store.load("test")?;
    let mut text = String::new();
    for entry in fs::read_dir(temp.path().join("saves"))? {
        let path = entry?.path();
        let source = fs::read_to_string(&path)?;
        let name = r#""name": "middle","#;
        if source.contains(name) {
            text = source.replace(name, &format!("{name} \"links\": [\"{uuid}\"],"));
            fs::write(path, &text)?;
        }
    }
    assert!(text.contains("links"), "the slot was not found");
    assert_eq!(store.load("test")?.scenes.len(), slot.scenes.len());
    simulation.context_mut().game.clock.advance(12.0)?;
    simulation.apply_game_command(
        GameCommand::Load {
            slot: "test".into(),
        },
        &mut assets,
    )?;
    simulation.tick(Duration::ZERO, &assets)?;
    let actor = simulation
        .scene()
        .entity_by_uuid(uuid)
        .context("restored resident")?;
    assert_eq!(pos(&simulation, actor)?, saved);
    assert_eq!(simulation.clock().snapshot(), clock);
    assert_eq!(
        simulation
            .resident(uuid)
            .context("restored progress")?
            .point,
        Some("east")
    );
    assert_eq!(simulation.facts().get("arrivals")?, None);
    simulation.tick(STEP, &assets)?;
    assert!(
        pos(&simulation, actor)?.x > saved.x,
        "an agent already on an edge should continue forward after rebuilding its path"
    );

    let change = |path: &str| -> Result<_> {
        Ok(GameCommand::ChangeScene {
            path: path.parse()?,
            spawn: "Spawn".into(),
        })
    };
    simulation.apply_game_command(change("scenes/house.ron")?, &mut assets)?;
    simulation.context_mut().game.clock.advance(13.0)?;
    simulation.tick(Duration::ZERO, &assets)?;
    simulation.apply_game_command(change("scenes/main.ron")?, &mut assets)?;
    simulation.tick(Duration::ZERO, &assets)?;
    let actor = simulation
        .scene()
        .entity_by_uuid(uuid)
        .context("returned resident")?;
    assert_eq!(pos(&simulation, actor)?.x, -3.0);
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(1.0))
    );
    assert_eq!(
        simulation.resident(uuid).context("current schedule")?.point,
        Some("west")
    );
    simulation.tick(Duration::ZERO, &assets)?;
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(1.0))
    );
    Ok(())
}

pub(super) fn cross_wall(scene: &mut Scene) -> Result<Entity> {
    let (wall, _) = put(scene, Vec3::new(0.0, 1.0, 0.0))?;
    scene.set_collider(
        wall,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(0.25, 1.0, 1.0),
            },
            ..Default::default()
        },
    )?;
    Ok(wall)
}

#[test]
fn a_wall_across_the_corridor_is_walked_around() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    cross_wall(&mut scene)?;
    let (agent, uuid) = resident(&mut scene, -3.0, SCHEDULE)?;
    let mut simulation = Simulation::new(scene);
    let mut aside = 0.0_f32;
    for _ in 0..720 {
        simulation.tick(STEP, &assets)?;
        aside = aside.max(pos(&simulation, agent)?.z.abs());
    }
    assert!(aside > 1.7, "{aside}");
    assert!((pos(&simulation, agent)?.x - 3.0).abs() < 0.25);
    assert!(!simulation.resident(uuid).context("live resident")?.moving);
    assert_eq!(
        simulation.facts().get("arrivals")?,
        Some(&Fact::Number(1.0))
    );
    Ok(())
}

#[test]
fn blocked_resident_retries_without_teleporting_or_reporting_arrival() -> Result<()> {
    let temp = tempfile::tempdir()?;
    files(temp.path())?;
    let assets = AssetServer::with_root(temp.path())?;
    let mut scene = Scene::new();
    corridor(&mut scene)?;
    // The map knows nothing about bodies that may move.
    let wall = cross_wall(&mut scene)?;
    scene.set_rigid_body(
        wall,
        RigidBodyComponent {
            kind: RigidBodyKind::KinematicPositionBased,
            ..Default::default()
        },
    )?;
    let (agent, _) = resident(&mut scene, -3.0, SCHEDULE)?;
    let mut simulation = Simulation::new(scene);
    for _ in 0..660 {
        simulation.tick(STEP, &assets)?;
        assert!(pos(&simulation, agent)?.x < -0.5);
    }
    assert_eq!(simulation.facts().get("arrivals")?, None);
    Ok(())
}
