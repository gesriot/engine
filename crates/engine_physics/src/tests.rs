use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::logging::LogBuffer;
use engine_scene::{
    ColliderComponent, ColliderShape, ComponentRegistry, Entity, PhysicsTeleport,
    PreviousTransform, RenderGlobalTransform, RigidBodyComponent, RigidBodyKind, Scene, Transform,
};
use glam::{Quat, Vec3};
use tracing::Level;
use tracing_subscriber::prelude::*;

use crate::{CollisionEvent, PhysicsWorld};

fn cuboid(half_extents: Vec3) -> ColliderComponent {
    ColliderComponent {
        shape: ColliderShape::Cuboid { half_extents },
        ..ColliderComponent::default()
    }
}

fn spawn(
    scene: &mut Scene,
    position: Vec3,
    kind: Option<RigidBodyKind>,
    collider: ColliderComponent,
) -> Result<Entity> {
    let entity = scene.spawn()?;
    scene.set_transform(
        entity,
        Transform {
            position,
            ..Transform::default()
        },
    )?;
    if let Some(kind) = kind {
        scene.set_rigid_body(
            entity,
            RigidBodyComponent {
                kind,
                ..RigidBodyComponent::default()
            },
        )?;
    }
    scene.set_collider(entity, collider)?;
    Ok(entity)
}

fn run_steps(
    scene: &mut Scene,
    world: &mut PhysicsWorld,
    assets: &AssetServer,
    count: usize,
) -> Result<()> {
    for _ in 0..count {
        scene.snapshot_physics_transforms();
        world.sync_in(scene, assets)?;
        world.step();
        world.sync_out(scene);
    }
    scene.propagate_transforms();
    Ok(())
}

fn physics_x(scene: &Scene, entity: Entity) -> Result<f32> {
    Ok(scene
        .component::<Transform>(entity)
        .context("missing transform")?
        .position
        .x)
}

fn render_pos(scene: &Scene, entity: Entity) -> Result<Vec3> {
    Ok(scene
        .component::<RenderGlobalTransform>(entity)
        .context("missing render transform")?
        .0
        .w_axis
        .truncate())
}

#[test]
fn dynamic_cube_falls_and_settles_on_a_fixed_floor() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    spawn(
        &mut scene,
        Vec3::NEG_Y * 0.5,
        Some(RigidBodyKind::Fixed),
        cuboid(Vec3::new(10.0, 0.5, 10.0)),
    )?;
    let cube = spawn(
        &mut scene,
        Vec3::Y * 4.0,
        Some(RigidBodyKind::Dynamic),
        cuboid(Vec3::splat(0.5)),
    )?;
    run_steps(&mut scene, &mut world, &assets, 240)?;
    let settled = scene
        .component::<Transform>(cube)
        .context("missing settled cube")?
        .position
        .y;
    assert!((settled - 0.5).abs() < 0.02, "settled center at {settled}");
    assert_eq!(world.body_count(), 2);
    assert_eq!(world.collider_count(), 2);
    Ok(())
}

#[test]
fn raycast_hits_scaled_cpu_triangle_mesh_before_first_step() -> Result<()> {
    let assets = AssetServer::new()?;
    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let ground = spawn(
        &mut scene,
        Vec3::Y * 2.0,
        None,
        ColliderComponent {
            shape: ColliderShape::TriMesh {
                mesh: plane,
                source_mesh_path: None,
            },
            ..ColliderComponent::default()
        },
    )?;
    scene.set_transform(
        ground,
        Transform {
            position: Vec3::Y * 2.0,
            scale: Vec3::new(-4.0, 1.0, 2.0),
            ..Transform::default()
        },
    )?;
    world.sync_in(&mut scene, &assets)?;
    let hit = world
        .raycast(Vec3::new(1.5, 6.0, 0.75), Vec3::NEG_Y * 3.0, 10.0)
        .context("scaled triangle mesh should cover the ray")?;
    assert_eq!(hit.entity, ground);
    assert!(hit.position.abs_diff_eq(Vec3::new(1.5, 2.0, 0.75), 1e-5));
    assert!(hit.normal.dot(Vec3::Y) > 0.99);
    assert!((hit.distance - 4.0).abs() < 1e-5);
    assert!(
        world
            .raycast(Vec3::new(2.1, 6.0, 0.75), Vec3::NEG_Y, 10.0)
            .is_none()
    );
    assert!(
        world
            .raycast(Vec3::new(1.5, 6.0, 0.75), Vec3::NEG_Y, 3.9)
            .is_none()
    );
    Ok(())
}

#[test]
fn kinematic_platform_moves_in_rapier_pushes_cube_and_interpolates() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let platform = spawn(
        &mut scene,
        Vec3::NEG_Y * 0.5,
        Some(RigidBodyKind::KinematicPositionBased),
        ColliderComponent {
            friction: 1.0,
            ..cuboid(Vec3::new(4.0, 0.5, 4.0))
        },
    )?;
    let cube = spawn(
        &mut scene,
        Vec3::Y,
        Some(RigidBodyKind::Dynamic),
        ColliderComponent {
            friction: 1.0,
            ..cuboid(Vec3::splat(0.5))
        },
    )?;
    run_steps(&mut scene, &mut world, &assets, 120)?;
    assert!(physics_x(&scene, cube)?.abs() < 0.01);

    for index in 0..60 {
        scene.snapshot_physics_transforms();
        scene.set_transform(
            platform,
            Transform {
                position: Vec3::new((index + 1) as f32 * 0.025, -0.5, 0.0),
                ..Transform::default()
            },
        )?;
        world.sync_in(&mut scene, &assets)?;
        world.step();
        world.sync_out(&mut scene);
    }
    // This edge was outside the body's original bounds, but is inside its
    // moved Rapier shape; testing world raycast is independent of scene TRS.
    let hit = world
        .raycast(Vec3::new(5.25, 5.0, 0.0), Vec3::NEG_Y, 10.0)
        .context("platform moved in Rapier")?;
    assert_eq!(hit.entity, platform);
    assert!(
        physics_x(&scene, cube)? > 0.8,
        "friction should drag the dynamic cube"
    );
    scene.propagate_transforms();
    scene.update_render_transforms(0.5);
    assert!((render_pos(&scene, platform)?.x - 1.4875).abs() < 1e-4);
    Ok(())
}

#[test]
fn removed_entities_and_colliders_leave_no_ghost_hits() -> Result<()> {
    let assets = AssetServer::new()?;
    let registry = ComponentRegistry::new();
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let a = spawn(
        &mut scene,
        Vec3::ZERO,
        Some(RigidBodyKind::Dynamic),
        cuboid(Vec3::ONE),
    )?;
    let b = spawn(&mut scene, Vec3::X * 5.0, None, cuboid(Vec3::ONE))?;
    world.sync_in(&mut scene, &assets)?;
    assert_eq!(
        world
            .raycast(Vec3::Y * 4.0, Vec3::NEG_Y, 10.0)
            .map(|hit| hit.entity),
        Some(a)
    );
    assert_eq!(
        world
            .raycast(Vec3::new(5.0, 4.0, 0.0), Vec3::NEG_Y, 10.0)
            .map(|hit| hit.entity),
        Some(b)
    );
    scene.despawn_recursive(a)?;
    registry
        .get("ColliderComponent")
        .context("collider registration")?
        .remove(&mut scene, b)?;
    world.sync_in(&mut scene, &assets)?;
    assert!(world.raycast(Vec3::Y * 4.0, Vec3::NEG_Y, 10.0).is_none());
    assert!(
        world
            .raycast(Vec3::new(5.0, 4.0, 0.0), Vec3::NEG_Y, 10.0)
            .is_none()
    );
    assert_eq!(world.body_count(), 0);
    assert_eq!(world.collider_count(), 0);
    Ok(())
}

#[test]
fn standalone_child_uses_world_pose_and_descendant_bodies_warn_once() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let parent = scene.spawn()?;
    scene.set_transform(
        parent,
        Transform {
            position: Vec3::new(3.0, 1.0, 0.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(2.0),
        },
    )?;
    let child = spawn(&mut scene, Vec3::X, None, cuboid(Vec3::splat(0.4)))?;
    scene.set_parent(child, Some(parent))?;
    world.sync_in(&mut scene, &assets)?;
    let origin = Vec3::new(3.0, 5.0, -2.0);
    let hit = world
        .raycast(origin, Vec3::NEG_Y, 10.0)
        .context("standalone child world collider")?;
    assert_eq!(hit.entity, child);
    // Update the ancestor without first propagating its world matrix.
    let mut pose = *scene
        .component::<Transform>(parent)
        .context("parent transform")?;
    pose.position.x += 4.0;
    scene.set_transform(parent, pose)?;
    world.sync_in(&mut scene, &assets)?;
    assert!(world.raycast(origin, Vec3::NEG_Y, 10.0).is_none());
    let moved = origin + Vec3::X * 4.0;
    assert_eq!(
        world.raycast(moved, Vec3::NEG_Y, 10.0).map(|h| h.entity),
        Some(child)
    );

    scene.set_rigid_body(
        parent,
        RigidBodyComponent {
            kind: RigidBodyKind::Fixed,
            ..RigidBodyComponent::default()
        },
    )?;
    scene.set_rigid_body(child, RigidBodyComponent::default())?;
    let log = LogBuffer::new(16);
    tracing::subscriber::with_default(tracing_subscriber::registry().with(log.clone()), || {
        for _ in 0..3 {
            world.sync_in(&mut scene, &assets)?;
        }
        Ok::<_, crate::PhysicsError>(())
    })?;
    assert_eq!(world.body_count(), 1);
    assert_eq!(world.collider_count(), 0);
    assert!(world.raycast(moved, Vec3::NEG_Y, 10.0).is_none());
    let warned = log.snapshot();
    assert_eq!(
        warned
            .iter()
            .filter(|e| e.level == Level::WARN && e.message.contains("RigidBody on a nonroot"))
            .count(),
        1
    );
    assert_eq!(
        warned
            .iter()
            .filter(|e| e.level == Level::WARN && e.message.contains("Collider on a descendant"))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn dynamic_trimesh_is_ignored_with_one_warning() -> Result<()> {
    let assets = AssetServer::new()?;
    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    spawn(
        &mut scene,
        Vec3::ZERO,
        Some(RigidBodyKind::Dynamic),
        ColliderComponent {
            shape: ColliderShape::TriMesh {
                mesh: plane,
                source_mesh_path: None,
            },
            ..ColliderComponent::default()
        },
    )?;
    let log = LogBuffer::new(8);
    tracing::subscriber::with_default(tracing_subscriber::registry().with(log.clone()), || {
        run_steps(&mut scene, &mut world, &assets, 3)
    })?;
    assert_eq!(world.body_count(), 1);
    assert_eq!(world.collider_count(), 0);
    assert_eq!(
        log.snapshot()
            .iter()
            .filter(|e| e.level == Level::WARN
                && e.message.contains("TriMesh collider on a Dynamic body"))
            .count(),
        1
    );
    Ok(())
}

#[test]
fn interpolation_reaches_endpoints_and_visual_child_inherits_teleport() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let root = spawn(
        &mut scene,
        Vec3::Y * 2.0,
        Some(RigidBodyKind::Dynamic),
        cuboid(Vec3::splat(0.3)),
    )?;
    let child = scene.spawn()?;
    scene.set_transform(
        child,
        Transform {
            position: Vec3::X,
            ..Transform::default()
        },
    )?;
    scene.set_parent(child, Some(root))?;
    world.sync_in(&mut scene, &assets)?;
    scene.snapshot_physics_transforms();
    let former = *scene
        .component::<PreviousTransform>(root)
        .context("previous transform")?;
    world.step();
    world.sync_out(&mut scene);
    let fallen = *scene
        .component::<Transform>(root)
        .context("Root Transform")?;
    assert!(fallen.position.y < former.0.position.y);
    scene.propagate_transforms();
    for alpha in [0.0, 0.5, 1.0] {
        scene.update_render_transforms(alpha);
        let expected = former.0.position.lerp(fallen.position, alpha);
        assert!(render_pos(&scene, root)?.abs_diff_eq(expected, 1e-6));
        assert!(render_pos(&scene, child)?.abs_diff_eq(expected + Vec3::X, 1e-6));
    }

    let raised = Transform {
        position: Vec3::new(5.0, 9.0, 1.0),
        rotation: Quat::from_rotation_y(1.0),
        ..Transform::default()
    };
    scene.set_transform(root, raised)?;
    scene.mark_physics_teleport(root)?;
    world.sync_in(&mut scene, &assets)?;
    assert_eq!(
        scene
            .component::<PreviousTransform>(root)
            .context("previous transform")?
            .0,
        raised
    );
    assert!(
        !scene
            .component::<PhysicsTeleport>(root)
            .context("teleport flag")?
            .0
    );
    assert_eq!(
        world
            .raycast(raised.position + Vec3::Y * 2.0, Vec3::NEG_Y, 5.0)
            .map(|h| h.entity),
        Some(root)
    );
    scene.propagate_transforms();
    scene.update_render_transforms(0.0);
    assert!(render_pos(&scene, root)?.abs_diff_eq(raised.position, 1e-6));
    assert!(
        render_pos(&scene, child)?.abs_diff_eq(raised.position + raised.rotation * Vec3::X, 1e-6)
    );
    Ok(())
}

#[test]
fn collision_events_include_start_and_removal_end_for_entity_pair() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let sensor = spawn(
        &mut scene,
        Vec3::ZERO,
        None,
        ColliderComponent {
            is_sensor: true,
            ..cuboid(Vec3::ONE)
        },
    )?;
    let cube = spawn(
        &mut scene,
        Vec3::ZERO,
        Some(RigidBodyKind::Dynamic),
        cuboid(Vec3::splat(0.2)),
    )?;
    let pair = |a, b| (a == sensor && b == cube) || (a == cube && b == sensor);
    world.sync_in(&mut scene, &assets)?;
    world.step();
    assert!(
        world
            .events()
            .iter()
            .any(|event| matches!(*event, CollisionEvent::CollisionStart { a, b } if pair(a,b)))
    );
    scene.despawn_recursive(sensor)?;
    world.sync_in(&mut scene, &assets)?;
    world.step();
    assert!(
        world
            .events()
            .iter()
            .any(|event| matches!(*event, CollisionEvent::CollisionEnd { a, b } if pair(a,b)))
    );
    world.step();
    assert!(world.events().is_empty());
    Ok(())
}

#[test]
fn sphere_overlap_finds_every_solid_shape_once_from_near_to_far() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    let shaped = |shape| ColliderComponent {
        shape,
        ..Default::default()
    };
    let ball = shaped(ColliderShape::Ball { radius: 0.5 });
    let capsule = shaped(ColliderShape::Capsule {
        half_height: 0.5,
        radius: 0.25,
    });
    let plane = shaped(ColliderShape::TriMesh {
        mesh: assets.mesh_handle(&"builtin://plane".parse()?)?,
        source_mesh_path: None,
    });
    let around = spawn(&mut scene, Vec3::ZERO, None, cuboid(Vec3::splat(0.25)))?;
    let near = spawn(
        &mut scene,
        Vec3::new(1.5, 0.0, 0.0),
        Some(RigidBodyKind::Dynamic),
        ball,
    )?;
    let upright = spawn(&mut scene, Vec3::new(0.0, 0.75, 1.5), None, capsule)?;
    let floor = spawn(&mut scene, Vec3::Y * -1.5, None, plane)?;
    // Turned by 45 degrees: the corner reaches 1.7 m, a box around it more.
    let corner = spawn(
        &mut scene,
        Vec3::new(-1.7 - 2.0_f32.sqrt(), 0.0, 0.0),
        None,
        cuboid(Vec3::ONE),
    )?;
    let position = Vec3::new(-1.7 - 2.0_f32.sqrt(), 0.0, 0.0);
    scene.set_transform(
        corner,
        Transform {
            position,
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_4),
            ..Default::default()
        },
    )?;
    let hero = scene.spawn()?;
    scene.set_transform(
        hero,
        Transform {
            position: Vec3::new(0.0, 0.0, -1.2),
            ..Default::default()
        },
    )?;
    scene.set_character_controller(hero, Default::default())?;
    spawn(
        &mut scene,
        Vec3::X * 0.3,
        None,
        ColliderComponent {
            is_sensor: true,
            ..cuboid(Vec3::ONE)
        },
    )?;
    spawn(&mut scene, Vec3::X * 9.0, None, cuboid(Vec3::ONE))?;
    // Colliders answer before the first step, like the casts.
    world.sync_in(&mut scene, &assets)?;

    let found = world.overlap_sphere(Vec3::ZERO, 2.0, None);
    let expected = [
        (around, 0.0),
        (hero, 0.9),
        (near, 1.0),
        (upright, 1.270_691),
        (floor, 1.5),
        (corner, 1.7),
    ];
    assert_eq!(
        found.iter().map(|hit| hit.entity).collect::<Vec<_>>(),
        expected.map(|(entity, _)| entity)
    );
    for (hit, (_, distance)) in found.iter().zip(expected) {
        assert!((hit.distance - distance).abs() < 1e-4, "{hit:?}");
        assert_eq!(scene.uuid(hit.entity), Some(hit.uuid));
    }
    // The reach ends exactly at the radius and one entity may be left out.
    let found = world.overlap_sphere(Vec3::ZERO, 1.05, Some(around));
    let found: Vec<_> = found.iter().map(|hit| hit.entity).collect();
    assert_eq!(found, [hero, near]);
    assert!(world.overlap_sphere(Vec3::NAN, 1.0, None).is_empty());
    assert!(world.overlap_sphere(Vec3::ZERO, 0.0, None).is_empty());
    Ok(())
}

#[test]
fn sphere_overlap_orders_equal_distances_by_uuid() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut world = PhysicsWorld::new();
    for position in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z, Vec3::Y] {
        spawn(&mut scene, position, None, cuboid(Vec3::splat(0.25)))?;
    }
    world.sync_in(&mut scene, &assets)?;
    let found = world.overlap_sphere(Vec3::ZERO, 1.0, None);
    assert_eq!(found.len(), 5);
    assert!(found.is_sorted_by_key(|hit| hit.uuid), "{found:?}");
    Ok(())
}
