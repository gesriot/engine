use anyhow::Result;
use engine_scene::Transform;

use super::*;

fn vertex(scene: &mut Scene, id: u128, name: &str, position: Vec3, links: &[u128]) -> Result<()> {
    let point = scene.spawn_with_uuid(Uuid::from_u128(id))?;
    scene.set_transform(
        point,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    scene.set_waypoint(
        point,
        Waypoint {
            name: name.into(),
            links: links.iter().copied().map(Uuid::from_u128).collect(),
        },
    )?;
    Ok(())
}

#[test]
fn shortest_path_uses_distance_not_hop_count_and_reports_unreachable() -> Result<()> {
    let mut scene = Scene::new();
    vertex(&mut scene, 1, "start", Vec3::ZERO, &[2, 3])?;
    vertex(&mut scene, 2, "detour", Vec3::X * 100.0, &[1, 5])?;
    vertex(&mut scene, 3, "short-b", Vec3::Z, &[1, 4])?;
    vertex(&mut scene, 4, "short-c", Vec3::Z * 2.0, &[3, 5])?;
    vertex(&mut scene, 5, "goal", Vec3::Z * 3.0, &[2, 4])?;
    vertex(&mut scene, 6, "isolated", Vec3::X * 30.0, &[])?;
    let mut graph = WaypointGraph::default();
    assert!(graph.refresh(&scene));
    assert!(graph.problems().is_empty());
    let mut route = graph.route(Vec3::Y, "goal").expect("goal is reachable");
    assert_eq!(
        route.points(),
        [Vec3::ZERO, Vec3::Z, Vec3::Z * 2.0, Vec3::Z * 3.0]
    );
    assert_eq!(graph.searches(), 1);
    assert!(!graph.refresh(&scene));
    assert_eq!(route.next_target(Vec3::Y, 0.1), Some(Vec3::Z));
    assert_eq!(
        route.next_target(Vec3::Y + Vec3::Z, 0.1),
        Some(Vec3::Z * 2.0)
    );
    assert_eq!(graph.searches(), 1, "following a route does not run A*");
    assert!(graph.route(Vec3::Y, "isolated").is_none());
    assert_eq!(graph.searches(), 2);
    assert!(graph.route(Vec3::Y, "unknown").is_none());
    assert_eq!(graph.searches(), 2, "unknown goal never enters A*");
    Ok(())
}

#[test]
fn graph_revision_observes_dirty_parent_and_links_but_not_unrelated_changes() -> Result<()> {
    let mut scene = Scene::new();
    vertex(&mut scene, 1, "point", Vec3::X, &[])?;
    let point = scene
        .entity_by_uuid(Uuid::from_u128(1))
        .expect("fixture point");
    let parent = scene.spawn()?;
    scene.set_parent(point, Some(parent))?;
    let mut graph = WaypointGraph::default();
    assert!(graph.refresh(&scene));
    let revision = graph.revision();
    assert_eq!(graph.position("point"), Some(Vec3::X));
    scene.set_transform(
        parent,
        Transform {
            position: Vec3::Z,
            ..Default::default()
        },
    )?;
    assert!(graph.refresh(&scene));
    assert_eq!(graph.revision(), revision + 1);
    assert_eq!(graph.position("point"), Some(Vec3::X + Vec3::Z));
    scene.propagate_transforms();
    let actor = scene.spawn()?;
    scene.set_transform(
        actor,
        Transform {
            position: Vec3::X,
            ..Default::default()
        },
    )?;
    assert!(!graph.refresh(&scene));
    scene.set_waypoint(
        point,
        Waypoint {
            name: "point".into(),
            links: vec![Uuid::from_u128(2)],
        },
    )?;
    assert!(graph.refresh(&scene));
    assert_eq!(graph.revision(), revision + 2);
    Ok(())
}

#[test]
fn invalid_topology_reports_duplicate_missing_and_one_sided_links() -> Result<()> {
    let mut scene = Scene::new();
    vertex(&mut scene, 1, "duplicate", Vec3::ZERO, &[1, 2, 99])?;
    vertex(&mut scene, 2, "other bank", Vec3::Z, &[])?;
    vertex(&mut scene, 3, "duplicate", Vec3::X, &[])?;
    let mut graph = WaypointGraph::default();
    graph.refresh(&scene);
    let from = Uuid::from_u128(1);
    assert!(graph.problems().contains(&WaypointProblem::DuplicateName {
        name: "duplicate".into(),
        first: from,
        second: Uuid::from_u128(3),
    }));
    assert!(graph.problems().contains(&WaypointProblem::AsymmetricLink {
        from,
        to: Uuid::from_u128(2),
    }));
    assert!(graph.problems().contains(&WaypointProblem::MissingLink {
        from,
        to: Uuid::from_u128(99),
    }));
    assert!(graph.problems().contains(&WaypointProblem::SelfLink(from)));
    assert!(graph.route(Vec3::ZERO, "other bank").is_none());
    Ok(())
}
