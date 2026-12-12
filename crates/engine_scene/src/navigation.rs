use serde::{Deserialize, Serialize};

use crate::Uuid;

/// An authored vertex in a scene's bidirectional route graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Waypoint {
    pub name: String,
    pub links: Vec<Uuid>,
}

impl Default for Waypoint {
    fn default() -> Self {
        Self {
            name: "waypoint".into(),
            links: Vec::new(),
        }
    }
}

/// Authoring data only. Clock, path cursor and arrival live in the simulation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resident {
    pub schedule: String,
    pub speed: f32,
    pub arrival_radius: f32,
    pub walk_clip: Option<String>,
}

impl Default for Resident {
    fn default() -> Self {
        Self {
            schedule: String::new(),
            speed: 1.5,
            arrival_radius: 0.2,
            walk_clip: None,
        }
    }
}
