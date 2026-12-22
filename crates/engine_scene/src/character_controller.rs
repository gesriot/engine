use serde::{Deserialize, Serialize};

use crate::SceneError;

// Character geometry is independent of the visual Transform's scale/rotation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterController {
    /// Without it the character has no capsule and stays where it is.
    #[serde(skip_serializing_if = "crate::is_true")]
    pub enabled: bool,
    pub radius: f32,
    /// Total height, including both hemispheres.
    pub height: f32,
    /// Maximum automatic step height, in meters; zero disables stepping.
    pub step_height: f32,
    /// Maximum climb angle measured from the horizontal, in radians.
    pub max_slope_angle: f32,
    /// Maximum snap distance when walking off a ledge; zero disables snapping.
    pub snap_to_ground: f32,
    /// Downward acceleration in m/s².
    pub gravity: f32,
    /// Limit on the total horizontal force applied to dynamic bodies, in newtons.
    pub push_force: f32,
}

impl Default for CharacterController {
    fn default() -> Self {
        Self {
            enabled: true,
            radius: 0.3,
            height: 1.8,
            step_height: 0.3,
            max_slope_angle: std::f32::consts::FRAC_PI_4,
            snap_to_ground: 0.15,
            gravity: 9.81,
            push_force: 300.0,
        }
    }
}

impl CharacterController {
    pub fn capsule_half_height(self) -> f32 {
        self.height * 0.5 - self.radius
    }

    pub(crate) fn validate(self) -> Result<(), SceneError> {
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return Err(SceneError::InvalidPhysicsField("character capsule radius"));
        }
        if !self.height.is_finite() || self.capsule_half_height() < 0.0 {
            return Err(SceneError::InvalidPhysicsField("character capsule height"));
        }
        if !(0.0..std::f32::consts::FRAC_PI_2).contains(&self.max_slope_angle) {
            return Err(SceneError::InvalidPhysicsField("character climb angle"));
        }
        for (value, name) in [
            (self.step_height, "character step height"),
            (self.snap_to_ground, "character snap distance"),
            (self.gravity, "character gravity"),
            (self.push_force, "character push force"),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(SceneError::InvalidPhysicsField(name));
            }
        }
        Ok(())
    }
}

/// Authoritative controller state at a fixed-step boundary. Independent of
/// Rapier handles and kept separate from the scene's authored component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterMotion {
    pub horizontal_velocity: [f32; 2],
    pub vertical_velocity: f32,
    pub grounded: bool,
}

impl CharacterMotion {
    pub fn is_finite(self) -> bool {
        self.vertical_velocity.is_finite() && self.horizontal_velocity.iter().all(|v| v.is_finite())
    }
}
