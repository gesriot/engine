use std::path::Path;

use engine_assets::{AssetPath, AssetServer, MarkerFile};
use engine_project::Project;

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files,
};

const EXTENSION: &str = ".markers.ron";

/// Every marker file must sit beside a model and fit its clips.
pub fn validate_clip_markers(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (mut files, mut problems) = project_files(root);
    files.retain(|file| has_suffix(file, EXTENSION));
    if files.is_empty() {
        return problems;
    }
    let mut assets = match AssetServer::with_root(root) {
        Ok(assets) => assets,
        Err(error) => return vec![issue(root, error_with_causes(&error))],
    };
    for file in files {
        let Some(model) = model_beside(root, &file) else {
            problems.push(issue(&file, "there is no .glb or .gltf model of this name"));
            continue;
        };
        let loaded = assets.load_gltf_model(&model);
        let model = match loaded.map(|handle| assets.gltf_model(handle)) {
            Ok(Some(model)) => model,
            Ok(None) => continue,
            Err(error) => {
                let error = error_with_causes(&error);
                problems.push(issue(&file, format!("model {model}: {error}")));
                continue;
            }
        };
        match MarkerFile::read(&file) {
            Ok(markers) => problems.extend(
                markers
                    .problems(model)
                    .iter()
                    .map(|problem| issue(&file, error_with_causes(problem))),
            ),
            Err(error) => problems.push(issue(&file, error_with_causes(&error))),
        }
    }
    problems
}

fn model_beside(root: &Path, markers: &Path) -> Option<AssetPath> {
    let name = markers.file_name()?.to_str()?;
    let stem = name.get(..name.len() - EXTENSION.len())?;
    ["glb", "gltf"].into_iter().find_map(|extension| {
        let model = markers.with_file_name(format!("{stem}.{extension}"));
        let path = model.strip_prefix(root).ok()?.to_str()?;
        model.is_file().then(|| path.parse().ok())?
    })
}
