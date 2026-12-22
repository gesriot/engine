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
    // Alderbrook ships its own script schema; keep the two defaults aligned.
    assert_eq!(
        PROPS,
        include_str!("../../../examples/village/assets/scripts/std/third_person_camera.props.ron")
    );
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
