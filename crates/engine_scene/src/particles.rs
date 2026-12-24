use std::ops::RangeInclusive;

use engine_assets::AssetPath;
use glam::Vec4;
use serde::{Deserialize, Serialize};

use crate::SceneError;

/// The most particles one scene shows at a time. Extra ones do not appear.
pub const MAX_PARTICLES: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum ParticleBlend {
    /// Covers what is behind it, like smoke.
    #[default]
    Normal,
    /// Adds its light to what is behind it, like a spark.
    Glowing,
}

/// Throws particles from the origin of its entity along the local +Y axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ParticleEmitter {
    /// Particles per second.
    pub rate: f32,
    /// Particles thrown at once when the emitter appears.
    pub burst: u32,
    /// Seconds. Each particle gets between three quarters of it and all of it.
    pub lifetime: f32,
    /// Meters per second. Each particle gets between a half of it and all of it.
    pub speed: f32,
    /// Degrees away from the axis: 0 is a line, 180 is every direction.
    pub spread: f32,
    /// Meters per second squared, downwards. A negative one lifts.
    pub gravity: f32,
    /// Meters across, at birth and at death.
    pub start_size: f32,
    pub end_size: f32,
    /// Linear color and opacity, at birth and at death.
    pub start_color: Vec4,
    pub end_color: Vec4,
    /// Multiplies the color. Above 1 it feeds the bloom.
    pub brightness: f32,
    pub blend: ParticleBlend,
    /// A PNG or JPEG file. Without one a particle is a soft round dot.
    #[serde(with = "optional_path")]
    pub texture: Option<AssetPath>,
}

impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            rate: 30.0,
            burst: 0,
            lifetime: 1.0,
            speed: 1.5,
            spread: 20.0,
            gravity: 0.0,
            start_size: 0.12,
            end_size: 0.02,
            start_color: Vec4::ONE,
            end_color: Vec4::new(1.0, 1.0, 1.0, 0.0),
            brightness: 1.0,
            blend: ParticleBlend::Normal,
            texture: None,
        }
    }
}

impl ParticleEmitter {
    pub const RATE_RANGE: RangeInclusive<f32> = 0.0..=10_000.0;
    pub const BURST_RANGE: RangeInclusive<u32> = 0..=MAX_PARTICLES as u32;
    pub const LIFETIME_RANGE: RangeInclusive<f32> = 0.01..=60.0;
    pub const SPEED_RANGE: RangeInclusive<f32> = 0.0..=100.0;
    pub const SPREAD_RANGE: RangeInclusive<f32> = 0.0..=180.0;
    pub const GRAVITY_RANGE: RangeInclusive<f32> = -100.0..=100.0;
    pub const SIZE_RANGE: RangeInclusive<f32> = 0.0..=100.0;
    pub const COLOR_RANGE: RangeInclusive<f32> = 0.0..=1.0;
    pub const BRIGHTNESS_RANGE: RangeInclusive<f32> = 0.0..=1000.0;

    pub(crate) fn validate(&self) -> Result<(), SceneError> {
        let colors = [
            ("start_color", self.start_color),
            ("end_color", self.end_color),
        ];
        let colors = colors.into_iter().flat_map(|(field, color)| {
            let parts = color.to_array().into_iter();
            parts.map(move |part| (field, part, Self::COLOR_RANGE))
        });
        let numbers = [
            ("rate", self.rate, Self::RATE_RANGE),
            ("lifetime", self.lifetime, Self::LIFETIME_RANGE),
            ("speed", self.speed, Self::SPEED_RANGE),
            ("spread", self.spread, Self::SPREAD_RANGE),
            ("gravity", self.gravity, Self::GRAVITY_RANGE),
            ("start_size", self.start_size, Self::SIZE_RANGE),
            ("end_size", self.end_size, Self::SIZE_RANGE),
            ("brightness", self.brightness, Self::BRIGHTNESS_RANGE),
        ];
        for (field, value, range) in numbers.into_iter().chain(colors) {
            // NaN is in no range.
            if !range.contains(&value) {
                return Err(SceneError::InvalidParticles {
                    field,
                    value,
                    range,
                });
            }
        }
        if !Self::BURST_RANGE.contains(&self.burst) {
            return Err(SceneError::InvalidParticles {
                field: "burst",
                value: self.burst as f32,
                range: 0.0..=MAX_PARTICLES as f32,
            });
        }
        Ok(())
    }
}

/// An empty text stands for no picture.
mod optional_path {
    use engine_assets::AssetPath;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(super) fn serialize<S: Serializer>(
        path: &Option<AssetPath>,
        writer: S,
    ) -> Result<S::Ok, S::Error> {
        match path {
            Some(path) => writer.collect_str(path),
            None => writer.serialize_str(""),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        reader: D,
    ) -> Result<Option<AssetPath>, D::Error> {
        let text = String::deserialize(reader)?;
        (!text.is_empty())
            .then(|| text.parse().map_err(de::Error::custom))
            .transpose()
    }
}
