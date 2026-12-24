use std::{fs, time::Duration};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key};
use engine_game::Simulation;
use engine_scene::{
    CharacterController, ColliderComponent, Entity, RenderGlobalTransform, RigidBodyComponent,
    RigidBodyKind, Scene, ScriptComponent, ScriptPropValue, Transform, Uuid,
};
use glam::{Vec2, Vec3};
use tempfile::TempDir;

const SCRIPT: &str = include_str!("../../../assets/scripts/std/third_person_camera.luau");
const PROPS: &str = include_str!("../../../assets/scripts/std/third_person_camera.props.ron");
const STEP: Duration = Duration::from_nanos(16_666_667);

struct Fixture {
    root: TempDir,
    assets: AssetServer,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("scripts"))?;
        fs::write(root.path().join("scripts/camera.luau"), SCRIPT)?;
        fs::write(root.path().join("scripts/camera.props.ron"), PROPS)?;
        let assets = AssetServer::with_root(root.path())?;
        Ok(Self { root, assets })
    }

    fn camera(scene: &mut Scene, target: Uuid) -> Result<Entity> {
        let camera = scene.spawn()?;
        let mut script = ScriptComponent::new("scripts/camera.luau");
        script
            .props
            .insert("target".into(), ScriptPropValue::Entity(Some(target)));
        scene.set_script(camera, script)?;
        Ok(camera)
    }
}

fn visible(scene: &Scene, entity: Entity) -> Result<Vec3> {
    Ok(scene
        .component::<RenderGlobalTransform>(entity)
        .context("fixture entity must have its render transform")?
        .0
        .w_axis
        .truncate())
}

#[test]
fn standard_camera_sweeps_its_radius_and_eases_back_after_occlusion() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let target_id = Uuid::from_u128(1);
    let target = scene.spawn_with_uuid(target_id)?;
    scene.set_character_controller(
        target,
        CharacterController {
            gravity: 0.0,
            ..Default::default()
        },
    )?;
    let camera = Fixture::camera(&mut scene, target_id)?;
    let camera_id = scene.uuid(camera).context("camera fixture UUID")?;
    // Someone close behind the target is not a wall for the camera.
    let stranger = scene.spawn()?;
    scene.set_character_controller(stranger, CharacterController::default())?;
    scene.set_transform(
        stranger,
        Transform {
            position: Vec3::Z * 0.8,
            ..Default::default()
        },
    )?;
    let wall = scene.spawn()?;
    scene.set_collider(wall, ColliderComponent::default())?;
    scene.set_transform(
        wall,
        Transform {
            position: Vec3::Z * 2.0,
            scale: Vec3::new(8.0, 8.0, 0.2),
            ..Default::default()
        },
    )?;
    let mut simulation = Simulation::new(scene);

    simulation.tick(STEP, &fixture.assets)?;
    let blocked = visible(simulation.scene(), camera)?;
    // Wall front z=1.9, sphere radius=0.22 and extra clearance=0.06.
    // The arm must not stop at 0 on its own target capsule.
    assert!(
        blocked.abs_diff_eq(Vec3::new(0.0, 0.5, 1.62), 0.01),
        "expected sphere clearance from wall, got {blocked:?}"
    );

    simulation.scene_mut().despawn_recursive(wall)?;
    let mut previous = blocked.z;
    for _ in 0..60 {
        simulation.tick(STEP, &fixture.assets)?;
        let position = visible(simulation.scene(), camera)?;
        assert!(position.z >= previous && position.z <= 4.501);
        assert!((position.y - 0.5).abs() < 1e-4);
        assert!(
            position.z - previous < 0.6,
            "camera snapped back after the wall was removed"
        );
        previous = position.z;
    }
    assert!((previous - 4.5).abs() < 1e-4);
    assert!(!simulation.is_script_faulted(camera_id));
    Ok(())
}

#[test]
fn standard_camera_uses_visible_pose_on_uneven_frames_and_named_look_axis() -> Result<()> {
    let fixture = Fixture::new()?;
    fs::write(
        fixture.root.path().join("scripts/target.luau"),
        r#"
return {
    on_fixed_update = function(self, dt)
        self.entity:translate(3 * dt, 0, 0)
    end,
}
"#,
    )?;

    let mut scene = Scene::new();
    let target_id = Uuid::from_u128(1);
    let target = scene.spawn_with_uuid(target_id)?;
    scene.set_rigid_body(
        target,
        RigidBodyComponent {
            kind: RigidBodyKind::KinematicPositionBased,
            ..Default::default()
        },
    )?;
    scene.set_script(target, ScriptComponent::new("scripts/target.luau"))?;
    let camera = Fixture::camera(&mut scene, target_id)?;
    let camera_id = scene.uuid(camera).context("camera fixture UUID")?;
    let mut simulation = Simulation::new(scene);
    let mut input = InputState::<Key>::default();

    for us in [7_000, 23_000, 16_700, 33_000, 11_000]
        .into_iter()
        .cycle()
        .take(120)
    {
        simulation.tick_with_input(Duration::from_micros(us), &fixture.assets, &mut input)?;
        let boom = visible(simulation.scene(), camera)? - visible(simulation.scene(), target)?;
        assert!(boom.abs_diff_eq(Vec3::new(0.0, 0.5, 4.5), 1e-4), "{boom:?}");
    }

    // A large input tests both the direction of yaw and the pitch's upper limit.
    input.add_mouse_delta(Vec2::new(125.0, -10_000.0));
    simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    let boom = visible(simulation.scene(), camera)? - visible(simulation.scene(), target)?;
    let boom_dir = (boom - Vec3::Y * 0.5).normalize();
    let yaw = -0.03125_f32; // 125 counts at the default 0.00025 radians/count.
    let horizontal = 45_f32.to_radians().cos();
    assert!(
        boom_dir.abs_diff_eq(
            Vec3::new(yaw.sin() * horizontal, -horizontal, yaw.cos() * horizontal),
            1e-4
        ),
        "{boom_dir:?}"
    );
    assert!(!simulation.is_script_faulted(target_id));
    assert!(!simulation.is_script_faulted(camera_id));
    Ok(())
}

#[test]
fn standard_camera_wheel_uses_project_axis_and_authored_distance_limits() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let target_id = Uuid::from_u128(1);
    let target = scene.spawn_with_uuid(target_id)?;
    let camera = Fixture::camera(&mut scene, target_id)?;
    let mut script = ScriptComponent::new("scripts/camera.luau");
    script
        .props
        .insert("target".into(), ScriptPropValue::Entity(Some(target_id)));
    script
        .props
        .insert("min_distance".into(), ScriptPropValue::Number(2.0));
    script
        .props
        .insert("max_distance".into(), ScriptPropValue::Number(6.0));
    scene.set_script(camera, script)?;

    let mut simulation = Simulation::new(scene);
    let mut input = InputState::<Key>::default();
    input.add_mouse_wheel(1.0);
    simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    let distance = |simulation: &Simulation| -> Result<f32> {
        Ok((visible(simulation.scene(), camera)? - visible(simulation.scene(), target)?).z)
    };
    assert!((distance(&simulation)? - 4.0).abs() < 1e-4);

    // Without another wheel event the target distance does not change.
    simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    assert!((distance(&simulation)? - 4.0).abs() < 1e-4);

    input.add_mouse_wheel(100.0);
    simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    assert!((distance(&simulation)? - 2.0).abs() < 1e-4);

    input.add_mouse_wheel(-100.0);
    for _ in 0..100 {
        simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    }
    assert!((distance(&simulation)? - 6.0).abs() < 1e-4);
    Ok(())
}

#[test]
fn standard_mouse_look_is_slow_on_both_axes_and_independent_of_frame_time() -> Result<()> {
    let fixture = Fixture::new()?;
    for (delta, frames) in [
        (Vec2::new(80.0, 40.0), [STEP, STEP]),
        (
            Vec2::new(80.0, 40.0),
            [Duration::from_millis(8), Duration::from_millis(32)],
        ),
    ] {
        let mut scene = Scene::new();
        let target_id = Uuid::from_u128(1);
        let target = scene.spawn_with_uuid(target_id)?;
        let camera = Fixture::camera(&mut scene, target_id)?;
        let mut simulation = Simulation::new(scene);
        let mut input = InputState::default();
        for dt in frames {
            input.add_mouse_delta(delta / 2.0);
            simulation.tick_with_input(dt, &fixture.assets, &mut input)?;
        }
        let boom = visible(simulation.scene(), camera)? - visible(simulation.scene(), target)?;
        let rotation = simulation
            .scene()
            .component::<Transform>(camera)
            .context("camera transform")?
            .rotation;
        assert!(
            rotation.abs_diff_eq(
                glam::Quat::from_euler(glam::EulerRot::YXZ, -0.02, -0.01, 0.0),
                1e-5
            ),
            "{rotation:?}"
        );
        simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
        assert!(boom.abs_diff_eq(
            visible(simulation.scene(), camera)? - visible(simulation.scene(), target)?,
            1e-5
        ));
    }
    Ok(())
}

#[test]
fn alderbrook_has_the_standard_camera_and_only_adds_its_look() {
    let look = [
        "local style = require(\"scripts/village_look\")\n\n",
        "        style.update(self)\n",
    ];
    let mut script =
        include_str!("../../../examples/village/assets/scripts/std/third_person_camera.luau")
            .to_owned();
    for line in look {
        assert_eq!(script.matches(line).count(), 1, "{line:?}");
        script = script.replace(line, "");
    }
    assert_eq!(script, SCRIPT);
    assert_eq!(
        PROPS,
        include_str!("../../../examples/village/assets/scripts/std/third_person_camera.props.ron")
    );
}

/// The target aims while the player holds "jump". It is at the origin, and the
/// camera looks along -Z.
fn aiming(fixture: &Fixture, walls: &[(Vec3, Vec3)]) -> Result<(Simulation, Entity)> {
    fs::write(
        fixture.root.path().join("scripts/target.luau"),
        r#"return {
            on_update = function(self)
                local aims = Input.action_pressed("jump")
                if aims ~= self.state.aims then
                    self.state.aims = aims
                    self.props.camera:send("aim", aims)
                end
            end,
        }"#,
    )?;
    fs::write(
        fixture.root.path().join("scripts/target.props.ron"),
        r#"{ "camera": Entity(None) }"#,
    )?;
    let mut scene = Scene::new();
    let target_id = Uuid::from_u128(1);
    let target = scene.spawn_with_uuid(target_id)?;
    let still = CharacterController {
        gravity: 0.0,
        ..Default::default()
    };
    scene.set_character_controller(target, still)?;
    let camera = Fixture::camera(&mut scene, target_id)?;
    let mut script = ScriptComponent::new("scripts/target.luau");
    let link = ScriptPropValue::Entity(scene.uuid(camera));
    script.props.insert("camera".into(), link);
    scene.set_script(target, script)?;
    for &(position, scale) in walls {
        let wall = scene.spawn()?;
        scene.set_collider(wall, ColliderComponent::default())?;
        let transform = Transform {
            position,
            scale,
            ..Default::default()
        };
        scene.set_transform(wall, transform)?;
    }
    Ok((Simulation::new(scene), camera))
}

#[test]
fn aiming_brings_the_camera_over_the_shoulder_and_back_without_a_jump() -> Result<()> {
    let fixture = Fixture::new()?;
    let (mut simulation, camera) = aiming(&fixture, &[])?;
    let mut input = InputState::<Key>::default();
    let (away, close) = (Vec3::new(0.0, 0.5, 4.5), Vec3::new(0.6, 0.5, 2.0));
    simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
    let mut last = visible(simulation.scene(), camera)?;
    assert!(last.abs_diff_eq(away, 1e-5), "{last}");
    for (held, goal) in [(true, close), (false, away)] {
        if held {
            input.press(Key::Space);
        } else {
            input.release(Key::Space);
        }
        for _ in 0..90 {
            simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
            let now = visible(simulation.scene(), camera)?;
            assert!(now.distance(goal) <= last.distance(goal) + 1e-5, "{now}");
            assert!(now.distance(last) < 0.5, "a jump from {last} to {now}");
            last = now;
        }
        assert!(last.abs_diff_eq(goal, 0.01), "{last} instead of {goal}");
    }
    assert!(last.abs_diff_eq(away, 1e-3), "{last}");

    // The same way in the same time, whatever the frame rate is.
    let mut places = Vec::new();
    for frames in [6, 24] {
        let (mut simulation, camera) = aiming(&fixture, &[])?;
        let mut input = InputState::<Key>::default();
        input.press(Key::Space);
        // The message arrives at the end of the first frame.
        simulation.tick_with_input(Duration::from_millis(1), &fixture.assets, &mut input)?;
        for _ in 0..frames {
            let dt = Duration::from_millis(120) / frames;
            simulation.tick_with_input(dt, &fixture.assets, &mut input)?;
        }
        places.push(visible(simulation.scene(), camera)?.x);
    }
    assert!((places[0] - places[1]).abs() < 0.01, "{places:?}");
    Ok(())
}

#[test]
fn aiming_next_to_a_wall_leaves_the_camera_on_the_same_side_of_it() -> Result<()> {
    // The camera is a sphere of 0.22 m and keeps 0.06 m of clearance.
    let fixture = Fixture::new()?;
    let right = (Vec3::X * 0.7, Vec3::new(0.2, 8.0, 12.0));
    let back = (Vec3::Z * 1.5, Vec3::new(12.0, 8.0, 0.2));
    for (walls, goal) in [
        (vec![right], Vec3::new(0.32, 0.5, 2.0)),
        (vec![back], Vec3::new(0.6, 0.5, 1.12)),
        (vec![right, back], Vec3::new(0.32, 0.5, 1.12)),
    ] {
        let (mut simulation, camera) = aiming(&fixture, &walls)?;
        let mut input = InputState::<Key>::default();
        input.press(Key::Space);
        for frame in 0..240 {
            if frame == 120 {
                input.release(Key::Space);
            }
            simulation.tick_with_input(STEP, &fixture.assets, &mut input)?;
            let now = visible(simulation.scene(), camera)?;
            assert!(now.x < 0.36 || walls[0] != right, "{now} in the wall");
            assert!(now.z < 1.16 || !walls.contains(&back), "{now} in the wall");
            if frame == 119 {
                assert!(now.abs_diff_eq(goal, 0.01), "{now} instead of {goal}");
            }
        }
        let rest = visible(simulation.scene(), camera)?;
        assert!(rest.x.abs() < 1e-3, "{rest}");
    }
    Ok(())
}
