//! Where a character can walk in a scene, and how to get from place to place.
//!
//! A [`NavMap`] is built from the geometry that never moves, the same that the
//! physics uses, for one size of character. It is split into square tiles of
//! convex polygons; a [`Route`] is the shortest line through a chain of them.
//! Nothing here knows about rendering, scripts or the editor.

mod build;
mod guide;
mod map;
mod maps;
mod route;
mod search;
#[cfg(test)]
mod tests;

use engine_scene::CharacterController;

pub use build::NavBuild;
pub use guide::Guide;
pub use map::{NavMap, Place};
pub use maps::NavMaps;
pub use route::{Heading, Route};
pub use search::Search;

#[derive(Debug, thiserror::Error)]
pub enum NavigationError {
    #[error("the scene spans {width:.0} x {depth:.0} m, too large for a navigation map")]
    TooLarge { width: f32, depth: f32 },
    #[error("cannot start a thread for the navigation map")]
    Thread(#[source] std::io::Error),
    #[error("the construction of the navigation map stopped unexpectedly")]
    Stopped,
}

/// The dimensions that decide where a character fits. Characters with equal
/// ones share a map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Walker {
    pub radius: f32,
    pub height: f32,
    pub step_height: f32,
    pub max_slope_angle: f32,
}

impl From<&CharacterController> for Walker {
    fn from(controller: &CharacterController) -> Self {
        Self {
            radius: controller.radius,
            height: controller.height,
            step_height: controller.step_height,
            max_slope_angle: controller.max_slope_angle,
        }
    }
}

impl Default for Walker {
    fn default() -> Self {
        Self::from(&CharacterController::default())
    }
}
