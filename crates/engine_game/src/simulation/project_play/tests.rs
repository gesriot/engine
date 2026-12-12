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
    let old_version = fs::read_to_string(&path)?.replacen("version: 2", "version: 999", 1);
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

#[path = "dialogue_tests.rs"]
mod dialogue;
