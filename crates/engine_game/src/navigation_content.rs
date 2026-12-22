use std::{collections::BTreeMap, path::Path, sync::Arc};

use engine_assets::{AssetPath, AssetServer};
use engine_gameplay::{NavigationError, Schedule, Waypoints};
use engine_navigation::{NavMap, Walker};
use engine_physics::StaticColliders;
use engine_project::Project;
use engine_scene::{
    CharacterController, ComponentRegistry, DeserializeContext, Entity, Scene, SceneFile, Tag, Uuid,
};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files,
};

const EXTENSION: &str = ".schedule.ron";

/// Check waypoints and schedules via the same scene expansion as Play. Only
/// scenes that contain navigation records or prefab instances need loading.
pub fn validate_navigation_project(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (files, mut problems) = project_files(root);
    let mut schedules = BTreeMap::new();
    for file in files.iter().filter(|file| has_suffix(file, EXTENSION)) {
        let Some(relative) = file.strip_prefix(root).ok().and_then(Path::to_str) else {
            problems.push(issue(
                file,
                "schedule path is not representable as an asset path",
            ));
            continue;
        };
        let relative = relative.replace('\\', "/");
        let schedule = match Schedule::read(root, &relative) {
            Ok(schedule) => Some(schedule),
            Err(NavigationError::Parse(source)) => {
                let mut problem = issue(file, format!("invalid schedule RON: {}", source.code));
                problem.line = Some(source.span.start.line);
                problems.push(problem);
                None
            }
            Err(error) => {
                problems.push(issue(file, error.to_string()));
                None
            }
        };
        schedules.insert(relative, schedule);
    }

    let registry = ComponentRegistry::new();
    let mut assets = None;
    for file in files.iter().filter(|file| {
        ![EXTENSION, ".prefab.ron", ".recovered.ron"]
            .iter()
            .any(|suffix| has_suffix(file, suffix))
    }) {
        let Ok(scene) = SceneFile::read(file) else {
            continue;
        };
        if !scene.entities.iter().any(|entity| {
            ["Waypoint", "Resident", "PrefabInstance"]
                .iter()
                .any(|component| entity.components.contains_key(*component))
        }) {
            continue;
        }
        if assets.is_none() {
            match AssetServer::with_root(root) {
                Ok(server) => assets = Some(server),
                Err(error) => {
                    problems.push(issue(root, error_with_causes(&error)));
                    break;
                }
            }
        }
        let assets = assets.as_mut().expect("asset server is initialized above");
        let scene = match scene.into_scene(&mut DeserializeContext::new(assets), &registry) {
            Ok(scene) => scene,
            Err(error) => {
                problems.push(issue(file, error_with_causes(&error)));
                continue;
            }
        };
        let mut waypoints = Waypoints::default();
        waypoints.refresh(&scene);
        problems.extend(
            waypoints
                .problems()
                .iter()
                .map(|error| issue(file, error.to_string())),
        );

        let mut walks = Vec::new();
        scene.visit_residents(|entity, uuid, resident| {
            let path = resident
                .schedule
                .parse::<AssetPath>()
                .map_or_else(|_| resident.schedule.clone(), |path| path.to_string());
            let schedule =
                schedules
                    .entry(path)
                    .or_insert_with_key(|path| match Schedule::read(root, path) {
                        Ok(schedule) => Some(schedule),
                        Err(error) => {
                            problems.push(issue(
                                file,
                                format!("resident {uuid}: schedule {path:?}: {error}"),
                            ));
                            None
                        }
                    });
            let Some(schedule) = schedule else {
                return;
            };
            let mut goals = Vec::new();
            for entry in schedule.entries() {
                if waypoints.position(&entry.point).is_some() {
                    goals.push(entry.point.clone());
                } else {
                    problems.push(issue(
                        file,
                        format!(
                            "resident {uuid}: schedule {:?} names unknown waypoint {:?}",
                            resident.schedule, entry.point
                        ),
                    ));
                }
            }
            let walker = scene
                .component::<CharacterController>(entity)
                .map_or_else(Walker::default, |controller| Walker::from(&*controller));
            walks.push((resident_name(&scene, entity, uuid), walker, goals));
        });
        check_ways(file, &scene, assets, &waypoints, &walks, &mut problems);
    }
    problems
        .sort_unstable_by(|a, b| (&a.file, a.line, &a.message).cmp(&(&b.file, b.line, &b.message)));
    problems.dedup();
    problems
}

fn resident_name(scene: &Scene, entity: Entity, uuid: Uuid) -> String {
    match scene.component::<Tag>(entity) {
        Some(tag) => format!("{:?} ({uuid})", tag.0),
        None => uuid.to_string(),
    }
}

/// Every waypoint must be on the map, and residents must be able to walk from
/// each goal of their schedules to the next one.
fn check_ways(
    file: &Path,
    scene: &Scene,
    assets: &AssetServer,
    waypoints: &Waypoints,
    walks: &[(String, Walker, Vec<String>)],
    problems: &mut Vec<ProjectProblem>,
) {
    if waypoints.iter().next().is_none() {
        return;
    }
    let geometry = Arc::new(StaticColliders::collect(scene, assets).geometry(assets));
    let mut maps: Vec<(Walker, Option<NavMap>)> = Vec::new();
    let mut walkers: Vec<_> = walks.iter().map(|(_, walker, _)| *walker).collect();
    if walkers.is_empty() {
        walkers.push(Walker::default());
    }
    for walker in walkers {
        if maps.iter().any(|(known, _)| *known == walker) {
            continue;
        }
        let map = match NavMap::build(Arc::clone(&geometry), walker) {
            Ok(map) => Some(map),
            Err(error) => {
                problems.push(issue(file, error.to_string()));
                None
            }
        };
        if let Some(map) = &map {
            for (name, position) in waypoints.iter() {
                if map.place(position).is_none() {
                    problems.push(issue(
                        file,
                        format!(
                            "waypoint {name:?} is off the map for characters of radius {} and height {}",
                            walker.radius, walker.height
                        ),
                    ));
                }
            }
        }
        maps.push((walker, map));
    }
    for (resident, walker, goals) in walks {
        let Some(map) = maps
            .iter()
            .find_map(|(known, map)| (known == walker).then_some(map.as_ref()).flatten())
        else {
            continue;
        };
        for (index, from) in goals.iter().enumerate() {
            let to = &goals[(index + 1) % goals.len()];
            let place = |name: &str| waypoints.position(name).and_then(|point| map.place(point));
            if let (Some(a), Some(b)) = (place(from), place(to))
                && !map.connected(a, b)
            {
                problems.push(issue(
                    file,
                    format!("resident {resident}: no way from waypoint {from:?} to {to:?}"),
                ));
            }
        }
    }
}
