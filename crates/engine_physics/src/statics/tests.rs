use anyhow::Result;
use engine_scene::{ColliderComponent, ColliderShape, Entity, Terrain};
use glam::Quat;

use super::*;
use crate::PhysicsWorld;

#[path = "../../../shared/terrain_fixtures/mod.rs"]
mod terrain_fixtures;

fn put(scene: &mut Scene, position: Vec3, shape: ColliderShape) -> Result<Entity> {
    let entity = scene.spawn()?;
    scene.set_transform(
        entity,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        entity,
        ColliderComponent {
            shape,
            ..Default::default()
        },
    )?;
    Ok(entity)
}

fn body(kind: RigidBodyKind) -> RigidBodyComponent {
    RigidBodyComponent {
        kind,
        ..Default::default()
    }
}

const CUBE: ColliderShape = ColliderShape::Cuboid {
    half_extents: Vec3::splat(0.5),
};

/// The highest triangle that faces up over a point.
fn top(geometry: &StaticGeometry, at: Vec2) -> Option<f32> {
    let solids = geometry.triangles.iter().filter_map(|corners| {
        let [a, b, c] = corners.map(|corner| geometry.vertices[corner as usize]);
        let normal = (b - a).cross(c - a);
        let inside = [(a, b), (b, c), (c, a)]
            .iter()
            .all(|&(a, b)| (b - a).xz().perp_dot(at - a.xz()) <= 0.0);
        (normal.y > 1e-6 && inside)
            .then(|| a.y - (normal.x * (at.x - a.x) + normal.z * (at.y - a.z)) / normal.y)
    });
    solids
        .chain(
            geometry
                .terrains
                .iter()
                .filter_map(|grid| grid.height_at(at)),
        )
        .max_by(f32::total_cmp)
}

#[test]
fn static_geometry_matches_what_a_ray_hits_in_the_physics() -> Result<()> {
    let temp = tempfile::tempdir()?;
    terrain_fixtures::write_to(temp.path())?;
    let mut assets = AssetServer::with_root(temp.path())?;
    let path = terrain_fixtures::PATH.parse()?;
    assets.load_terrain(&path)?;
    let mut scene = Scene::new();
    let ground = scene.spawn()?;
    scene.set_terrain(ground, Terrain { path })?;
    scene.set_transform(
        ground,
        Transform {
            position: Vec3::new(-1.0, -2.0, 8.0),
            ..Default::default()
        },
    )?;

    let slab = put(&mut scene, Vec3::new(-6.0, 0.2, 0.0), CUBE)?;
    scene.set_transform(
        slab,
        Transform {
            position: Vec3::new(-6.0, 0.2, 0.0),
            rotation: Quat::from_euler(glam::EulerRot::YXZ, 0.7, 0.2, -0.3),
            scale: Vec3::new(2.0, 0.6, 1.4),
        },
    )?;
    put(
        &mut scene,
        Vec3::new(-3.0, 0.0, 0.0),
        ColliderShape::Ball { radius: 0.9 },
    )?;
    let capsule = ColliderShape::Capsule {
        half_height: 0.6,
        radius: 0.5,
    };
    let log = put(&mut scene, Vec3::ZERO, capsule)?;
    scene.set_transform(
        log,
        Transform {
            rotation: Quat::from_rotation_z(1.2),
            ..Default::default()
        },
    )?;
    let mesh = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let ramp = put(
        &mut scene,
        Vec3::new(3.0, 0.0, 0.0),
        ColliderShape::TriMesh {
            mesh,
            source_mesh_path: None,
        },
    )?;
    scene.set_transform(
        ramp,
        Transform {
            position: Vec3::new(3.0, 0.0, 0.0),
            rotation: Quat::from_rotation_z(0.3),
            scale: Vec3::new(-1.5, 1.0, 2.0),
        },
    )?;
    let fixed = put(&mut scene, Vec3::new(6.0, 0.0, 0.0), CUBE)?;
    scene.set_rigid_body(fixed, body(RigidBodyKind::Fixed))?;
    // A child without a body is placed through its parent.
    let child = put(&mut scene, Vec3::new(0.0, 0.0, 3.0), CUBE)?;
    scene.set_parent(child, Some(ramp))?;

    // None of these stand still or stop anyone.
    let mut others = Vec::new();
    for (x, kind) in [
        (-6.0, RigidBodyKind::Dynamic),
        (-3.0, RigidBodyKind::KinematicPositionBased),
    ] {
        let entity = put(&mut scene, Vec3::new(x, 0.0, -4.0), CUBE)?;
        scene.set_rigid_body(entity, body(kind))?;
        let below = put(&mut scene, Vec3::new(0.0, 0.0, -2.0), CUBE)?;
        scene.set_parent(below, Some(entity))?;
        others.extend([entity, below]);
    }
    let sensor = put(&mut scene, Vec3::new(0.0, 0.0, -4.0), CUBE)?;
    scene.set_collider(
        sensor,
        ColliderComponent {
            shape: CUBE,
            is_sensor: true,
            ..Default::default()
        },
    )?;
    let walker = put(&mut scene, Vec3::new(3.0, 0.0, -4.0), CUBE)?;
    scene.set_character_controller(walker, CharacterController::default())?;
    others.extend([sensor, walker]);
    scene.propagate_transforms();

    let layout = StaticColliders::collect(&scene, &assets);
    assert_eq!(layout.solids.len(), 6);
    assert_eq!(layout, StaticColliders::collect(&scene, &assets));
    let geometry = layout.geometry(&assets);
    assert_eq!(geometry.convex.len(), 5);

    let mut world = PhysicsWorld::new();
    world.sync_in(&mut scene, &assets)?;
    world.step();
    let mut hits = 0;
    for column in -40..=40 {
        for row in -25..=55 {
            let at = Vec2::new(column as f32, row as f32) * 0.2 + 0.013;
            let origin = Vec3::new(at.x, 10.0, at.y);
            let ray = world
                .raycast_where(origin, Vec3::NEG_Y, 20.0, |entity, _| {
                    !others.contains(&entity)
                })
                .map(|hit| (hit.position.y, hit.normal.y));
            match (ray, top(&geometry, at)) {
                // Round shapes lose a little at the rim.
                (Some((_, up)), _) if up < 0.5 => {}
                (Some((ray, _)), Some(top)) => {
                    hits += 1;
                    assert!((ray - top).abs() < 0.04, "{at}: {ray} and {top}");
                }
                (None, None) => {}
                (ray, top) => panic!("{at}: {ray:?} and {top:?}"),
            }
        }
    }
    assert!(hits > 600, "{hits}");

    scene.set_transform(
        fixed,
        Transform {
            position: Vec3::new(6.0, 0.1, 0.0),
            ..Default::default()
        },
    )?;
    assert_ne!(layout, StaticColliders::collect(&scene, &assets));
    Ok(())
}
