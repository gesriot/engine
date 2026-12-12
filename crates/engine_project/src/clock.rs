use engine_core::parse_time_of_day;
use serde::{Deserialize, Serialize};

use crate::ProjectError;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockConfig {
    pub day: u32,
    pub minute_of_day: u16,
    /// Game seconds per real second.
    pub scale: f64,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ClockManifest {
    day: u32,
    time: String,
    scale: f64,
}

impl Default for ClockManifest {
    fn default() -> Self {
        Self {
            day: 1,
            time: "08:00".to_owned(),
            scale: 30.0,
        }
    }
}

impl ClockManifest {
    pub(crate) fn is_default(&self) -> bool {
        self.day == 1 && self.time == "08:00" && self.scale == 30.0
    }

    pub(crate) fn compile(&self) -> Result<ClockConfig, ProjectError> {
        if self.day == 0 {
            return Err(ProjectError::ClockDay);
        }
        let minute_of_day = parse_time_of_day(&self.time)
            .ok_or_else(|| ProjectError::ClockTime(self.time.clone()))?;
        if !self.scale.is_finite() || self.scale < 0.0 {
            return Err(ProjectError::ClockScale);
        }
        Ok(ClockConfig {
            day: self.day,
            minute_of_day,
            scale: self.scale,
        })
    }
}
