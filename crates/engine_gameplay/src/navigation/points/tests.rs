use anyhow::{Context, Result};
use engine_scene::{Transform, Waypoint};

use super::*;

fn point(scene: &mut Scene, id: u128, name: &str, position: Vec3) -> Result<()> {
    let point = scene.spawn_with_uuid(Uuid::from_u128(id))?;
    scene.set_transform(
        point,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    scene.set_waypoint(point, Waypoint { name: name.into() })?;
    Ok(())
}

#[test]
fn a_revision_follows_names_and_parents_but_not_unrelated_changes() -> Result<()> {
    let mut scene = Scene::new();
    point(&mut scene, 1, "point", Vec3::X)?;
    let entity = scene
        .entity_by_uuid(Uuid::from_u128(1))
        .context("fixture point")?;
    let parent = scene.spawn()?;
    scene.set_parent(entity, Some(parent))?;
    let mut points = Waypoints::default();
    assert!(points.refresh(&scene));
    let revision = points.revision();
    assert_eq!(points.position("point"), Some(Vec3::X));
    scene.set_transform(
        parent,
        Transform {
            position: Vec3::Z,
            ..Default::default()
        },
    )?;
    assert!(points.refresh(&scene));
    assert_eq!(points.revision(), revision + 1);
    assert_eq!(points.position("point"), Some(Vec3::X + Vec3::Z));
    scene.propagate_transforms();
    let actor = scene.spawn()?;
    scene.set_transform(
        actor,
        Transform {
            position: Vec3::X,
            ..Default::default()
        },
    )?;
    assert!(!points.refresh(&scene));
    scene.set_waypoint(
        entity,
        Waypoint {
            name: "renamed".into(),
        },
    )?;
    assert!(points.refresh(&scene));
    assert_eq!(points.position("point"), None);
    assert!(points.position("renamed").is_some());
    scene.despawn_recursive(entity)?;
    assert!(points.refresh(&scene));
    assert_eq!(points.iter().count(), 0);
    Ok(())
}

#[test]
fn empty_and_repeated_names_are_reported() -> Result<()> {
    let mut scene = Scene::new();
    point(&mut scene, 1, "bench", Vec3::ZERO)?;
    point(&mut scene, 2, " ", Vec3::Z)?;
    point(&mut scene, 3, "bench", Vec3::X)?;
    let mut points = Waypoints::default();
    points.refresh(&scene);
    assert_eq!(
        points.problems(),
        [
            WaypointProblem::EmptyName(Uuid::from_u128(2)),
            WaypointProblem::DuplicateName {
                name: "bench".into(),
                first: Uuid::from_u128(1),
                second: Uuid::from_u128(3),
            },
        ]
    );
    // The first of the two keeps the name.
    assert_eq!(points.iter().collect::<Vec<_>>(), [("bench", Vec3::ZERO)]);
    Ok(())
}
