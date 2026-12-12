use engine_core::{AudioAttenuation, AudioBus};
use serde::{Deserialize, Serialize};

/// A scene-owned sound. The empty clip is an unconfigured, silent source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioSource {
    pub clip: String,
    pub bus: AudioBus,
    pub volume: f32,
    pub looped: bool,
    pub spatial: bool,
    pub autoplay: bool,
    pub min_distance: f32,
    pub max_distance: f32,
    pub attenuation: AudioAttenuation,
}

impl Default for AudioSource {
    fn default() -> Self {
        Self {
            clip: String::new(),
            bus: AudioBus::Sfx,
            volume: 1.0,
            looped: false,
            spatial: true,
            autoplay: true,
            min_distance: 1.0,
            max_distance: 25.0,
            attenuation: AudioAttenuation::Linear,
        }
    }
}

/// An explicit listener overrides the active camera. When more than one is
/// authored, the first by the same hierarchy order as the cameras wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]

pub struct AudioListener;
