use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{ColliderComponent, ColliderShape, RigidBodyComponent};
use glam::{Quat, Vec2};

use super::*;

struct Fixture {
    scene: Scene,
    physics: PhysicsWorld,
    assets: AssetServer,
    character: Entity,
}

impl Fixture {
    fn new(position: Vec3, config: CharacterController) -> Result<Self> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let physics = PhysicsWorld::new();
        let character = scene.spawn()?;
        scene.set_transform(
            character,
            Transform {
                position,
                ..Default::default()
            },
        )?;
        scene.set_character_controller(character, config)?;
        Ok(Self {
            scene,
            physics,
            assets,
            character,
        })
    }

    fn solid(&mut self, position: Vec3, rotation: Quat, half_extents: Vec3) -> Result<Entity> {
        let entity = self.scene.spawn()?;
        self.scene.set_transform(
            entity,
            Transform {
                position,
                rotation,
                ..Default::default()
            },
        )?;
        self.scene.set_collider(
            entity,
            ColliderComponent {
                shape: ColliderShape::Cuboid { half_extents },
                ..Default::default()
            },
        )?;
        Ok(entity)
    }

    fn ground(&mut self) -> Result<()> {
        self.solid(Vec3::Y * -0.2, Quat::IDENTITY, Vec3::new(20.0, 0.2, 20.0))?;
        Ok(())
    }

    fn tick(&mut self, n: usize) -> Result<()> {
        for _ in 0..n {
            self.scene.snapshot_physics_transforms();
            self.physics.sync_in(&mut self.scene, &self.assets)?;
            self.physics.step();
            self.physics.sync_out(&mut self.scene);
        }
        Ok(())
    }

    fn position(&self, entity: Entity) -> Result<Vec3> {
        self.scene
            .component::<Transform>(entity)
            .map(|pose| pose.position)
            .context("fixture transform")
    }

    fn grounded(&self) -> bool {
        self.physics
            .character_motion(self.character)
            .is_some_and(|motion| motion.grounded)
    }

    fn walk_x(&mut self, speed: f32) {
        assert!(
            self.physics
                .set_character_move_velocity(self.character, Vec2::new(speed, 0.0))
        );
    }
}

#[test]
fn capsule_climbs_a_step_but_stops_at_a_wall() -> Result<()> {
    let mut f = Fixture::new(Vec3::new(-1.0, 0.94, 0.0), Default::default())?;
    f.ground()?;
    f.solid(
        Vec3::new(0.7, 0.12, 0.0),
        Quat::IDENTITY,
        Vec3::new(0.7, 0.12, 2.0),
    )?;
    f.solid(
        Vec3::new(1.4, 0.8, 0.0),
        Quat::IDENTITY,
        Vec3::new(0.1, 0.8, 2.0),
    )?;
    f.tick(20)?;
    assert!(f.grounded());
    f.walk_x(3.0);
    f.tick(80)?;
    let position = f.position(f.character)?;
    assert!(
        (0.97..=1.01).contains(&position.x),
        "capsule should stop before the wall: {position:?}"
    );
    assert!(
        (position.y - 1.15).abs() < 0.025,
        "capsule should stand on the step: {position:?}"
    );
    assert!(f.grounded());
    Ok(())
}

#[test]
fn capsule_climbs_a_walkable_slope_and_refuses_a_steeper_slope() -> Result<()> {
    let fixture = |degrees: f32| -> Result<_> {
        let mut f = Fixture::new(
            Vec3::new(-0.9, 0.94, 0.0),
            CharacterController {
                step_height: 0.0,
                ..Default::default()
            },
        )?;
        f.ground()?;
        let angle = degrees.to_radians();
        let rotation = Quat::from_rotation_z(angle);
        let center = rotation * Vec3::new(2.0, -0.1, 0.0);
        f.solid(center, rotation, Vec3::new(2.0, 0.1, 1.0))?;
        f.tick(20)?;
        f.walk_x(2.0);
        f.tick(85)?;
        f.position(f.character)
    };
    let allowed = fixture(40.0)?;
    let blocked = fixture(60.0)?;
    assert!(
        allowed.x > 0.7 && allowed.y > 1.6,
        "walkable slope: {allowed:?}"
    );
    assert!(
        blocked.x < 0.25 && blocked.y < 1.1,
        "steep slope: {blocked:?}"
    );
    Ok(())
}

#[test]
fn a_jump_lands_again_and_cannot_repeat_midair() -> Result<()> {
    let mut f = Fixture::new(Vec3::Y * 0.94, Default::default())?;
    f.ground()?;
    f.tick(20)?;
    let initial = f.position(f.character)?;
    assert!(f.grounded());
    assert!(f.physics.jump_character(f.character, 5.0));
    f.tick(12)?;
    assert!(!f.grounded());
    assert!(!f.physics.jump_character(f.character, 5.0));
    assert!(f.position(f.character)?.y > initial.y + 0.7);
    f.tick(70)?;
    assert!(f.grounded());
    assert!((f.position(f.character)?.y - initial.y).abs() < 0.005);
    Ok(())
}

#[test]
fn moving_a_capsule_pushes_a_dynamic_cube_with_configured_force() -> Result<()> {
    let displacement = |push_force| -> Result<f32> {
        let mut f = Fixture::new(
            Vec3::new(-1.2, 0.94, 0.0),
            CharacterController {
                push_force,
                ..Default::default()
            },
        )?;
        f.ground()?;
        let cube = f.solid(Vec3::Y * 0.4, Quat::IDENTITY, Vec3::splat(0.4))?;
        f.scene.set_rigid_body(
            cube,
            RigidBodyComponent {
                mass: 20.0,
                ..Default::default()
            },
        )?;
        f.tick(20)?;
        f.walk_x(2.0);
        f.tick(60)?;
        Ok(f.position(cube)?.x)
    };
    let pushed = displacement(CharacterController::default().push_force)?;
    let unchanged = displacement(0.0)?;
    assert!(pushed > 0.8, "push moved the cube only {pushed}m");
    assert!(
        unchanged.abs() < 0.01,
        "zero force moved the cube {unchanged}m"
    );
    Ok(())
}

#[test]
fn sphere_cast_detects_wall_radius_and_ignores_the_subject_and_sensors() -> Result<()> {
    let mut f = Fixture::new(Vec3::Y, Default::default())?;
    let wall = f.solid(
        Vec3::new(0.0, 1.0, 3.0),
        Quat::IDENTITY,
        Vec3::new(2.0, 2.0, 0.1),
    )?;
    let sensor = f.solid(Vec3::new(0.0, 1.0, 1.0), Quat::IDENTITY, Vec3::splat(0.2))?;
    f.scene.set_collider(
        sensor,
        ColliderComponent {
            shape: ColliderShape::Ball { radius: 0.2 },
            is_sensor: true,
            ..Default::default()
        },
    )?;
    // The query must work before Rapier's first step as well.
    f.physics.sync_in(&mut f.scene, &f.assets)?;
    let hit = f
        .physics
        .sphere_cast(Vec3::Y, Vec3::Z, 0.25, 4.0, |entity| entity != f.character)
        .context("camera sphere hits the wall")?;
    assert_eq!(hit.entity, wall);
    assert!(hit.normal.abs_diff_eq(Vec3::NEG_Z, 1e-5), "{hit:?}");
    assert!((hit.distance - 2.65).abs() < 0.001, "{hit:?}");
    assert!(hit.position.abs_diff_eq(Vec3::new(0.0, 1.0, 2.65), 0.001));
    let overlap = f
        .physics
        .sphere_cast(Vec3::Y, Vec3::Z, 0.25, 4.0, |_| true)
        .context("initial overlap")?;
    assert_eq!(overlap.entity, f.character);
    assert_eq!(overlap.distance, 0.0);
    Ok(())
}

#[test]
fn controller_does_not_use_visual_scale_and_cleans_up_its_collider() -> Result<()> {
    let mut f = Fixture::new(Vec3::Y * 0.94, Default::default())?;
    f.ground()?;
    f.scene.set_transform(
        f.character,
        Transform {
            position: Vec3::Y * 0.94,
            rotation: Quat::from_rotation_z(1.2),
            scale: Vec3::new(2.0, 4.0, 1.0),
        },
    )?;
    f.tick(20)?;
    assert!(f.grounded());
    assert!((f.position(f.character)?.y - 0.91).abs() < 0.002);
    assert_eq!(f.physics.collider_count(), 2);
    f.scene.despawn_recursive(f.character)?;
    f.tick(2)?;
    assert_eq!(f.physics.collider_count(), 1);
    assert!(f.physics.character_motion(f.character).is_none());
    Ok(())
}

#[test]
fn disabled_controller_has_no_capsule_and_stays_until_it_is_enabled() -> Result<()> {
    let mut f = Fixture::new(Vec3::Y * 0.94, Default::default())?;
    f.ground()?;
    // Neither of these may take over while the controller is off.
    f.scene
        .set_rigid_body(f.character, RigidBodyComponent::default())?;
    f.scene
        .set_collider(f.character, ColliderComponent::default())?;
    f.tick(20)?;
    assert_eq!(f.physics.collider_count(), 2);
    let (above, down) = (Vec3::Y * 5.0, Vec3::NEG_Y);
    let first = |f: &Fixture| f.physics.raycast(above, down, 9.0).map(|hit| hit.entity);
    assert_eq!(first(&f), Some(f.character));
    f.walk_x(3.0);
    f.tick(5)?;

    f.scene.set_character_enabled(f.character, false)?;
    f.scene.set_transform(
        f.character,
        Transform {
            position: Vec3::Y * 3.0,
            ..Default::default()
        },
    )?;
    f.tick(20)?;
    assert_eq!(f.position(f.character)?, Vec3::Y * 3.0);
    assert_eq!(f.physics.collider_count(), 1);
    assert_ne!(first(&f), Some(f.character));
    assert!(f.physics.character_motion(f.character).is_none());
    assert!(!f.physics.set_character_move_velocity(f.character, Vec2::X));

    f.scene.set_character_enabled(f.character, true)?;
    f.tick(80)?;
    assert!(f.grounded());
    let position = f.position(f.character)?;
    assert!(position.abs_diff_eq(Vec3::Y * 0.91, 0.002), "{position:?}");
    Ok(())
}
