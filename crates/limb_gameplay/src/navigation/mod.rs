mod points;
mod schedule;

use std::{io, path::PathBuf};

use thiserror::Error;

pub use points::{WaypointProblem, Waypoints};
pub use schedule::{Schedule, ScheduleEntry};

#[derive(Debug, Error)]
pub enum NavigationError {
    #[error("invalid schedule asset path {0:?}; expected a .schedule.ron file under assets")]
    Path(String),
    #[error("cannot read schedule {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid schedule RON: {0}")]
    Parse(#[from] ron::error::SpannedError),
    #[error("invalid schedule: {0}")]
    Invalid(String),
}
