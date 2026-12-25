use anyhow::{Context, Result};
use engine_gameplay::Fact;
use engine_scene::{
    ColliderComponent, ColliderShape, Entity, RigidBodyComponent, RigidBodyKind, Tag, Transform,
};

use super::*;

const DT: Duration = Duration::from_nanos(16_666_667);

struct Fixture {
    project: Project,
    assets: AssetServer,
    store: SlotStore,
    slots: PathBuf,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("game"), "Fixture", None)?;
        let slots = temp.path().join("isolated-saves");
        let store = SlotStore::new(slots.clone(), project.id().to_owned());
        let assets = AssetServer::with_root(project.assets_root())?;
        Ok(Self {
            project,
            assets,
            store,
            slots,
            _temp: temp,
        })
    }

    fn simulation(&self, scene: Scene) -> Simulation {
        Simulation::for_project_with_slots(
            scene,
            &self.project,
            Some(self.project.startup_scene().clone()),
            self.store.clone(),
        )
    }

    fn write_scene(&self, name: &str, scene: &Scene) -> Result<()> {
        SceneFile::from_scene(
            scene,
            &SerializeContext {
                assets: &self.assets,
            },
            &ComponentRegistry::new(),
        )?
        .write_atomic(&self.assets.root().join(name))?;
        Ok(())
    }
}

fn tagged(scene: &mut Scene, name: &str) -> Result<Entity> {
    let entity = scene.spawn()?;
    scene.set_tag(entity, Tag(name.to_owned()))?;
    Ok(entity)
}

fn change(path: &str, spawn: &str) -> Result<GameCommand> {
    Ok(GameCommand::ChangeScene {
        path: path.parse()?,
        spawn: spawn.to_owned(),
    })
}

fn save(slot: &str) -> GameCommand {
    GameCommand::Save {
        slot: slot.to_owned(),
        label: Some("Деревня, день 3".into()),
    }
}

fn load(slot: &str) -> GameCommand {
    GameCommand::Load {
        slot: slot.to_owned(),
    }
}

#[test]
fn changed_files_wait_until_the_host_watches_again() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut sim = f.simulation(Scene::new());
    let mut input = InputState::default();
    sim.set_watch_files(false);
    sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    write_item_fixture(&f, false)?;
    std::thread::sleep(Duration::from_millis(275));
    sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    assert!(sim.context().game.items.get("ribbon").is_none());
    sim.set_watch_files(true);
    sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    assert!(sim.context().game.items.get("ribbon").is_some());
    Ok(())
}

#[test]
fn project_clock_survives_scene_changes_and_new_game_resets_it() -> Result<()> {
    let mut f = Fixture::new()?;
    let manifest = f.project.root().join("project.ron");
    let source = fs::read_to_string(&manifest)?;
    fs::write(
        &manifest,
        source.replacen('(', r#"(clock: (day: 3, time: "15:30", scale: 12.5), "#, 1),
    )?;
    f.project = Project::open(f.project.root())?;
    let mut house = Scene::new();
    tagged(&mut house, "Arrival")?;
    f.write_scene("scenes/house.ron", &house)?;
    let mut simulation = f.simulation(Scene::new());
    let initial = ClockSnapshot {
        day: 3,
        seconds: (15.0 * 60.0 + 30.0) * 60.0,
        scale: 12.5,
    };
    assert_eq!(simulation.clock().snapshot(), initial);
    simulation.context_mut().game.clock.advance(15.0)?;
    let advanced = simulation.clock().snapshot();
    assert_eq!(advanced.day, 4);
    simulation.apply_game_command(change("scenes/house.ron", "Arrival")?, &mut f.assets)?;
    assert_eq!(simulation.clock().snapshot(), advanced);
    simulation.apply_game_command(GameCommand::NewGame, &mut f.assets)?;
    assert_eq!(simulation.clock().snapshot(), initial);
    Ok(())
}

#[test]
fn loading_restores_the_same_sky_light_and_unmodified_authored_pose() -> Result<()> {
    use engine_scene::{DayCycle, LightComponent};

    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    let sun = tagged(&mut scene, "Fixture sun")?;
    let id = scene.uuid(sun).context("fixture sun UUID")?;
    let authored = Transform {
        position: Vec3::new(1.0, 2.0, 3.0),
        rotation: glam::Quat::from_rotation_x(0.42),
        ..Default::default()
    };
    let light = LightComponent::directional();
    let cycle = DayCycle::default();
    scene.set_transform(sun, authored)?;
    scene.set_light(sun, light)?;
    scene.set_day_cycle(sun, cycle.clone())?;
    let mut simulation = f.simulation(scene);
    simulation
        .context_mut()
        .game
        .clock
        .advance(4.0 + 31.25 / 3600.0)?;
    let snapshot = simulation.clock().snapshot();
    let before = simulation.day_cycle_sample().context("daytime sample")?;
    simulation.apply_game_command(save("sky"), &mut f.assets)?;
    simulation.context_mut().game.clock.advance(12.0)?;
    let night = simulation.day_cycle_sample().context("nighttime sample")?;
    assert_ne!(before.direction, night.direction);
    assert_ne!(before.environment, night.environment);

    simulation.apply_game_command(load("sky"), &mut f.assets)?;
    let restored = simulation.day_cycle_sample().context("restored sample")?;
    assert_eq!(simulation.clock().snapshot(), snapshot);
    assert_eq!(restored.direction, before.direction);
    assert_eq!(restored.color, before.color);
    assert_eq!(restored.illuminance, before.illuminance);
    assert_eq!(restored.environment, before.environment);
    assert_eq!(restored.shadow_strength, before.shadow_strength);
    assert_eq!(restored.sun_weight, before.sun_weight);
    let restored_sun = simulation
        .scene()
        .entity_by_uuid(id)
        .context("restored sun")?;
    assert_eq!(
        *simulation
            .scene()
            .component::<Transform>(restored_sun)
            .context("authored transform")?,
        authored
    );
    assert_eq!(
        *simulation
            .scene()
            .component::<LightComponent>(restored_sun)
            .context("authored light")?,
        light
    );
    assert_eq!(
        *simulation
            .scene()
            .day_cycle(restored_sun)
            .context("authored day cycle")?,
        cycle
    );
    Ok(())
}

#[test]
fn absent_spawn_malformed_slot_and_foreign_slot_do_not_replace_the_world() -> Result<()> {
    let mut f = Fixture::new()?;
    f.write_scene("scenes/no-point.ron", &Scene::new())?;
    let mut street = Scene::new();
    let player = tagged(&mut street, "Street actor")?;
    let id = street.uuid(player).context("fixture actor UUID")?;
    let mut simulation = f.simulation(street);
    simulation
        .context_mut()
        .game
        .facts
        .set("guard_seen", Fact::Bool(true))?;
    assert!(matches!(
        simulation.apply_game_command(change("scenes/no-point.ron", "Arrival")?, &mut f.assets),
        Err(SimulationError::SpawnPoint { .. })
    ));
    assert!(
        simulation
            .apply_game_command(change("scenes/no-file.ron", "Arrival")?, &mut f.assets)
            .is_err()
    );
    assert!(
        simulation
            .apply_game_command(change("scenes/no-point.ron#bad", "Arrival")?, &mut f.assets)
            .is_err()
    );
    assert_eq!(simulation.scene_revision(), 0);

    simulation.apply_game_command(save("temporary"), &mut f.assets)?;
    assert_eq!(f.store.list()?[0].label.as_deref(), Some("Деревня, день 3"));
    let path = f.slots.join("slot-temporary.ron");
    let mut bad_scene = f.store.load("temporary")?;
    let mut invalid = bad_scene.scenes[&bad_scene.active_scene].clone();
    invalid.scene.version = 666;
    bad_scene
        .scenes
        .insert("scenes/broken-inactive.ron".into(), invalid);
    assert!(f.store.save("invalid-inactive", None, &bad_scene).is_err());
    let encoded = fs::read_to_string(&path)?;
    let old_version = encoded.replacen("version: 5,", "version: 999,", 1);
    assert_ne!(
        old_version, encoded,
        "the fixture must alter the slot header"
    );
    fs::write(&path, old_version)?;
    assert!(
        simulation
            .apply_game_command(load("temporary"), &mut f.assets)
            .is_err()
    );
    assert!(
        f.store.list()?.is_empty(),
        "slots with the wrong version are omitted"
    );
    simulation.apply_game_command(save("temporary"), &mut f.assets)?;

    let foreign = SlotStore::new(f.slots.clone(), "another-project".into());
    foreign.save("foreign", None, &f.store.load("temporary")?)?;
    assert!(
        simulation
            .apply_game_command(load("foreign"), &mut f.assets)
            .is_err()
    );
    fs::write(&path, b"not valid RON")?;
    assert!(
        simulation
            .apply_game_command(load("temporary"), &mut f.assets)
            .is_err()
    );
    assert_eq!(simulation.scene_revision(), 0);
    assert_eq!(simulation.visited_scenes().count(), 1);
    assert_eq!(simulation.scene().entity_by_uuid(id), Some(player));
    assert_eq!(
        simulation.facts().get("guard_seen")?,
        Some(&Fact::Bool(true))
    );
    Ok(())
}

#[test]
fn new_game_at_tick_boundary_discards_visited_scenes_and_script_state() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut source = Scene::new();
    tagged(&mut source, "Author street")?;
    f.write_scene("scenes/main.ron", &source)?;
    let mut house = Scene::new();
    tagged(&mut house, "Arrival")?;
    f.write_scene("scenes/house.ron", &house)?;
    let mut simulation = f.simulation(source);
    simulation.apply_game_command(change("scenes/house.ron", "Arrival")?, &mut f.assets)?;
    simulation
        .context_mut()
        .game
        .facts
        .set("house.item_taken", Fact::Bool(true))?;
    let game_state = StateValue::Table(vec![(
        StateValue::String("inventory".into()),
        StateValue::Number(1.0),
    )]);
    simulation
        .scripts
        .as_ref()
        .context("house state VM")?
        .restore_game_state(&game_state)?;
    assert_eq!(simulation.game_state_snapshot()?, game_state);
    assert_eq!(simulation.visited_scenes().count(), 2);
    simulation
        .context_mut()
        .game
        .commands
        .extend([GameCommand::NewGame, save("stale")]);
    assert_eq!(
        simulation
            .active_scene()
            .map(ToString::to_string)
            .as_deref(),
        Some("scenes/house.ron")
    );
    simulation.tick_project_with_input(
        Duration::ZERO,
        &mut f.assets,
        &mut InputState::default(),
    )?;
    assert!(simulation.scene().find_by_name("Author street").is_some());
    assert_eq!(simulation.active_scene(), Some(f.project.startup_scene()));
    assert_eq!(simulation.visited_scenes().count(), 1);
    assert_eq!(simulation.facts().get("house.item_taken")?, None);
    assert_eq!(simulation.game_state_snapshot()?, empty_state());
    assert!(
        f.store.list()?.is_empty(),
        "commands after replacement are discarded"
    );
    Ok(())
}

#[test]
fn scene_enter_precedes_update_and_only_runs_for_transitions() -> Result<()> {
    use engine_scene::ScriptComponent;

    let mut f = Fixture::new()?;
    fs::create_dir(f.assets.root().join("scripts"))?;
    fs::write(
        f.assets.root().join("scripts/arrival.luau"),
        r#"
        return {
            on_start = function(self)
                State.add("starts", 1)
            end,
            on_scene_enter = function(self, spawn)
                local x, y, z = spawn:get_world_position()
                State.add("enters", 1)
                self.entity:set_position(x, y, z)
            end,
            on_update = function(self)
                local x = self.entity:get_world_position()
                State.set("x_seen_in_update", x)
            end,
        }
        "#,
    )?;
    let scripted = |scene: &mut Scene, arrival_x: f32| -> Result<()> {
        let marker = tagged(scene, "Arrival")?;
        scene.set_transform(
            marker,
            Transform {
                position: Vec3::X * arrival_x,
                ..Default::default()
            },
        )?;
        let actor = tagged(scene, "Actor")?;
        scene.set_script(actor, ScriptComponent::new("scripts/arrival.luau"))?;
        Ok(())
    };
    let mut street = Scene::new();
    scripted(&mut street, 3.0)?;
    let mut house = Scene::new();
    scripted(&mut house, 7.0)?;
    f.write_scene("scenes/main.ron", &street)?;
    f.write_scene("scenes/house.ron", &house)?;
    let mut simulation = f.simulation(street);
    simulation.tick(DT, &f.assets)?;
    assert_eq!(
        simulation.facts().get("enters")?,
        None,
        "startup is not a transition"
    );
    assert_eq!(
        simulation.facts().get("x_seen_in_update")?,
        Some(&Fact::Number(0.0))
    );

    simulation.apply_game_command(change("scenes/house.ron", "Arrival")?, &mut f.assets)?;
    simulation.tick(DT, &f.assets)?;
    assert_eq!(
        simulation.facts().get("x_seen_in_update")?,
        Some(&Fact::Number(7.0))
    );
    simulation.apply_game_command(save("inside"), &mut f.assets)?;
    let marker = house
        .entity_by_uuid(house.find_by_name("Arrival").context("fixture arrival")?)
        .context("fixture marker entity")?;
    house.set_transform(
        marker,
        Transform {
            position: Vec3::X * 77.0,
            ..Default::default()
        },
    )?;
    f.write_scene("scenes/house.ron", &house)?;

    simulation.apply_game_command(change("scenes/main.ron", "Arrival")?, &mut f.assets)?;
    simulation.tick(DT, &f.assets)?;
    assert_eq!(
        simulation.facts().get("x_seen_in_update")?,
        Some(&Fact::Number(3.0))
    );
    assert_eq!(simulation.facts().get("enters")?, Some(&Fact::Number(2.0)));
    assert_eq!(
        simulation.facts().get("starts")?,
        Some(&Fact::Number(2.0)),
        "resumed street did not rerun on_start"
    );

    simulation.apply_game_command(load("inside"), &mut f.assets)?;
    simulation.tick(DT, &f.assets)?;
    assert_eq!(
        simulation.facts().get("x_seen_in_update")?,
        Some(&Fact::Number(7.0))
    );
    assert_eq!(
        simulation.facts().get("enters")?,
        Some(&Fact::Number(1.0)),
        "restored from disk without an extra on_scene_enter"
    );
    assert_eq!(
        simulation.facts().get("starts")?,
        Some(&Fact::Number(2.0)),
        "restored without an extra on_start"
    );
    Ok(())
}

#[test]
fn runtime_does_not_discard_the_current_view_for_a_broken_target_camera() -> Result<()> {
    use engine_scene::CameraComponent;

    let mut f = Fixture::new()?;
    let mut current = Scene::new();
    let camera = current.spawn()?;
    current.set_camera(camera, CameraComponent::default())?;
    let mut broken = Scene::new();
    tagged(&mut broken, "Arrival")?;
    f.write_scene("scenes/no-camera.ron", &broken)?;
    let broken_camera = broken.spawn()?;
    broken.set_camera(
        broken_camera,
        CameraComponent {
            near: -1.0,
            ..Default::default()
        },
    )?;
    f.write_scene("scenes/bad-camera.ron", &broken)?;

    let mut simulation = f.simulation(current);
    simulation.require_runtime_camera();
    for path in ["scenes/no-camera.ron", "scenes/bad-camera.ron"] {
        assert!(matches!(
            simulation.apply_game_command(change(path, "Arrival")?, &mut f.assets),
            Err(SimulationError::InvalidSnapshot(_))
        ));
        assert_eq!(simulation.scene_revision(), 0);
        assert!(simulation.scene().first_render_camera().is_some());
    }
    Ok(())
}

fn body(
    scene: &mut Scene,
    name: &str,
    kind: RigidBodyKind,
    shape: ColliderShape,
    p: Vec3,
) -> Result<Entity> {
    let e = tagged(scene, name)?;
    scene.set_transform(
        e,
        Transform {
            position: p,
            ..Default::default()
        },
    )?;
    scene.set_rigid_body(
        e,
        RigidBodyComponent {
            kind,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        e,
        ColliderComponent {
            shape,
            ..Default::default()
        },
    )?;
    Ok(e)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Motion {
    position: Vec3,
    rotation: glam::Quat,
    linear: Vec3,
    angular: Vec3,
}
impl Motion {
    fn bits(self) -> [u32; 13] {
        let xyz = self.position.to_array();
        let rot = self.rotation.to_array();
        let lin = self.linear.to_array();
        let ang = self.angular.to_array();
        [
            xyz[0], xyz[1], xyz[2], rot[0], rot[1], rot[2], rot[3], lin[0], lin[1], lin[2], ang[0],
            ang[1], ang[2],
        ]
        .map(f32::to_bits)
    }
}

fn motion(simulation: &Simulation, id: Uuid) -> Result<Motion> {
    let entity = simulation
        .scene()
        .entity_by_uuid(id)
        .context("dynamic body UUID")?;
    let pose = simulation
        .scene()
        .component::<Transform>(entity)
        .context("body pose")?;
    let (linear, angular) = simulation
        .physics()
        .dynamic_velocity(entity)
        .context("body motion")?;
    Ok(Motion {
        position: pose.position,
        rotation: pose.rotation,
        linear,
        angular,
    })
}

#[test]
fn restore_of_a_contact_fixture_agrees_with_continuation_and_repeats_bitwise() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    let floor = ColliderShape::Cuboid {
        half_extents: Vec3::new(10.0, 0.5, 10.0),
    };
    body(
        &mut scene,
        "floor",
        RigidBodyKind::Fixed,
        floor,
        Vec3::Y * -0.5,
    )?;
    let ball = body(
        &mut scene,
        "ball",
        RigidBodyKind::Dynamic,
        ColliderShape::Ball { radius: 0.5 },
        Vec3::Y * 0.85,
    )?;
    let id = scene.uuid(ball).context("fixture ball UUID")?;
    let mut simulation = f.simulation(scene);
    {
        let context = simulation.context_mut();
        context.physics.sync_in(&mut context.scene, &f.assets)?;
        assert!(context.physics.restore_dynamic_velocity(
            ball,
            Vec3::new(1.2, -0.3, 0.1),
            Vec3::new(0.15, 0.40, 0.20)
        ));
    }
    for _ in 0..23 {
        simulation.tick(DT, &f.assets)?;
    }
    simulation.tick(Duration::from_millis(7), &f.assets)?;
    assert!(
        (motion(&simulation, id)?.position.y - 0.5).abs() < 0.04,
        "snapshot should be near floor contact"
    );
    let at_save = motion(&simulation, id)?;
    let accumulator = simulation.accumulator;
    simulation.apply_game_command(save("determinism"), &mut f.assets)?;
    let track = |sim: &mut Simulation, assets: &AssetServer| -> Result<Vec<Motion>> {
        (0..16)
            .map(|frame| {
                let dt = [7, 23, 17, 12][frame % 4];
                sim.tick(Duration::from_millis(dt), assets)?;
                motion(sim, id)
            })
            .collect()
    };
    let straight = track(&mut simulation, &f.assets)?;
    let mut runs = Vec::new();
    for _ in 0..2 {
        simulation.apply_game_command(load("determinism"), &mut f.assets)?;
        assert_eq!(simulation.accumulator.to_bits(), accumulator.to_bits());
        assert_eq!(motion(&simulation, id)?.bits(), at_save.bits());
        runs.push(track(&mut simulation, &f.assets)?);
    }
    assert_eq!(
        runs[0]
            .iter()
            .copied()
            .map(Motion::bits)
            .collect::<Vec<_>>(),
        runs[1]
            .iter()
            .copied()
            .map(Motion::bits)
            .collect::<Vec<_>>(),
        "two fresh backends should reproduce identical body states on this build",
    );
    let mut max = [0.0_f32; 4];
    for (continued, restored) in straight.iter().zip(&runs[0]) {
        for (index, error) in [
            continued.position.distance(restored.position),
            continued.rotation.angle_between(restored.rotation),
            continued.linear.distance(restored.linear),
            continued.angular.distance(restored.angular),
        ]
        .into_iter()
        .enumerate()
        {
            max[index] = max[index].max(error);
        }
    }
    // The warm solver retains contact impulses; the loaded solver rebuilds them.
    // Allow one small contact transient, not a displaced or incorrectly moving body.
    let limits = [0.002, 0.003, 0.02, 0.03]; // m, rad, m/s, rad/s
    eprintln!(
        "continuation vs restore: {max:?}; limits: {limits:?}; reloaded traces bit-identical"
    );
    assert!(
        max.into_iter()
            .zip(limits)
            .all(|(actual, limit)| actual <= limit)
    );
    Ok(())
}

#[test]
fn save_and_restore_preserves_an_airborne_character() -> Result<()> {
    use engine_scene::CharacterController;

    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    let player = tagged(&mut scene, "Controller")?;
    let id = scene.uuid(player).context("fixture character UUID")?;
    scene.set_transform(
        player,
        Transform {
            position: Vec3::Y * 0.94,
            ..Default::default()
        },
    )?;
    scene.set_character_controller(player, CharacterController::default())?;
    let floor = scene.spawn()?;
    scene.set_transform(
        floor,
        Transform {
            position: Vec3::Y * -0.2,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        floor,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(20.0, 0.2, 20.0),
            },
            ..Default::default()
        },
    )?;
    let mut sim = f.simulation(scene);
    for _ in 0..20 {
        sim.tick(DT, &f.assets)?;
    }
    let physics = &mut sim.context_mut().physics;
    assert!(physics.jump_character(player, 5.0));
    assert!(physics.set_character_move_velocity(player, glam::Vec2::new(2.0, 0.0)));
    for _ in 0..8 {
        sim.tick(DT, &f.assets)?;
    }
    let at_save = sim
        .physics()
        .character_motion(player)
        .context("character in physics world")?;
    assert!(!at_save.grounded && at_save.vertical_velocity > 1.0);
    sim.apply_game_command(save("airborne"), &mut f.assets)?;
    let saved = f.store.load("airborne")?;
    assert_eq!(
        saved.scenes[&saved.active_scene].characters.get(&id),
        Some(&at_save)
    );
    for _ in 0..8 {
        sim.tick(DT, &f.assets)?;
    }
    let continued = sim
        .scene()
        .world_position_now(player)
        .context("position after continuation")?;
    sim.apply_game_command(load("airborne"), &mut f.assets)?;
    let restored = sim
        .scene()
        .entity_by_uuid(id)
        .context("restored player entity")?;
    assert_eq!(sim.physics().character_motion(restored), Some(at_save));
    for _ in 0..8 {
        sim.tick(DT, &f.assets)?;
    }
    let repeated = sim
        .scene()
        .world_position_now(restored)
        .context("position after reload")?;
    assert!(
        continued.abs_diff_eq(repeated, 1e-6),
        "{continued:?} vs {repeated:?}"
    );
    Ok(())
}

#[test]
fn scripts_switch_components_off_and_a_slot_keeps_them_off() -> Result<()> {
    use engine_scene::{CharacterController, Interactable};

    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    let body = tagged(&mut scene, "Body")?;
    let id = scene.uuid(body).context("fixture character UUID")?;
    scene.set_character_controller(body, CharacterController::default())?;
    let mut parcel = Scene::new();
    let root = tagged(&mut parcel, "Parcel")?;
    parcel.set_interactable(root, Interactable::default())?;
    fs::create_dir_all(f.assets.root().join("prefabs"))?;
    f.write_scene("prefabs/parcel.prefab.ron", &parcel)?;
    let switch = scripted(
        &f,
        &mut scene,
        "switch",
        r#"return { on_start = function(self)
            local body = Scene.find_by_name("Body")
            body:set_character_enabled(false)
            body:set_position(1, 2, 3)
            assert(not pcall(function() body:set_interactable(false) end))
            -- The parcel appears at the end of the frame, already closed.
            Scene.spawn_prefab("prefabs/parcel.prefab.ron", 0, 0, 0):set_interactable(false)
        end }"#,
    )?;
    let mut sim = f.simulation(scene);
    let check = |sim: &Simulation| -> Result<()> {
        let scene = sim.scene();
        let body = scene.entity_by_uuid(id).context("switched character")?;
        assert_eq!(
            scene.world_position_now(body),
            Some(Vec3::new(1.0, 2.0, 3.0))
        );
        assert!(
            scene
                .component::<CharacterController>(body)
                .is_some_and(|controller| !controller.enabled)
        );
        let parcel = scene
            .find_by_name("Parcel")
            .and_then(|uuid| scene.entity_by_uuid(uuid))
            .context("spawned parcel")?;
        assert!(
            scene
                .component::<Interactable>(parcel)
                .is_some_and(|target| !target.enabled)
        );
        Ok(())
    };
    let mut input = InputState::default();
    for _ in 0..5 {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    }
    assert!(!sim.is_script_faulted(switch));
    check(&sim)?;
    sim.apply_game_command(save("off"), &mut f.assets)?;
    let saved = f.store.load("off")?;
    assert!(saved.scenes[&saved.active_scene].characters.is_empty());
    sim.apply_game_command(load("off"), &mut f.assets)?;
    for _ in 0..5 {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    }
    check(&sim)
}

#[test]
fn a_spawned_prefab_is_read_once_and_its_edits_are_picked_up() -> Result<()> {
    const PATH: &str = "prefabs/arrow.prefab.ron";
    let mut f = Fixture::new()?;
    fs::create_dir_all(f.assets.root().join("prefabs"))?;
    let write = |f: &Fixture, name: &str| {
        let mut prefab = Scene::new();
        let root = prefab.spawn_with_uuid(Uuid::from_u128(7))?;
        prefab.set_tag(root, Tag(name.into()))?;
        f.write_scene(PATH, &prefab)
    };
    let mut scene = Scene::new();
    let archer = scripted(
        &f,
        &mut scene,
        "archer",
        r#"return { on_update = function(self)
            Scene.spawn_prefab("prefabs/arrow.prefab.ron", 0, 0, 0)
        end }"#,
    )?;
    let count = |sim: &Simulation, name: &str| {
        let scene = sim.scene();
        let named = |&&root: &&Entity| scene.component::<Tag>(root).is_some_and(|t| t.0 == name);
        scene.roots().iter().filter(named).count()
    };
    let mut sim = f.simulation(scene);
    let mut input = InputState::default();
    let mut shoot = |sim: &mut Simulation, f: &mut Fixture| -> Result<()> {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
        assert!(!sim.is_script_faulted(archer));
        Ok(())
    };
    // The game has the mouse: files are not looked at.
    sim.set_watch_files(false);
    write(&f, "Old")?;
    shoot(&mut sim, &mut f)?;
    write(&f, "New arrow")?;
    shoot(&mut sim, &mut f)?;
    fs::remove_file(f.assets.root().join(PATH))?;
    shoot(&mut sim, &mut f)?;
    assert_eq!((count(&sim, "Old"), count(&sim, "New arrow")), (3, 0));

    sim.set_watch_files(true);
    fs::write(f.assets.root().join(PATH), "not a prefab")?;
    shoot(&mut sim, &mut f)?;
    assert_eq!((count(&sim, "Old"), count(&sim, "New arrow")), (4, 0));
    write(&f, "New arrow")?;
    std::thread::sleep(Duration::from_millis(275));
    shoot(&mut sim, &mut f)?;
    assert_eq!((count(&sim, "Old"), count(&sim, "New arrow")), (0, 5));

    // The outline of this file is right, but not the value of a component.
    let source = fs::read_to_string(f.assets.root().join(PATH))?;
    let broken = source.replace("\"New arrow\"", "12345");
    assert_ne!(broken, source);
    fs::write(f.assets.root().join(PATH), broken)?;
    std::thread::sleep(Duration::from_millis(275));
    shoot(&mut sim, &mut f)?;
    assert_eq!(count(&sim, "New arrow"), 6);
    Ok(())
}

#[test]
fn lua_post_process_is_restored_with_the_scene_snapshot() -> Result<()> {
    use engine_scene::{Bloom, ColorGrading, Fog, PostProcess};

    let mut f = Fixture::new()?;
    let script = f.assets.root().join("scripts/post-process-test.luau");
    fs::create_dir_all(script.parent().context("script fixture parent")?)?;
    fs::write(
        script,
        r#"
        return {
            on_start = function(self)
                self.entity:set_post_process({bloom = { intensity = 0.5 }, fog = { start = 10 }})
                self.entity:set_post_process({grading = {temperature = -0.25}, bloom = {knee = 0.25}})
                Game.save("look")
            end,
        }
        "#,
    )?;
    let mut scene = Scene::new();
    let camera = tagged(&mut scene, "Camera")?;
    scene.set_camera(camera, Default::default())?;
    scene.set_script(
        camera,
        engine_scene::ScriptComponent::new("scripts/post-process-test.luau"),
    )?;
    let uuid = scene.uuid(camera).context("camera UUID")?;
    let mut simulation = f.simulation(scene);
    simulation.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    assert!(!simulation.is_script_faulted(uuid));
    let wanted = PostProcess {
        bloom: Some(Bloom {
            intensity: 0.5,
            knee: 0.25,
            ..Default::default()
        }),
        fog: Some(Fog {
            start: 10.0,
            ..Default::default()
        }),
        grading: Some(ColorGrading {
            temperature: -0.25,
            ..Default::default()
        }),
    };
    assert_eq!(simulation.scene().post_process(camera), Some(wanted));
    simulation.scene_mut().remove_post_process(camera)?;
    assert_eq!(simulation.scene().post_process(camera), None);

    simulation.apply_game_command(load("look"), &mut f.assets)?;
    let restored = simulation
        .scene()
        .entity_by_uuid(uuid)
        .context("restored camera")?;
    assert_eq!(simulation.scene().post_process(restored), Some(wanted));
    Ok(())
}

#[test]
fn silent_game_saves_and_restores_requested_music() -> Result<()> {
    let mut f = Fixture::new()?;
    let script = f.assets.root().join("scripts/music-test.luau");
    fs::create_dir_all(script.parent().context("script fixture parent")?)?;
    fs::write(
        script,
        r#"
        return {on_start = function(self)
            Audio.music("audio/street.ogg", 0.2)
            Audio.play("audio/click.wav", "ui")
            Audio.set_volume("music", 0.4)
            assert(Audio.volume("music") > 0.39 and Audio.volume("music") < 0.41)
            Game.save("with_music")
        end}
        "#,
    )?;
    let mut scene = Scene::new();
    let entity = tagged(&mut scene, "Music test")?;
    scene.set_script(
        entity,
        engine_scene::ScriptComponent::new("scripts/music-test.luau"),
    )?;
    let uuid = scene.uuid(entity).context("script UUID")?;
    let mut simulation = f.simulation(scene);
    simulation.set_audio_mixer(engine_audio::AudioMixer::silent());
    simulation.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    assert!(!simulation.is_script_faulted(uuid));
    let slot = f.store.load("with_music")?;
    assert_eq!(slot.music.as_deref(), Some("audio/street.ogg"));
    assert_eq!(simulation.active_audio_voices(), 0);

    simulation.context_mut().audio.music = Some("audio/other.ogg".parse()?);
    simulation.apply_game_command(load("with_music"), &mut f.assets)?;
    assert_eq!(
        simulation.current_music(),
        Some(&"audio/street.ogg".parse()?)
    );
    simulation.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    assert!(!simulation.is_script_faulted(uuid));

    // This also exercises backward compatibility: a pre-audio slot has no
    // music field and resumes without trying to reopen a clip.
    let mut old = slot;
    old.music = None;
    f.store.save("old", None, &old)?;
    simulation.apply_game_command(load("old"), &mut f.assets)?;
    assert_eq!(simulation.current_music(), None);
    Ok(())
}

#[path = "tests/projectile.rs"]
mod projectile;

#[path = "dialogue_tests.rs"]
mod dialogue;

#[path = "../../../../engine_assets/tests/support/skinned_arm.rs"]
mod skinned_arm;

fn animated_arm(fixture: &mut Fixture) -> Result<(Scene, Entity)> {
    let relative = "models/skinned_arm.glb";
    let path = fixture.assets.root().join(relative);
    fs::create_dir_all(path.parent().context("arm model directory")?)?;
    fs::write(path, skinned_arm::skinned_arm_glb())?;
    let path: AssetPath = relative.parse()?;
    let model = fixture.assets.load_gltf_model(&path)?;
    let mesh = fixture
        .assets
        .load_mesh(&format!("{relative}#mesh0.0").parse()?)?;
    let material = fixture
        .assets
        .material_handle(&"builtin://default_material".parse()?)?;
    let mut scene = Scene::new();
    let arm = tagged(&mut scene, "Arm")?;
    scene.set_mesh(arm, engine_scene::MeshComponent::new(mesh, material))?;
    let mut animator = engine_scene::Animator::new(model, 0, 0);
    animator.clip = "idle".into();
    animator.autoplay = true;
    animator.looping = true;
    animator.start_time = 0.21;
    scene.set_animator(arm, animator)?;
    Ok((scene, arm))
}

#[test]
fn saved_game_keeps_animator_settings_but_resets_transient_playback() -> Result<()> {
    let mut f = Fixture::new()?;
    let (mut scene, arm) = animated_arm(&mut f)?;
    let mut animator = (*scene
        .component::<engine_scene::Animator>(arm)
        .context("fixture animator")?)
    .clone();
    animator.clip = "bend".into(); // The fixture idle is a single key at t=0.
    scene.set_animator(arm, animator)?;
    let uuid = scene.uuid(arm).context("animated arm UUID")?;
    let mut simulation = f.simulation(scene);
    simulation.tick(Duration::ZERO, &f.assets)?;
    assert!((simulation.scene().animation(arm).context("autoplay")?.time - 0.21).abs() < 1e-6);
    simulation
        .scene_mut()
        .play_animation(arm, "idle", 0.4, Some(1.5), Some(false))?;
    simulation.tick(Duration::from_millis(100), &f.assets)?;
    assert_eq!(
        simulation
            .scene()
            .animation(arm)
            .context("played clip")?
            .name,
        "idle",
    );
    simulation.apply_game_command(save("animation"), &mut f.assets)?;
    simulation.apply_game_command(load("animation"), &mut f.assets)?;
    let restored = simulation
        .scene()
        .entity_by_uuid(uuid)
        .context("saved animated arm")?;
    let authored = simulation
        .scene()
        .component::<engine_scene::Animator>(restored)
        .context("the Animator component survived serialization")?;
    assert_eq!(authored.clip, "bend");
    assert!((authored.start_time - 0.21).abs() < 1e-6);
    let restored = simulation
        .scene()
        .animation(restored)
        .context("restored autoplay")?;
    assert_eq!(restored.name, "bend");
    assert!((restored.time - authored.start_time).abs() < 1e-6);
    assert_eq!(restored.speed, 1.0);
    assert!(restored.looping);
    Ok(())
}

#[test]
fn animation_events_reach_the_script_after_the_pose_and_before_late_update() -> Result<()> {
    let mut f = Fixture::new()?;
    fs::create_dir_all(f.assets.root().join("models"))?;
    fs::write(
        f.assets.root().join("models/skinned_arm.markers.ron"),
        r#"(version: 1, clips: {"bend": [(name: "hit", time: 0.4), (name: "sound", time: 0.4)]})"#,
    )?;
    let (mut scene, arm) = animated_arm(&mut f)?;
    tagged(&mut scene, "Held")?;
    // A frame moves the clip by 0.25 s: the second passes the markers, the
    // fourth reaches the end.
    let source = r#"
        local log = ""
        local frame = 0
        return {
            on_start = function(self)
                Scene.find_by_name("Held"):attach_to(self.entity, "Elbow")
                self.entity:play_animation("bend", 0, 2.5, false)
            end,
            on_update = function() frame += 1 end,
            on_animation_event = function(self, clip, marker)
                assert(clip == "bend")
                log ..= frame .. marker .. " "
                if marker == "end" then
                    -- The held item already follows the elbow, a metre away.
                    local x = Scene.find_by_name("Held"):get_render_position()
                    assert(math.abs(x - frame) < 1e-4, x)
                    self.entity:play_animation("idle", 0)
                end
            end,
            on_late_update = function(self)
                local expected = ({ "", "2hit 2sound ", "2hit 2sound ", "2hit 2sound 4end " })[math.min(frame, 4)]
                assert(log == expected, log)
                self.entity:set_position(frame, 0, 0)
            end,
        }"#;
    fs::create_dir_all(f.assets.root().join("scripts"))?;
    fs::write(f.assets.root().join("scripts/arm.luau"), source)?;
    scene.set_script(arm, engine_scene::ScriptComponent::new("scripts/arm.luau"))?;
    let uuid = scene.uuid(arm).context("arm UUID")?;
    let mut sim = f.simulation(scene);
    for _ in 0..8 {
        sim.tick(Duration::from_millis(100), &f.assets)?;
    }
    assert!(!sim.is_script_faulted(uuid));
    let position = sim
        .scene()
        .component::<Transform>(arm)
        .context("arm pose")?
        .position;
    assert_eq!(position.x, 8.0, "every late update passed its checks");
    Ok(())
}

fn scripted(f: &Fixture, scene: &mut Scene, name: &str, source: &str) -> Result<Uuid> {
    let entity = tagged(scene, name)?;
    let path = format!("scripts/{name}.luau");
    fs::create_dir_all(f.assets.root().join("scripts"))?;
    fs::write(f.assets.root().join(&path), source)?;
    scene.set_script(entity, engine_scene::ScriptComponent::new(path))?;
    scene.uuid(entity).context("scripted entity UUID")
}

/// The receiver writes what it gets into `Game.state`.
const RECEIVER: &str = r#"return {
    on_start = function() Game.state.log = {} end,
    on_message = function(self, name, data, sender)
        table.insert(Game.state.log, name)
        Game.state.last = data
        Game.state.sender = sender
        if name == "ping" then self.entity:send("echo") end
    end,
}"#;

fn game_text(sim: &Simulation) -> Result<String> {
    Ok(format!("{:?}", sim.game_state_snapshot()?))
}

#[test]
fn messages_arrive_in_order_at_the_boundary_and_replies_at_the_next_one() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    scripted(&f, &mut scene, "receiver", RECEIVER)?;
    let sender = scripted(
        &f,
        &mut scene,
        "sender",
        r#"
        local frame = 0
        return {
            on_update = function(self)
                frame += 1
                local to = Scene.find_by_name("receiver")
                if frame == 1 then
                    local data = { damage = 12.5, from = self.entity, list = { 1, 2 } }
                    to:send("hit", data)
                    data.damage = 0
                    to:send("ping")
                    assert(#Game.state.log == 0, "nothing arrives inside a hook")
                elseif frame == 2 then
                    assert(table.concat(Game.state.log, " ") == "hit ping", table.concat(Game.state.log, " "))
                elseif frame == 3 then
                    assert(table.concat(Game.state.log, " ") == "hit ping echo")
                    to:send("last", { damage = 3, at = self.entity })
                elseif frame == 4 then
                    assert(Game.state.last.damage == 3 and Game.state.last.at == self.entity)
                    assert(Game.state.sender == self.entity)
                    for _, bad in { function() end, { [{}] = 1 }, 0 / 0 } do
                        assert(not pcall(function() to:send("bad", bad) end))
                    end
                    assert(not pcall(function() to:send("") end))
                    -- Removed before the boundary, and gone afterwards.
                    to:send("lost")
                    to:destroy()
                elseif frame == 5 then
                    assert(not to and not self.gone)
                    self.state.done = true
                end
            end,
        }"#,
    )?;
    let mut sim = f.simulation(scene);
    let mut input = InputState::default();
    for _ in 0..5 {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
        assert!(!sim.is_script_faulted(sender));
    }
    let state = game_text(&sim)?;
    assert!(!state.contains("lost") && state.contains("last"), "{state}");
    Ok(())
}

#[test]
fn a_message_waits_for_the_script_of_a_new_entity_but_not_for_a_new_scene() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut scene = Scene::new();
    let spawner = scripted(
        &f,
        &mut scene,
        "spawner",
        r#"
        local frame = 0
        local old
        return {
            on_start = function(self)
                local child = Scene.spawn_prefab("prefabs/child.prefab.ron", 0, 0, 0)
                child:send("welcome", 7)
            end,
            on_update = function(self)
                frame += 1
                if frame == 3 then
                    assert(table.concat(Game.state.log, " ") == "welcome" and Game.state.last == 7)
                    -- Its echo would arrive after the scene is gone.
                    Scene.find_by_name("receiver"):send("ping")
                    Game.change_scene("scenes/next.ron", "Arrival")
                end
            end,
        }"#,
    )?;
    let mut child = Scene::new();
    scripted(&f, &mut child, "receiver", RECEIVER)?;
    fs::create_dir_all(f.assets.root().join("prefabs"))?;
    f.write_scene("prefabs/child.prefab.ron", &child)?;
    let mut next = Scene::new();
    tagged(&mut next, "Arrival")?;
    // The same entity lives on in the next scene.
    let receiver = scripted(&f, &mut next, "receiver", RECEIVER)?;
    f.write_scene("scenes/next.ron", &next)?;
    let mut sim = f.simulation(scene);
    let mut input = InputState::default();
    for _ in 0..3 {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
        assert!(!sim.is_script_faulted(spawner));
    }
    assert!(game_text(&sim)?.contains("ping"));
    assert!(
        sim.scene().entity_by_uuid(receiver).is_some(),
        "changed scene"
    );
    for _ in 0..3 {
        sim.tick_project_with_input(DT, &mut f.assets, &mut input)?;
    }
    let state = game_text(&sim)?;
    assert!(
        !state.contains("echo") && !state.contains("ping"),
        "{state}"
    );
    Ok(())
}

#[test]
fn overlay_lua_checks_its_options_and_reports_the_clip_in_charge() -> Result<()> {
    let mut f = Fixture::new()?;
    let (mut scene, arm) = animated_arm(&mut f)?;
    let source = r#"
        local function fails(text, call)
            local ok, message = pcall(call)
            assert(not ok and string.find(tostring(message), text, 1, true), tostring(message))
        end
        local frame = 0
        return { on_update = function(self)
            local arm = self.entity
            frame += 1
            if frame == 1 then
                assert(arm:overlay() == nil)
                arm:stop_overlay()
                fails("available clips: idle, bend", function() arm:play_overlay("wave") end)
                fails("no bone named \"tail\"", function() arm:play_overlay("bend", { bone = "tail" }) end)
                fails("unknown overlay option \"fade\"", function() arm:play_overlay("bend", { fade = 1 }) end)
                fails("fade_in must be", function() arm:play_overlay("bend", { fade_in = -1 }) end)
                arm:play_overlay("bend", { bone = "Elbow", fade_in = 0, fade_out = 0.2, speed = 0.5, loop = true })
            elseif frame == 2 then
                local over = arm:overlay()
                assert(over.name == "bend" and over.speed == 0.5 and over.loop)
                assert(math.abs(over.time - 0.05) < 1e-5, over.time)
                assert(arm:animation().name == "idle")
                arm:stop_overlay(0)
                assert(arm:overlay() == nil)
                arm:play_animation("bend", 0, 1, false)
                arm:set_animation_time(0.75)
                assert(math.abs(arm:animation().time - 0.75) < 1e-6)
                self.entity:set_position(2, 0, 0)
            end
        end }"#;
    fs::create_dir_all(f.assets.root().join("scripts"))?;
    fs::write(f.assets.root().join("scripts/arm.luau"), source)?;
    scene.set_script(arm, engine_scene::ScriptComponent::new("scripts/arm.luau"))?;
    let uuid = scene.uuid(arm).context("arm UUID")?;
    let mut sim = f.simulation(scene);
    for _ in 0..3 {
        sim.tick(Duration::from_millis(100), &f.assets)?;
    }
    assert!(!sim.is_script_faulted(uuid));
    let position = sim
        .scene()
        .component::<Transform>(arm)
        .context("arm pose")?
        .position;
    assert_eq!(position.x, 2.0, "the second frame passed its checks");
    Ok(())
}

#[test]
fn animation_lua_checks_clip_names_and_observes_attached_pose_in_late_update() -> Result<()> {
    let mut f = Fixture::new()?;
    let (mut scene, arm) = animated_arm(&mut f)?;
    let child = tagged(&mut scene, "Held")?;
    scene.set_transform(
        child,
        Transform {
            position: Vec3::splat(18.0),
            ..Default::default()
        },
    )?;
    let scripts = f.assets.root().join("scripts");
    fs::create_dir_all(&scripts)?;
    fs::write(
        scripts.join("arm.luau"),
        r#"
        return {
            on_start = function(self)
                local held = Scene.find_by_name("Held")
                assert(held:animation() == nil)
                local ok, err = pcall(function() self.entity:play_animation("imaginary") end)
                assert(not ok)
                local message = tostring(err)
                assert(string.find(message, "imaginary"))
                assert(string.find(message, "idle"))
                assert(string.find(message, "bend"))
                self.entity:play_animation("bend", 0, 1.5, false)
                self.entity:set_animation_speed(2)
                held:attach_to(self.entity, "Elbow")
            end,
            on_late_update = function(self)
                local active = self.entity:animation()
                assert(active.name == "bend" and active.speed == 2 and not active.loop)
                local x, y, z = Scene.find_by_name("Held"):get_render_position()
                State.set("held.x", x)
                State.set("held.y", y)
                State.set("held.z", z)
                if Input.is_key_just_pressed("J") then
                    Scene.find_by_name("Held"):detach()
                end
            end,
        }
    "#,
    )?;
    scene.set_script(arm, engine_scene::ScriptComponent::new("scripts/arm.luau"))?;
    let uuid = scene.uuid(arm).context("animated arm UUID")?;
    let mut simulation = f.simulation(scene);
    simulation.tick(Duration::from_millis(80), &f.assets)?;
    let shown = simulation
        .scene()
        .component::<engine_scene::RenderGlobalTransform>(child)
        .context("attachment render transform")?
        .0
        .w_axis
        .truncate();
    assert!(
        shown.abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5),
        "{shown:?}"
    );
    for (key, value) in [
        ("held.x", shown.x),
        ("held.y", shown.y),
        ("held.z", shown.z),
    ] {
        assert_eq!(
            simulation.facts().get(key)?,
            Some(&Fact::Number(f64::from(value)))
        );
    }
    assert_eq!(
        simulation.scene().world_position_now(child),
        Some(Vec3::splat(18.0)),
        "visual attachment leaves physics and authored transforms alone",
    );
    simulation.scene_mut().set_bone_attachment(
        child,
        engine_scene::BoneAttachment {
            owner: uuid,
            bone: "Elbow".into(),
            offset: Transform {
                position: Vec3::X,
                ..Default::default()
            },
        },
    )?;
    simulation.tick(Duration::from_millis(80), &f.assets)?;
    let angle = std::f32::consts::FRAC_PI_2 * 0.32;
    let expected = Vec3::new(1.0 + angle.cos(), angle.sin(), 0.0);
    let shown = simulation
        .scene()
        .component::<engine_scene::RenderGlobalTransform>(child)
        .context("moving attachment")?
        .0
        .w_axis
        .truncate();
    assert!(
        shown.abs_diff_eq(expected, 1e-5),
        "{shown:?} vs {expected:?}"
    );
    assert_eq!(
        simulation.facts().get("held.y")?,
        Some(&Fact::Number(f64::from(shown.y)))
    );
    let mut input = InputState::default();
    input.press(Key::J);
    simulation.tick_with_input(Duration::from_millis(80), &f.assets, &mut input)?;
    let detached = simulation
        .scene()
        .component::<engine_scene::RenderGlobalTransform>(child)
        .context("detached render transform")?
        .0
        .w_axis
        .truncate();
    assert_eq!(detached, Vec3::splat(18.0));
    assert!(!simulation.is_script_faulted(uuid));
    Ok(())
}

fn write_item_fixture(f: &Fixture, broken_prefab: bool) -> Result<()> {
    let root = f.assets.root();
    fs::create_dir_all(root.join("items"))?;
    fs::create_dir_all(root.join("prefabs"))?;
    fs::write(
        root.join("items/ribbon.item.ron"),
        r#"(
            name: "fixture-ribbon-name", description: "fixture-ribbon-desc",
            icon: "items/ribbon.png", world: "prefabs/ribbon.prefab.ron",
            stack: 4, tags: ["test"], props: {"weight": Number(0.25)},
        )"#,
    )?;
    fs::write(
        root.join("items/ribbon.png"),
        include_bytes!("../../../../shared/terrain_fixtures/probe.splat.png"),
    )?;
    let mut template = Scene::new();
    tagged(&mut template, "World ribbon")?;
    let mut file = SceneFile::from_scene(
        &template,
        &SerializeContext { assets: &f.assets },
        &ComponentRegistry::new(),
    )?;
    if broken_prefab {
        let transform = file.entities[0].components["Transform"].clone();
        file.entities[0]
            .components
            .insert("BogusPrefabComponent".into(), transform);
    }
    file.write_atomic(&root.join("prefabs/ribbon.prefab.ron"))?;
    Ok(())
}

#[test]
fn lua_world_items_and_named_inventory_survive_scene_switch_and_a_fresh_slot_load() -> Result<()> {
    use engine_scene::{ItemPickup, ItemStack, ScriptComponent};

    let mut f = Fixture::new()?;
    write_item_fixture(&f, false)?;
    fs::create_dir_all(f.assets.root().join("scripts"))?;
    fs::write(
        f.assets.root().join("scripts/items.luau"),
        r#"
return {
    on_start = function(self)
        assert(Items.get("missing") == nil)
        assert(Items.get("ribbon").props.weight == 0.25)
        assert(#Items.list("test") == 1 and #Items.list("unknown") == 0)
        local player = Inventory.game("player")
        local chest = Scene.find_by_name("Chest"):inventory()
        local source = Scene.find_by_name("Authored ribbon")
        assert(Items.pick_up(source, player) == 3)
        assert(Items.pick_up(source, player) == 0)
        assert(player:stacks()[1].state.wear == 0.5)
        assert(not pcall(function() player:move(1, chest, 4) end))
        assert(player:count("ribbon") == 3 and #chest:stacks() == 0)
        assert(player:move(1, chest, 2) == 2)
        assert(player:count("ribbon") == 1 and chest:count("ribbon") == 2)
        assert(chest:stacks()[1].state.wear == 0.5)
        assert(not pcall(function() player:add("ribbon", 1.5) end))
        assert(player:add("ribbon", 7) == 7)
        assert(#player:stacks() == 3)
        assert(player:remove("ribbon", 6) == 6)
        assert(player:count("ribbon") == 2)
        local packed = Inventory.game("pouch")
        assert(packed:add("ribbon", 2, { owner = self.entity }) == 2)
        assert(packed:stacks()[1].state.owner == self.entity)
        Game.state.dropped = Items.drop(chest, 1, 2, {x = 4, y = 2, z = -3})
        Game.state.spawned = Items.spawn("ribbon", {0, 1, 3})
    end,
}
"#,
    )?;
    let mut street = Scene::new();
    tagged(&mut street, "Arrival")?;
    let controller = tagged(&mut street, "Item fixture script")?;
    let script = street.uuid(controller).context("item script UUID")?;
    street.set_script(controller, ScriptComponent::new("scripts/items.luau"))?;
    let authored = tagged(&mut street, "Authored ribbon")?;
    let authored_uuid = street.uuid(authored).context("pickup UUID")?;
    street.set_item_pickup(
        authored,
        ItemPickup(ItemStack {
            id: "ribbon".into(),
            count: 3,
            state: Some(StateValue::Table(vec![(
                StateValue::String("wear".into()),
                StateValue::Number(0.5),
            )])),
        }),
    )?;
    let chest = tagged(&mut street, "Chest")?;
    let chest_uuid = street.uuid(chest).context("chest UUID")?;
    street.set_inventory(chest, Inventory::default())?;
    f.write_scene("scenes/main.ron", &street)?;
    let mut house = Scene::new();
    tagged(&mut house, "Arrival")?;
    f.write_scene("scenes/house.ron", &house)?;
    let mut game = f.simulation(street);
    game.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    assert!(!game.is_script_faulted(script));
    assert_eq!(
        game.game_inventory("player")
            .context("player")?
            .count("ribbon"),
        2
    );
    assert_eq!(
        game.game_inventory("pouch")
            .context("pouch")?
            .count("ribbon"),
        2
    );
    assert!(game.scene().entity_by_uuid(authored_uuid).is_none());
    assert!(
        game.scene()
            .component::<Inventory>(chest)
            .context("chest")?
            .stacks
            .is_empty()
    );
    let read_pickups = |scene: &Scene| {
        let mut items = Vec::new();
        scene.visit_item_pickups(|entity, pickup| {
            items.push((
                scene.uuid(entity),
                scene.world_position_now(entity),
                pickup.0.clone(),
            ));
        });
        items.sort_by_key(|entry| entry.0);
        items
    };
    let pickups = read_pickups(game.scene());
    assert_eq!(pickups.len(), 2);
    let dropped = pickups
        .iter()
        .find(|(_, position, _)| *position == Some(Vec3::new(4., 2., -3.)))
        .context("dropped item at requested position")?;
    assert_eq!(dropped.2.count, 2);
    assert_eq!(
        dropped.2.state,
        Some(StateValue::Table(vec![(
            StateValue::String("wear".into()),
            StateValue::Number(0.5)
        ),]))
    );
    game.apply_game_command(change("scenes/house.ron", "Arrival")?, &mut f.assets)?;
    assert_eq!(
        game.game_inventory("player")
            .context("player")?
            .count("ribbon"),
        2
    );
    game.apply_game_command(save("items"), &mut f.assets)?;
    assert_eq!(
        f.store.load("items")?.inventories["pouch"].count("ribbon"),
        2
    );

    let mut loaded = f.simulation(Scene::new());
    loaded.apply_game_command(load("items"), &mut f.assets)?;
    loaded.apply_game_command(change("scenes/main.ron", "Arrival")?, &mut f.assets)?;
    assert!(loaded.scene().entity_by_uuid(authored_uuid).is_none());
    let chest = loaded
        .scene()
        .entity_by_uuid(chest_uuid)
        .context("restored chest")?;
    assert!(
        loaded
            .scene()
            .component::<Inventory>(chest)
            .context("saved chest inventory")?
            .stacks
            .is_empty()
    );
    assert_eq!(read_pickups(loaded.scene()), pickups);
    assert_eq!(
        loaded
            .game_inventory("player")
            .context("restored player")?
            .count("ribbon"),
        2
    );

    loaded.apply_game_command(GameCommand::NewGame, &mut f.assets)?;
    assert!(
        loaded
            .game_inventory("player")
            .context("empty player in new game")?
            .stacks
            .is_empty()
    );
    assert!(loaded.game_inventory("pouch").is_none());
    assert!(loaded.scene().entity_by_uuid(authored_uuid).is_some());
    Ok(())
}

#[test]
fn failed_drop_does_not_consume_items_or_leave_a_partial_entity() -> Result<()> {
    use engine_scene::ScriptComponent;

    let mut f = Fixture::new()?;
    write_item_fixture(&f, true)?;
    fs::create_dir_all(f.assets.root().join("scripts"))?;
    fs::write(
        f.assets.root().join("scripts/drop.luau"),
        r#"
return { on_start = function(self)
    local player = Inventory.game("player")
    player:add("ribbon", 3, { wear = 0.9 })
    Items.drop(player, 1, 2, {x = 0, y = 1, z = 2})
end }
"#,
    )?;
    let mut scene = Scene::new();
    let controller = tagged(&mut scene, "Test")?;
    let script = scene.uuid(controller).context("test script UUID")?;
    scene.set_script(controller, ScriptComponent::new("scripts/drop.luau"))?;
    let mut game = f.simulation(scene);
    game.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    assert!(!game.is_script_faulted(script));
    let player = game.game_inventory("player").context("player")?;
    assert_eq!(player.count("ribbon"), 3);
    assert_eq!(
        player.stacks[0].state,
        Some(StateValue::Table(vec![(
            StateValue::String("wear".into()),
            StateValue::Number(0.9)
        ),]))
    );
    assert_eq!(game.scene().entity_count(), 1);
    Ok(())
}

fn equipment_fixture() -> Result<(Fixture, Scene, Entity)> {
    let mut fixture = Fixture::new()?;
    let manifest = fixture.project.root().join("project.ron");
    let source = fs::read_to_string(&manifest)?;
    fs::write(
        &manifest,
        source.replacen('(', r#" (equipment_slots: ["hand_right"], "#, 1),
    )?;
    fixture.project = Project::open(fixture.project.root())?;
    write_item_fixture(&fixture, false)?;
    let prefab_path = fixture.assets.root().join("prefabs/ribbon.prefab.ron");
    let registry = ComponentRegistry::new();
    let mut prop = SceneFile::read(&prefab_path)?
        .into_scene(&mut DeserializeContext::new(&mut fixture.assets), &registry)?;
    let mesh = fixture.assets.mesh_handle(&"builtin://cube".parse()?)?;
    let material = fixture
        .assets
        .material_handle(&"builtin://default_material".parse()?)?;
    let prop_root = prop.roots()[0];
    prop.set_mesh(prop_root, engine_scene::MeshComponent::new(mesh, material))?;
    SceneFile::from_scene(
        &prop,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &registry,
    )?
    .write_atomic(&prefab_path)?;
    let root = fixture.assets.root();
    let item = root.join("items/ribbon.item.ron");
    let definition = fs::read_to_string(&item)?.replacen(
        "stack: 4,",
        r#"stack: 4, equip: Some((slot: "hand_right", model: "prefabs/ribbon.prefab.ron",
                                bone: "Elbow", offset: (position: (1.0, 0.0, 0.0),
                                rotation: (0.0,0.0,0.0,1.0), scale: (1.0,1.0,1.0)))),"#,
        1,
    );
    fs::write(&item, definition)?;
    let (mut scene, owner) = animated_arm(&mut fixture)?;
    scene.set_equipment(
        owner,
        Equipment {
            game: Some("player".into()),
            ..Default::default()
        },
    )?;
    tagged(&mut scene, "Arrival")?;
    Ok((fixture, scene, owner))
}

fn mounted_prop(scene: &Scene, owner: Entity) -> Option<Entity> {
    let uuid = scene.uuid(owner)?;
    scene
        .children(owner)?
        .0
        .iter()
        .copied()
        .find(|&child| scene.equipment_visual_owner(child) == Some(uuid))
}

#[test]
fn worn_item_follows_current_bone_and_hot_reload_then_disappears_on_unequip() -> Result<()> {
    use engine_scene::{BoneAttachment, RenderGlobalTransform, ScriptComponent};

    let (mut f, mut scene, owner) = equipment_fixture()?;
    let scripts = f.assets.root().join("scripts");
    fs::create_dir_all(&scripts)?;
    fs::write(
        scripts.join("equip.luau"),
        r#"
        return {
            on_start = function(self)
                local bag = Inventory.game("player")
                bag:add("ribbon", 2, {durability = 0.5})
                assert(self.entity:equip(bag, 1))
                assert(self.entity:equipment().hand_right.state.durability == 0.5)
                assert(bag:count("ribbon") == 1)
                self.entity:play_animation("bend", 0, 1, false)
            end,
            on_update = function(self)
                if Input.is_key_just_pressed("J") then
                    local bag = Inventory.game("player")
                    assert(self.entity:unequip("hand_right", bag))
                    assert(bag:count("ribbon") == 2)
                    assert(self.entity:equipment().hand_right == nil)
                end
            end,
            on_equipment_changed = function(self, slot, id)
                assert(slot == "hand_right")
                State.set("worn", id or "none")
            end,
        }
    "#,
    )?;
    scene.set_script(owner, ScriptComponent::new("scripts/equip.luau"))?;
    let owner_id = scene.uuid(owner).context("animated owner")?;
    let mut sim = f.simulation(scene);
    let mut input = InputState::default();
    let dt = Duration::from_millis(80);
    sim.tick_project_with_input(dt, &mut f.assets, &mut input)?;
    let prop = mounted_prop(sim.scene(), owner).context("derived prop this frame")?;
    let actual = sim
        .scene()
        .component::<RenderGlobalTransform>(prop)
        .context("render transform")?
        .0
        .w_axis
        .truncate();
    let angle = std::f32::consts::FRAC_PI_2 * 0.08;
    let expected = Vec3::new(1.0 + angle.cos(), angle.sin(), 0.0);
    assert!(
        actual.abs_diff_eq(expected, 1e-5),
        "{actual:?} vs {expected:?}"
    );
    assert_eq!(
        sim.facts().get("worn")?,
        Some(&Fact::String("ribbon".into()))
    );

    let scene = sim.scene();
    let mut visible_meshes = 0;
    scene.visit_indexed_render_meshes(|entity, pose, _| {
        if scene.equipment_visual_owner(entity) == Some(owner_id) {
            visible_meshes += 1;
            assert!(pose.0.w_axis.truncate().abs_diff_eq(expected, 1e-5));
        }
    });
    assert_eq!(visible_meshes, 1);
    let registry = ComponentRegistry::new();
    let file =
        SceneFile::from_scene_flattened(scene, &SerializeContext { assets: &f.assets }, &registry)?;
    assert!(
        !file
            .entities
            .iter()
            .any(|entry| entry.components.contains_key("BoneAttachment"))
    );
    assert_eq!(
        scene.clone_scene(&registry)?.entity_count(),
        file.entities.len()
    );
    assert!(
        scene.find_by_name("World ribbon").is_none(),
        "visual template does not add script-visible tags"
    );

    let item = f.assets.root().join("items/ribbon.item.ron");
    let source = fs::read_to_string(&item)?;
    fs::write(
        &item,
        source.replace("position: (1.0, 0.0, 0.0)", "position: (2.0, 0.0, 0.0)"),
    )?;
    // The catalog polls at 250 ms, not on the render hot path.
    std::thread::sleep(Duration::from_millis(275));
    sim.tick_project_with_input(dt, &mut f.assets, &mut input)?;
    let reloaded = mounted_prop(sim.scene(), owner).context("hot-reloaded prop")?;
    assert_eq!(
        sim.scene()
            .component::<BoneAttachment>(reloaded)
            .context("reloaded offset")?
            .offset
            .position,
        Vec3::X * 2.0
    );

    input.press(Key::J);
    sim.tick_project_with_input(dt, &mut f.assets, &mut input)?;
    assert!(mounted_prop(sim.scene(), owner).is_none());
    assert!(sim.scene().equipment_visual_owner(reloaded).is_none());
    assert_eq!(sim.facts().get("worn")?, Some(&Fact::String("none".into())));
    assert!(!sim.is_script_faulted(owner_id));
    Ok(())
}

#[test]
fn player_equipment_survives_scene_changes_and_roundtrips_slot_v5() -> Result<()> {
    use engine_scene::EquippedItem;

    let (mut f, street, owner) = equipment_fixture()?;
    let owner_id = street.uuid(owner).context("street owner")?;
    f.write_scene("scenes/main.ron", &street)?;
    let (mut house, house_owner) = animated_arm(&mut f)?;
    house.set_equipment(
        house_owner,
        Equipment {
            game: Some("player".into()),
            ..Default::default()
        },
    )?;
    let house_id = house.uuid(house_owner).context("house owner")?;
    tagged(&mut house, "Arrival")?;
    f.write_scene("scenes/house.ron", &house)?;
    let worn = EquippedItem {
        id: "ribbon".into(),
        state: Some(StateValue::Table(vec![(
            StateValue::String("wear".into()),
            StateValue::Number(0.75),
        )])),
    };
    let mut sim = f.simulation(street);
    sim.context_mut()
        .game
        .equipment
        .get_mut("player")
        .context("player binding")?
        .insert("hand_right".into(), worn.clone());
    sim.apply_game_command(change("scenes/house.ron", "Arrival")?, &mut f.assets)?;
    sim.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    let house_owner = sim
        .scene()
        .entity_by_uuid(house_id)
        .context("house owner")?;
    assert!(mounted_prop(sim.scene(), house_owner).is_some());
    sim.apply_game_command(save("equipment"), &mut f.assets)?;
    let persisted = f.store.load("equipment")?;
    assert_eq!(persisted.equipment["player"]["hand_right"], worn);
    let house = &persisted.scenes["scenes/house.ron"].scene;
    assert!(
        !house
            .entities
            .iter()
            .any(|row| row.components.contains_key("BoneAttachment"))
    );

    let mut loaded = f.simulation(Scene::new());
    loaded.apply_game_command(load("equipment"), &mut f.assets)?;
    assert_eq!(
        loaded
            .game_equipment("player")
            .context("restored equipment")?["hand_right"],
        worn
    );
    loaded.apply_game_command(change("scenes/main.ron", "Arrival")?, &mut f.assets)?;
    loaded.tick_project_with_input(DT, &mut f.assets, &mut InputState::default())?;
    let street_owner = loaded
        .scene()
        .entity_by_uuid(owner_id)
        .context("street owner")?;
    assert!(mounted_prop(loaded.scene(), street_owner).is_some());
    loaded.apply_game_command(GameCommand::NewGame, &mut f.assets)?;
    assert!(
        loaded
            .game_equipment("player")
            .context("default equipment")?
            .is_empty()
    );
    Ok(())
}

mod equipment_allocations {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    use super::*;
    use engine_scene::EquippedItem;

    thread_local! {
        static CALLS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    struct LocalCounter;
    #[global_allocator]
    static ALLOCATOR: LocalCounter = LocalCounter;

    fn count() {
        let _ = CALLS.try_with(|calls| {
            if let Some(value) = calls.get() {
                calls.set(Some(value + 1));
            }
        });
    }

    // SAFETY: this test allocator forwards the same pointer and layout to
    // System and stores only an allocation count in a caller-local cell.
    unsafe impl GlobalAlloc for LocalCounter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count();
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count();
            unsafe { System.realloc(ptr, layout, size) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[test]
    fn warmed_equipment_reconciliation_and_animated_visual_pose_do_not_allocate() -> Result<()> {
        let (mut f, mut scene, owner) = equipment_fixture()?;
        scene.set_equipment(
            owner,
            Equipment {
                game: None,
                slots: [(
                    "hand_right".into(),
                    EquippedItem {
                        id: "ribbon".into(),
                        state: None,
                    },
                )]
                .into(),
            },
        )?;
        let catalog = ItemCatalog::read(f.assets.root())?;
        let mut visuals = crate::EquipmentVisuals::default();
        let mut frame = || {
            scene.propagate_transforms();
            scene.update_animation_poses(&f.assets, 0.016, true);
            visuals.refresh_edit(&mut scene, &mut f.assets, &catalog);
            scene.apply_bone_attachments();
        };
        for _ in 0..24 {
            frame();
        }
        CALLS.set(Some(0));
        for _ in 0..64 {
            frame();
        }
        let count = CALLS.replace(None);
        assert_eq!(count, Some(0), "warm per-frame equipment work");
        assert!(mounted_prop(&scene, owner).is_some());
        Ok(())
    }
}
