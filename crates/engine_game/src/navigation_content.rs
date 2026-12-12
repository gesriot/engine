use std::{collections::BTreeMap, path::Path};

use engine_assets::{AssetPath, AssetServer};
use engine_gameplay::{NavigationError, Schedule, WaypointGraph};
use engine_project::Project;
use engine_scene::{ComponentRegistry, DeserializeContext, SceneFile};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files,
};

const EXTENSION: &str = ".schedule.ron";

/// Check route and schedule data via the same scene expansion as Play. Only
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
        let mut graph = WaypointGraph::default();
        graph.refresh(&scene);
        problems.extend(
            graph
                .problems()
                .iter()
                .map(|error| issue(file, error.to_string())),
        );

        scene.visit_residents(|_, uuid, resident| {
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
            if let Some(schedule) = schedule {
                for entry in schedule.entries() {
                    if graph.position(&entry.point).is_none() {
                        problems.push(issue(
                            file,
                            format!(
                                "resident {uuid}: schedule {:?} names unknown waypoint {:?}",
                                resident.schedule, entry.point
                            ),
                        ));
                    }
                }
            }
        });
    }
    problems
        .sort_unstable_by(|a, b| (&a.file, a.line, &a.message).cmp(&(&b.file, b.line, &b.message)));
    problems.dedup();
    problems
}
