use std::path::Path;

use engine_assets::{AssetPath, AssetServer};
use engine_project::Project;
use engine_scene::{ComponentRegistry, DeserializeContext, SceneFile};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files,
};

/// Validate authored terrain files (including unplaced ones), as well as terrain
/// transforms and references in scene documents and prefabs.
pub fn validate_terrain_project(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (files, mut problems) = project_files(root);
    let mut assets = match AssetServer::with_root(root) {
        Ok(assets) => assets,
        Err(error) => {
            problems.push(issue(root, error_with_causes(&error)));
            return problems;
        }
    };
    let registry = ComponentRegistry::new();
    for file in files.iter().filter(|file| has_suffix(file, ".terrain.ron")) {
        let address = file
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .and_then(|path| path.parse::<AssetPath>().ok());
        match address {
            Some(address) if address.to_string().starts_with("terrains/") => {
                if let Err(error) = assets.load_terrain(&address) {
                    problems.push(issue(file, error_with_causes(&error)));
                }
            }
            _ => problems.push(issue(file, "expected a .terrain.ron asset under terrains/")),
        }
    }
    for file in files
        .iter()
        .filter(|file| !has_suffix(file, ".recovered.ron"))
    {
        let Ok(scene) = SceneFile::read(file) else {
            continue;
        };
        if !scene.entities.iter().any(|entity| {
            entity.components.contains_key("Terrain")
                || entity.components.contains_key("PrefabInstance")
        }) {
            continue;
        }
        if let Err(error) = scene.into_scene(&mut DeserializeContext::new(&mut assets), &registry) {
            problems.push(issue(file, error_with_causes(&error)));
        }
    }
    problems
}
