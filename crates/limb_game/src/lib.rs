//! Headless game simulation shared by the editor and standalone runtime.

mod dialogue_content;
mod equipment_visuals;
mod item_content;
mod marker_content;
mod navigation_content;
#[cfg(test)]
mod prefab_demo_tests;
mod prefab_watcher;
mod project_check;
#[cfg(test)]
mod save_demo_tests;
mod scene_content;
#[cfg(test)]
mod script_tests;
mod simulation;
mod terrain_content;
#[cfg(test)]
mod terrain_tests;
#[cfg(test)]
mod village_tests;

pub use dialogue_content::{
    ProjectProblem, ProjectProblem as DialogueProblem, dialogue_project_files,
    validate_dialogue_project,
};
pub use equipment_visuals::EquipmentVisuals;
pub use item_content::validate_item_project;
pub use marker_content::validate_clip_markers;
pub use navigation_content::validate_navigation_project;
pub use prefab_watcher::PrefabWatcher;
pub use project_check::PROJECT_CHECKS;
pub use scene_content::validate_scenes_and_scripts;
pub use simulation::{FIXED_DT, Simulation, SimulationError, SimulationTimings};
pub use terrain_content::validate_terrain_project;
