use std::{fs, time::Duration};

use engine_core::{InputState, Key, logging::LogBuffer};
use engine_project::Project;
use engine_scene::{
    CharacterController, ColliderComponent, ColliderShape, Scene, SceneFile, ScriptPropValue,
    SerializeContext, Tag, Transform,
};
use glam::Vec3;

use super::*;

struct Fixture {
    _temp: tempfile::TempDir,
    state: EditorState,
}

impl Fixture {
    /// A new project with a solid ground and a character on it.
    fn new() -> Result<(Self, Uuid)> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("моя игра"), "Gate", Some("gate"))?;
        let mut state = EditorState::open_project(project, LogBuffer::new(64))?;
        let ground = state.scene_mut().spawn()?;
        state.scene_mut().set_collider(
            ground,
            ColliderComponent {
                shape: ColliderShape::Cuboid {
                    half_extents: Vec3::new(20.0, 0.5, 20.0),
                },
                ..Default::default()
            },
        )?;
        let below = Transform {
            position: Vec3::NEG_Y * 0.5,
            ..Transform::default()
        };
        state.scene_mut().set_transform(ground, below)?;
        state.create_entity(None, None)?;
        let player = state.selected.context("the player")?;
        let entity = state.resolve(player)?;
        state
            .scene_mut()
            .set_character_controller(entity, CharacterController::default())?;
        let standing = Transform {
            position: Vec3::Y * 0.95,
            ..Transform::default()
        };
        state.scene_mut().set_transform(entity, standing)?;
        state.add_component(player, "ScriptComponent")?;
        Ok((Self { _temp: temp, state }, player))
    }

    fn make(&mut self, kind: FileKind, name: &str, template: Template, owner: Uuid) -> Result<()> {
        let mut file = NewFile::new(kind, Path::new(""), Some(owner));
        file.name = name.into();
        file.template = template;
        let address = file.address()?;
        file.create(&mut self.state, address)
    }

    fn script(&self, owner: Uuid) -> Result<ScriptComponent> {
        let entity = self.state.resolve(owner)?;
        let script = self.state.scene().component::<ScriptComponent>(entity);
        Ok((*script.context("a script")?).clone())
    }

    fn read(&self, path: &str) -> Result<String> {
        Ok(fs::read_to_string(self.state.assets.root().join(path))?)
    }

    fn check(&mut self) -> Result<()> {
        let path = self.state.scene_path().context("the scene")?.clone();
        let target = self.state.assets.root().join(path.to_string());
        self.state.save_scene(path, &target)?;
        let project = self.state.project().context("the project")?;
        for (name, check) in engine_game::PROJECT_CHECKS {
            let problems = check(project);
            ensure!(problems.is_empty(), "{name}: {problems:?}");
        }
        Ok(())
    }
}

#[test]
fn a_name_becomes_a_file_in_the_open_folder_or_in_the_usual_one() -> Result<()> {
    let address = |kind, folder: &str, name: &str| {
        let mut file = NewFile::new(kind, Path::new(folder), None);
        file.name = name.into();
        file.address().map(|address| address.to_string())
    };
    use FileKind::{Schedule, Script};
    assert_eq!(address(Script, "", " door ")?, "scripts/door.luau");
    assert_eq!(
        address(Script, "", "npc/Кузнец 2")?,
        "scripts/npc/Кузнец 2.luau"
    );
    assert_eq!(address(Script, "quests", "gate.luau")?, "quests/gate.luau");
    assert_eq!(
        address(Schedule, "", "miller")?,
        "schedules/miller.schedule.ron"
    );
    for wrong in [
        "", " ", "../up", "a//b", "/a", "a\\b", "a#b", "a:b", "a.b", "a/ b",
    ] {
        assert!(address(Script, "", wrong).is_err(), "{wrong:?}");
    }
    Ok(())
}

#[test]
fn a_new_script_is_one_undo_step_and_never_replaces_a_file() -> Result<()> {
    let (mut fixture, player) = Fixture::new()?;
    let edits = fixture.state.scene_edits();
    fixture.make(FileKind::Script, "player", Template::Player, player)?;
    assert_eq!(fixture.state.scene_edits(), edits + 1);
    assert_eq!(fixture.script(player)?.path, "scripts/player.luau");
    assert_eq!(
        fixture.read("scripts/player.luau")?,
        Template::Player.source()
    );
    assert_eq!(fixture.read(BACK_TO_GROUND.0)?, BACK_TO_GROUND.1);

    fixture.state.undo_or_redo(false)?;
    assert_eq!(fixture.script(player)?.path, "");
    assert!(fixture.read("scripts/player.luau").is_ok());
    fixture.state.undo_or_redo(true)?;
    assert_eq!(fixture.script(player)?.path, "scripts/player.luau");

    // The author's changes stay, in the script and in what it shares.
    let root = fixture.state.assets.root().to_owned();
    fs::write(root.join("scripts/player.luau"), "return {}")?;
    fs::write(root.join(BACK_TO_GROUND.0), "return print")?;
    let again = fixture.make(FileKind::Script, "player", Template::Empty, player);
    assert!(again.is_err_and(|error| error.to_string().contains("already exists")));
    assert_eq!(fixture.read("scripts/player.luau")?, "return {}");
    fs::write(root.join("scripts/hero.props.ron"), "{}")?;
    fixture.make(FileKind::Script, "hero", Template::Player, player)?;
    assert_eq!(fixture.read(BACK_TO_GROUND.0)?, "return print");
    assert_eq!(fixture.read("scripts/hero.props.ron")?, "{}");
    Ok(())
}

#[test]
fn a_script_does_not_take_the_name_of_the_module_that_it_uses() -> Result<()> {
    let temp = tempfile::tempdir()?;
    for (path, template) in [
        ("scripts/std/projectile.luau", Template::Projectile),
        ("scripts/std/Back_to_ground.luau", Template::Player),
    ] {
        let error = create_script(temp.path(), path, template)
            .err()
            .context("a refusal")?;
        assert!(error.to_string().contains("choose another name"), "{error}");
    }
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    create_script(temp.path(), "scripts/std/projectile.luau", Template::Empty)
}

#[test]
fn the_player_and_the_camera_of_the_templates_pass_the_check_and_move() -> Result<()> {
    let (mut fixture, player) = Fixture::new()?;
    let camera = fixture
        .state
        .scene()
        .find_by_name("Camera")
        .context("the camera of a new project")?;
    fixture.make(FileKind::Script, "player", Template::Player, player)?;
    fixture.state.add_component(camera, "ScriptComponent")?;
    fixture.make(FileKind::Script, "view", Template::Camera, camera)?;
    for (owner, name, other) in [(player, "camera", camera), (camera, "target", player)] {
        let mut script = fixture.script(owner)?;
        script
            .props
            .insert(name.into(), ScriptPropValue::Entity(Some(other)));
        let entity = fixture.state.resolve(owner)?;
        fixture.state.scene_mut().set_script(entity, script)?;
    }
    fixture.check()?;

    fixture.state.play()?;
    let mut input = InputState::<Key>::default();
    input.press(Key::W);
    let position = |state: &EditorState, uuid| -> Result<Vec3> {
        let entity = state.resolve(uuid)?;
        let pose = state.scene().component::<Transform>(entity);
        Ok(pose.context("a pose")?.position)
    };
    let (start, view) = (
        position(&fixture.state, player)?,
        position(&fixture.state, camera)?,
    );
    for _ in 0..60 {
        fixture
            .state
            .update_scene(Duration::from_micros(16_667), &mut input)?;
    }
    let moved = position(&fixture.state, player)? - start;
    // The camera of a new project looks along -Z.
    assert!(moved.z < -3.0 && moved.x.abs() < 0.1, "{moved}");
    let seen = position(&fixture.state, camera)? - view;
    assert!(seen.length() > 1.0, "{seen}");

    input.press(Key::Space);
    let mut highest = f32::MIN;
    for _ in 0..30 {
        fixture
            .state
            .update_scene(Duration::from_micros(16_667), &mut input)?;
        highest = highest.max(position(&fixture.state, player)?.y);
    }
    assert!(highest > start.y + 0.5, "{highest}");
    Ok(())
}

#[test]
fn every_hook_of_the_empty_script_is_real() -> Result<()> {
    let (mut fixture, player) = Fixture::new()?;
    fixture.make(FileKind::Script, "all", Template::Empty, player)?;
    fixture.check()?;
    // With the comments removed it still compiles and names each hook once.
    let source: String = Template::Empty
        .source()
        .lines()
        .map(|line| line.replacen("-- on_", "on_", 1) + "\n")
        .collect();
    for hook in [
        "start",
        "update",
        "fixed_update",
        "late_update",
        "ui",
        "interact",
        "collision_enter",
        "collision_exit",
        "message",
        "scene_enter",
        "dialogue_event",
        "arrive",
        "equipment_changed",
        "animation_event",
        "reload",
    ] {
        let line = format!("    on_{hook} = function(self");
        assert_eq!(source.matches(&line).count(), 1, "{hook}");
    }
    assert_eq!(source.matches("= function(").count(), 15);
    let path = fixture.state.assets.root().join("scripts/all.luau");
    fs::write(path, source)?;
    fixture.check()
}

#[test]
fn a_new_schedule_starts_at_a_waypoint_of_the_scene() -> Result<()> {
    let (mut fixture, guard) = Fixture::new()?;
    fixture.state.remove_component(guard, "ScriptComponent")?;
    fixture.state.add_component(guard, "Resident")?;
    fixture.state.create_entity(None, None)?;
    let gate = fixture.state.selected.context("a waypoint")?;
    fixture.state.add_component(gate, "Waypoint")?;
    let entity = fixture.state.resolve(gate)?;
    fixture.state.scene_mut().set_waypoint(
        entity,
        engine_scene::Waypoint {
            name: "gate".into(),
        },
    )?;
    fixture.make(FileKind::Schedule, "guard", Template::Empty, guard)?;
    let schedule = Schedule::read(fixture.state.assets.root(), "schedules/guard.schedule.ron")?;
    assert_eq!(schedule.entries().len(), 1);
    assert_eq!(schedule.entries()[0].point, "gate");
    fixture.check()?;
    fixture.state.undo_or_redo(false)?;
    fixture.state.undo_or_redo(true)?;
    let entity = fixture.state.resolve(guard)?;
    let resident = fixture.state.scene().component::<Resident>(entity);
    assert_eq!(
        resident.context("a resident")?.schedule,
        "schedules/guard.schedule.ron"
    );
    Ok(())
}

#[test]
fn a_projectile_of_the_template_hits_what_a_new_script_aims_at() -> Result<()> {
    let (mut fixture, shooter) = Fixture::new()?;
    fixture.make(FileKind::Script, "stone", Template::Projectile, shooter)?;
    assert_eq!(fixture.read(PROJECTILE.0)?, PROJECTILE.1);
    assert_eq!(fixture.read("scripts/stone.props.ron")?, PROJECTILE_PROPS.1);

    // The object with the script becomes a prefab; the shooter gets a script
    // of a few lines, as the comment in the template shows.
    let root = fixture.state.assets.root().to_owned();
    let mut stone = Scene::new();
    let entity = stone.spawn()?;
    stone.set_script(entity, fixture.script(shooter)?)?;
    let context = SerializeContext {
        assets: &fixture.state.assets,
    };
    fs::create_dir_all(root.join("prefabs"))?;
    SceneFile::from_scene(&stone, &context, &fixture.state.components)?
        .write_atomic(&root.join("prefabs/stone.prefab.ron"))?;
    let shoot = r#"return {
        on_start = function(self)
            local x, y, z = self.entity:get_world_position()
            local shot = Scene.spawn_prefab("prefabs/stone.prefab.ron", x, y, z - 0.8)
            shot:send("launch", { velocity = { 0, 0, -20 } })
        end,
    }"#;
    fs::write(root.join("scripts/shooter.luau"), shoot)?;
    let hit = r#"return {
        on_message = function(self, name, data, sender)
            assert(name == "hit" and data.entity == self.entity)
            assert(data.shooter == Scene.find_by_name("Shooter"))
            self.entity:set_position(0, data.point.y, data.point.z)
        end,
    }"#;
    fs::write(root.join("scripts/target.luau"), hit)?;
    let entity = fixture.state.resolve(shooter)?;
    let scene = fixture.state.scene_mut();
    scene.set_tag(entity, Tag("Shooter".into()))?;
    scene.set_script(entity, ScriptComponent::new("scripts/shooter.luau"))?;
    let target = scene.spawn()?;
    let uuid = scene.uuid(target).context("the target")?;
    scene.set_collider(target, ColliderComponent::default())?;
    let far = Transform {
        position: Vec3::new(0.0, 0.5, -6.0),
        ..Transform::default()
    };
    scene.set_transform(target, far)?;
    scene.set_script(target, ScriptComponent::new("scripts/target.luau"))?;
    fixture.check()?;

    fixture.state.play()?;
    let mut input = InputState::<Key>::default();
    for _ in 0..40 {
        fixture
            .state
            .update_scene(Duration::from_micros(16_667), &mut input)?;
    }
    let target = fixture.state.resolve(uuid)?;
    let pose = fixture.state.scene().component::<Transform>(target);
    let point = pose.context("the target")?.position;
    // At the near face of the target, a radius of the stone before it, and a
    // little lower than the shot started.
    assert!((point.z + 5.45).abs() < 0.01, "{point}");
    assert!((0.4..0.95).contains(&point.y), "{point}");
    Ok(())
}
