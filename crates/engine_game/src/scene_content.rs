use std::fs;

use engine_assets::AssetServer;
use engine_project::Project;
use engine_scene::{ComponentRegistry, DeserializeContext, PrefabAsset, SceneFile};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files, script_files,
};

/// Documents with a suffix of their own, checked by the other validators.
const OTHER_DOCUMENTS: [&str; 8] = [
    ".dialogue.ron",
    ".bp.ron",
    ".props.ron",
    ".terrain.ron",
    ".item.ron",
    ".schedule.ron",
    ".markers.ron",
    ".recovered.ron",
];

/// Every scene and prefab must load, and every script must compile. The other
/// validators look inside readable scenes only and skip the rest.
pub fn validate_scenes_and_scripts(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (mut files, mut problems) = project_files(root);
    files.sort();
    let mut assets = match AssetServer::with_root(root) {
        Ok(assets) => assets,
        Err(error) => return vec![issue(root, error_with_causes(&error))],
    };
    let registry = ComponentRegistry::new();
    for file in files {
        if has_suffix(&file, ".prefab.ron") {
            if let Err(error) = PrefabAsset::read(&file) {
                problems.push(issue(&file, error_with_causes(&error)));
            }
            continue;
        }
        if OTHER_DOCUMENTS
            .iter()
            .any(|suffix| has_suffix(&file, suffix))
        {
            continue;
        }
        // A project may keep its own data in plain .ron files. Only a scene
        // lists entities, and that much is readable even in a broken file.
        let looks_like_scene = file == project.startup_scene_path()
            || fs::read(&file).is_ok_and(|bytes| bytes.windows(9).any(|text| text == b"entities:"));
        if !looks_like_scene {
            continue;
        }
        let mut context = DeserializeContext::new(&mut assets);
        let loaded =
            SceneFile::read(&file).and_then(|scene| scene.into_scene(&mut context, &registry));
        if let Err(error) = loaded {
            problems.push(issue(&file, error_with_causes(&error)));
        }
        for missing in context.unavailable() {
            problems.push(issue(&file, format!("unavailable asset, {missing}")));
        }
    }
    let (scripts, script_problems) = script_files(root);
    problems.extend(script_problems);
    for file in scripts {
        let name = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .display()
            .to_string();
        let checked = match fs::read_to_string(&file) {
            Ok(source) => engine_scripting::check_script_syntax(&name, &source)
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(message) = checked {
            problems.push(issue(&file, message));
        }
    }
    problems
}
