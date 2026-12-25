use serde::{Deserialize, Serialize};

use crate::SceneError;

/// Localization keys for this action, and its reach from the actor in meters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Interactable {
    /// Without it the entity offers no action.
    #[serde(skip_serializing_if = "crate::is_true")]
    pub enabled: bool,
    pub verb: String,
    pub hint: String,
    pub range: f32,
}

impl Default for Interactable {
    fn default() -> Self {
        Self {
            enabled: true,
            verb: "interaction-use".into(),
            hint: "interaction-use-hint".into(),
            range: 2.5,
        }
    }
}

impl Interactable {
    pub(crate) fn validate(&self) -> Result<(), SceneError> {
        if self.verb.trim().is_empty() || self.hint.trim().is_empty() {
            return Err(SceneError::InvalidInteraction(
                "localization keys must not be empty",
            ));
        }
        if !self.range.is_finite() || self.range <= 0.0 {
            return Err(SceneError::InvalidInteraction(
                "reach must be finite and positive",
            ));
        }
        Ok(())
    }
}

/// One local interaction actor. The game camera is the default aim source
/// because it follows the player's view, not necessarily the mesh's rotation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Interactor {
    pub use_camera: bool,
    /// Full angular width in degrees; the edge is half this angle off forward.
    pub cone_degrees: f32,
}

impl Default for Interactor {
    fn default() -> Self {
        Self {
            use_camera: true,
            cone_degrees: 70.0,
        }
    }
}

impl Interactor {
    pub(crate) fn validate(&self) -> Result<(), SceneError> {
        if self.cone_degrees.is_finite() && self.cone_degrees > 0.0 && self.cone_degrees <= 180.0 {
            Ok(())
        } else {
            Err(SceneError::InvalidInteraction(
                "cone width must be in (0, 180] degrees",
            ))
        }
    }
}
