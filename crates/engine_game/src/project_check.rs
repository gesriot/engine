use engine_localization::Severity;
use engine_project::Project;

use crate::{
    ProjectProblem, dialogue_content::issue, validate_clip_markers, validate_dialogue_project,
    validate_item_project, validate_navigation_project, validate_scenes_and_scripts,
    validate_terrain_project,
};

type Check = fn(&Project) -> Vec<ProjectProblem>;

/// The parts of `engine_runtime --check`, each with its name in messages. An
/// export runs the same ones and can stop or show progress between them.
pub const PROJECT_CHECKS: [(&str, Check); 7] = [
    ("UI", validate_ui),
    ("dialogue", validate_dialogue_project),
    ("navigation", validate_navigation_project),
    ("terrain", validate_terrain_project),
    ("clip marker", validate_clip_markers),
    ("item", validate_item_project),
    ("scene or script", validate_scenes_and_scripts),
];

fn validate_ui(project: &Project) -> Vec<ProjectProblem> {
    let report = engine_localization::validate_project_ui(
        project.root(),
        project.languages(),
        project.default_language(),
    );
    let mut problems = Vec::new();
    for diagnostic in report.diagnostics() {
        match diagnostic.severity {
            Severity::Warning => tracing::warn!("{diagnostic}"),
            // The message names the language and the file.
            Severity::Error => problems.push(issue(
                &project.root().join("locales"),
                diagnostic.message.as_str(),
            )),
        }
    }
    problems
}
