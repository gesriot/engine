use serde::{Deserialize, Serialize};

/// Mixer bus. Master is the parent of Music, Sfx, and Ui.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(try_from = "String", into = "&'static str")]
pub enum AudioBus {
    Master,
    Music,
    #[default]
    Sfx,
    Ui,
}

impl AudioBus {
    pub const ALL: [Self; 4] = [Self::Master, Self::Music, Self::Sfx, Self::Ui];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Music => "music",
            Self::Sfx => "sfx",
            Self::Ui => "ui",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "master" => Some(Self::Master),
            "music" => Some(Self::Music),
            "sfx" => Some(Self::Sfx),
            "ui" => Some(Self::Ui),
            _ => None,
        }
    }
}

impl TryFrom<String> for AudioBus {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or("expected an audio bus: master, music, sfx, or ui")
    }
}

impl From<AudioBus> for &'static str {
    fn from(bus: AudioBus) -> Self {
        bus.as_str()
    }
}

/// Spatial gain falls from one at the minimum distance to zero at the maximum.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "&'static str")]
pub enum AudioAttenuation {
    #[default]
    Linear,
    Inverse,
}

impl AudioAttenuation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Inverse => "inverse",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "linear" => Some(Self::Linear),
            "inverse" => Some(Self::Inverse),
            _ => None,
        }
    }
}

impl TryFrom<String> for AudioAttenuation {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or("expected spatial audio attenuation: linear or inverse")
    }
}

impl From<AudioAttenuation> for &'static str {
    fn from(attenuation: AudioAttenuation) -> Self {
        attenuation.as_str()
    }
}
