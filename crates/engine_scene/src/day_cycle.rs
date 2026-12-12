use std::{f64::consts::PI, ops::RangeInclusive};

use engine_core::parse_time_of_day;
use glam::Vec3;
use serde::{Deserialize, Serialize};

use crate::SceneError;

const MINUTES_PER_DAY: usize = 24 * 60;
const SECONDS_PER_MINUTE: f64 = 60.0;
const SECONDS_PER_DAY: f64 = MINUTES_PER_DAY as f64 * SECONDS_PER_MINUTE;
const MOON_HEIGHT: f64 = 0.65;
const HORIZON_FADE_DEGREES: f64 = 5.0;
const TWILIGHT_SIDE_SECONDS: f64 = 30.0 * SECONDS_PER_MINUTE;

/// Authored on a directional light. No clock, sampled pose or shadow state is
/// stored in this component: all of them are derived from simulation time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DayCycle {
    /// Local time of sunrise in HH:MM (24 hour).
    pub sunrise: String,
    /// Local time of sunset in HH:MM (24 hour).
    pub sunset: String,
    /// Degrees clockwise from world -Z, with +X at 90 degrees.
    pub sunrise_azimuth: f32,
    pub max_sun_elevation: f32,
    /// Uniquely timed keys, interpolated cyclically through midnight.
    pub keys: Vec<DayCycleKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DayCycleKey {
    pub at: String,
    /// Unit-range linear RGB.
    pub color: Vec3,
    /// Directional illuminance in lux, before horizon attenuation.
    pub illuminance: f32,
    /// Multiplier for the authored environment intensity.
    pub environment: f32,
}

/// Read-only light and sky inputs for the current frame. The direction is
/// stepped at HH:MM boundaries; all other fields vary continuously.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayCycleSample {
    /// Unit direction in which light travels, toward the scene.
    pub direction: Vec3,
    pub color: Vec3,
    /// Lux, including the smooth horizon fade.
    pub illuminance: f32,
    pub environment: f32,
    pub shadow_strength: f32,
    /// Night (0) to day (1) sky blend through twilight.
    pub sun_weight: f32,
}

impl Default for DayCycle {
    fn default() -> Self {
        // Use the ordinary renderer's daylight illuminance at noon. Night
        // lighting is intentionally brighter than astronomical moonlight so
        // authored spaces remain readable at the same camera exposure.
        let moon = Vec3::new(0.58, 0.71, 1.0);
        let warm = Vec3::new(1.0, 0.50, 0.25);
        Self {
            sunrise: "06:00".into(),
            sunset: "20:30".into(),
            sunrise_azimuth: 90.0,
            max_sun_elevation: 60.0,
            keys: [
                ("00:00", moon, 24.0, 0.10),
                ("05:30", moon, 24.0, 0.10),
                ("06:00", warm, 220.0, 0.25),
                ("08:00", Vec3::new(1.0, 0.84, 0.66), 6_200.0, 0.75),
                ("12:00", Vec3::ONE, 10_000.0, 1.0),
                ("15:00", Vec3::new(1.0, 0.96, 0.88), 9_000.0, 0.92),
                ("18:30", Vec3::new(1.0, 0.75, 0.49), 4_500.0, 0.72),
                ("20:30", warm, 220.0, 0.26),
                ("21:15", moon, 24.0, 0.10),
            ]
            .into_iter()
            .map(|(at, color, illuminance, environment)| DayCycleKey {
                at: at.into(),
                color,
                illuminance,
                environment,
            })
            .collect(),
        }
    }
}

impl DayCycle {
    pub const AZIMUTH_RANGE: RangeInclusive<f32> = -360.0..=360.0;
    pub const ELEVATION_RANGE: RangeInclusive<f32> = 1.0..=90.0;
    pub const COLOR_RANGE: RangeInclusive<f32> = 0.0..=1.0;
    pub const ILLUMINANCE_RANGE: RangeInclusive<f32> = 0.0..=200_000.0;
    pub const ENVIRONMENT_RANGE: RangeInclusive<f32> = 0.0..=8.0;

    pub fn validate(&self) -> Result<(), SceneError> {
        let sunrise = parse_time_of_day(&self.sunrise)
            .ok_or(SceneError::InvalidDayCycle("sunrise must be HH:MM"))?;
        let sunset = parse_time_of_day(&self.sunset)
            .ok_or(SceneError::InvalidDayCycle("sunset must be HH:MM"))?;
        if sunrise == sunset {
            return Err(SceneError::InvalidDayCycle(
                "sunrise and sunset must differ",
            ));
        }
        if !Self::AZIMUTH_RANGE.contains(&self.sunrise_azimuth) {
            return Err(SceneError::InvalidDayCycle(
                "sunrise_azimuth must be finite and in -360..=360 degrees",
            ));
        }
        if !Self::ELEVATION_RANGE.contains(&self.max_sun_elevation) {
            return Err(SceneError::InvalidDayCycle(
                "max_sun_elevation must be finite and in 1..=90 degrees",
            ));
        }
        if self.keys.is_empty() {
            return Err(SceneError::InvalidDayCycle("keys must not be empty"));
        }

        let mut occupied = [false; MINUTES_PER_DAY];
        for (index, key) in self.keys.iter().enumerate() {
            let invalid = |reason| SceneError::InvalidDayCycleKey { index, reason };
            let at = parse_time_of_day(&key.at).ok_or_else(|| invalid("at must be HH:MM"))?;
            if std::mem::replace(&mut occupied[usize::from(at)], true) {
                return Err(invalid("duplicate time"));
            }
            if !key
                .color
                .to_array()
                .into_iter()
                .all(|channel| Self::COLOR_RANGE.contains(&channel))
            {
                return Err(invalid("color channels must be finite and in 0..=1"));
            }
            if !Self::ILLUMINANCE_RANGE.contains(&key.illuminance) {
                return Err(invalid("illuminance must be finite and in 0..=200000 lux"));
            }
            if !Self::ENVIRONMENT_RANGE.contains(&key.environment) {
                return Err(invalid("environment must be finite and in 0..=8"));
            }
        }
        Ok(())
    }

    /// Sample authored data directly, e.g. before installing it in a scene.
    /// Input is seconds from midnight; other finite values wrap into the day.
    pub fn sample(&self, seconds_since_midnight: f64) -> Result<DayCycleSample, SceneError> {
        self.validate()?;
        self.sample_validated(seconds_since_midnight)
            .ok_or(SceneError::InvalidDayCycle("sample time must be finite"))
    }

    pub(crate) fn sample_validated(&self, seconds_since_midnight: f64) -> Option<DayCycleSample> {
        if !seconds_since_midnight.is_finite() {
            return None;
        }
        let seconds = seconds_since_midnight.rem_euclid(SECONDS_PER_DAY);
        let sunrise = f64::from(parse_time_of_day(&self.sunrise)?) * SECONDS_PER_MINUTE;
        let sunset = f64::from(parse_time_of_day(&self.sunset)?) * SECONDS_PER_MINUTE;
        let day_length = (sunset - sunrise).rem_euclid(SECONDS_PER_DAY);
        let stepped_seconds = (seconds / SECONDS_PER_MINUTE).floor() * SECONDS_PER_MINUTE;
        let angle = Orbit::new(stepped_seconds, sunrise, day_length);
        let azimuth = (f64::from(self.sunrise_azimuth) + 180.0 * angle.azimuth_phase).to_radians();
        let height = f64::from(self.max_sun_elevation);
        let elevation = angle.elevation(height).to_radians();
        let (sin_azimuth, cos_azimuth) = azimuth.sin_cos();
        let (sin_elevation, cos_elevation) = elevation.sin_cos();
        let direction = -Vec3::new(
            (sin_azimuth * cos_elevation) as f32,
            sin_elevation as f32,
            (-cos_azimuth * cos_elevation) as f32,
        );

        // Shadow matrices use the stepped direction, but brightness and
        // visibility use actual time. Both horizons bring direct light and
        // shadows to zero before the next celestial body brightens.
        let orbit = Orbit::new(seconds, sunrise, day_length);
        let horizon = smoothstep(orbit.elevation(height) / HORIZON_FADE_DEGREES);
        let sun_weight =
            smoothstep(0.5 + 0.5 * orbit.signed_boundary_distance / TWILIGHT_SIDE_SECONDS);
        let (previous, next, blend) = self.bracketing_keys(seconds)?;
        Some(DayCycleSample {
            direction,
            color: previous.color.lerp(next.color, blend),
            illuminance: (previous.illuminance + (next.illuminance - previous.illuminance) * blend)
                * horizon,
            environment: previous.environment + (next.environment - previous.environment) * blend,
            shadow_strength: horizon,
            sun_weight,
        })
    }

    fn bracketing_keys(&self, seconds: f64) -> Option<(&DayCycleKey, &DayCycleKey, f32)> {
        let mut previous: Option<(&DayCycleKey, f64)> = None;
        let mut next: Option<(&DayCycleKey, f64)> = None;
        for key in &self.keys {
            let offset = seconds - f64::from(parse_time_of_day(&key.at)?) * SECONDS_PER_MINUTE;
            let ago = offset.rem_euclid(SECONDS_PER_DAY);
            let until = (-offset).rem_euclid(SECONDS_PER_DAY);
            if previous.is_none_or(|(_, nearest)| ago < nearest) {
                previous = Some((key, ago));
            }
            if next.is_none_or(|(_, nearest)| until < nearest) {
                next = Some((key, until));
            }
        }
        let (previous, ago) = previous?;
        let (next, until) = next?;
        let blend = if ago + until > 0.0 {
            (ago / (ago + until)) as f32
        } else {
            0.0
        };
        Some((previous, next, blend))
    }
}

struct Orbit {
    /// 0..1 day arc, then 1..2 night arc, advancing continuously through
    /// both handoffs. The night arc traverses the opposite half of azimuth.
    azimuth_phase: f64,
    signed_boundary_distance: f64,
}

impl Orbit {
    fn new(seconds: f64, sunrise: f64, day_length: f64) -> Self {
        let since_sunrise = (seconds - sunrise).rem_euclid(SECONDS_PER_DAY);
        if since_sunrise < day_length {
            Self {
                azimuth_phase: since_sunrise / day_length,
                signed_boundary_distance: since_sunrise.min(day_length - since_sunrise),
            }
        } else {
            let since_sunset = since_sunrise - day_length;
            let night_length = SECONDS_PER_DAY - day_length;
            Self {
                azimuth_phase: 1.0 + since_sunset / night_length,
                signed_boundary_distance: -since_sunset.min(night_length - since_sunset),
            }
        }
    }

    fn elevation(&self, max_sun_elevation: f64) -> f64 {
        if self.azimuth_phase < 1.0 {
            (self.azimuth_phase * PI).sin() * max_sun_elevation
        } else {
            ((self.azimuth_phase - 1.0) * PI).sin() * max_sun_elevation * MOON_HEIGHT
        }
    }
}

fn smoothstep(value: f64) -> f32 {
    let x = value.clamp(0.0, 1.0);
    (x * x * (3.0 - 2.0 * x)) as f32
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use engine_assets::AssetServer;
    use glam::Quat;

    use crate::{
        ComponentRegistry, DeserializeContext, LightComponent, Scene, SceneFile, SerializeContext,
        Transform,
    };

    use super::*;

    fn hour(hours: f64) -> f64 {
        hours * 3600.0
    }

    fn key(at: &str, color: Vec3, illuminance: f32, environment: f32) -> DayCycleKey {
        DayCycleKey {
            at: at.into(),
            color,
            illuminance,
            environment,
        }
    }

    #[test]
    fn horizon_positions_and_day_night_transits_use_world_coordinates() -> Result<()> {
        let cycle = DayCycle {
            sunset: "18:00".into(),
            ..DayCycle::default()
        };
        let sunrise = cycle.sample(hour(6.0))?;
        let noon = cycle.sample(hour(12.0))?;
        let sunset = cycle.sample(hour(18.0))?;
        let midnight = cycle.sample(0.0)?;
        let sun_height = 60.0_f32.to_radians();
        let moon_height = (60.0_f32 * 0.65).to_radians();
        assert!(sunrise.direction.abs_diff_eq(Vec3::NEG_X, 1e-6));
        assert!(
            noon.direction
                .abs_diff_eq(Vec3::new(0.0, -sun_height.sin(), -sun_height.cos()), 1e-6)
        );
        assert!(sunset.direction.abs_diff_eq(Vec3::X, 1e-6));
        assert!(
            midnight
                .direction
                .abs_diff_eq(Vec3::new(0.0, -moon_height.sin(), moon_height.cos()), 1e-6)
        );
        assert_eq!(noon.sun_weight, 1.0);
        assert_eq!(midnight.sun_weight, 0.0);
        assert_eq!(noon.illuminance, 10_000.0);
        assert_eq!(midnight.illuminance, 24.0);

        let default = DayCycle::default();
        let noon = default.sample(hour(12.0))?;
        let solar_transit = default.sample(hour(13.25))?;
        assert!(solar_transit.direction.y < noon.direction.y);
        assert!((solar_transit.direction.y + sun_height.sin()).abs() < 1e-6);
        for at in [0.0, hour(6.0), hour(12.0), hour(13.25), hour(20.5)] {
            assert!(default.sample(at)?.direction.is_normalized());
        }
        Ok(())
    }

    #[test]
    fn orientation_only_steps_at_minute_boundaries() -> Result<()> {
        let cycle = DayCycle::default();
        let start = hour(8.0) + SECONDS_PER_MINUTE;
        let a = cycle.sample(start)?;
        let b = cycle.sample(start + 59.999)?;
        let next = cycle.sample(start + 60.0)?;
        assert_eq!(a.direction, b.direction);
        assert_ne!(a.direction, next.direction);
        assert_ne!(a.environment, b.environment);
        assert_ne!(a.illuminance, b.illuminance);
        Ok(())
    }

    #[test]
    fn unsorted_keys_interpolate_through_midnight() -> Result<()> {
        let cycle = DayCycle {
            keys: vec![
                key("03:00", Vec3::Y, 220.0, 0.25),
                key("21:00", Vec3::Z, 20.0, 0.75),
            ],
            ..Default::default()
        };
        let before = cycle.sample(hour(22.5))?;
        let midnight = cycle.sample(0.0)?;
        let after = cycle.sample(hour(1.5))?;
        assert_eq!(before.illuminance, 70.0);
        assert_eq!(midnight.illuminance, 120.0);
        assert_eq!(after.illuminance, 170.0);
        assert_eq!(midnight.color, Vec3::new(0.0, 0.5, 0.5));
        assert_eq!(midnight.environment, 0.5);
        assert_eq!(cycle.sample(hour(24.0))?, midnight);
        assert_eq!(cycle.sample(hour(-1.5))?, before);
        Ok(())
    }

    #[test]
    fn horizon_fades_to_zero_and_sun_moon_handoffs_remain_continuous() -> Result<()> {
        let cycle = DayCycle {
            keys: vec![key("00:00", Vec3::ONE, 500.0, 1.0)],
            ..Default::default()
        };
        for time in [hour(6.0), hour(20.5)] {
            let before = cycle.sample(time - 0.01)?;
            let exact = cycle.sample(time)?;
            let after = cycle.sample(time + 0.01)?;
            assert_eq!(exact.shadow_strength, 0.0);
            assert_eq!(exact.illuminance, 0.0);
            assert_eq!(exact.sun_weight, 0.5);
            for near in [before, after] {
                assert!(near.illuminance.abs() < 1e-4);
                assert!(near.shadow_strength.abs() < 1e-6);
                assert!((near.sun_weight - exact.sun_weight).abs() < 1e-5);
                assert!((near.direction - exact.direction).length() < 0.02);
            }
        }
        let across_midnight = DayCycle {
            sunrise: "18:00".into(),
            sunset: "06:00".into(),
            ..cycle
        };
        assert_eq!(across_midnight.sample(0.0)?.sun_weight, 1.0);
        assert_eq!(across_midnight.sample(hour(12.0))?.sun_weight, 0.0);
        Ok(())
    }

    #[test]
    fn invalid_timing_ranges_and_duplicates_are_rejected_without_scene_mutation() -> Result<()> {
        let mut scene = Scene::new();
        let lamp = scene.spawn()?;
        let cycle = DayCycle::default();
        scene.set_day_cycle(lamp, cycle.clone())?;
        let mut bad = cycle.clone();
        bad.sunrise = "6:00".into();
        assert!(bad.validate().is_err());
        bad.sunrise = bad.sunset.clone();
        assert!(bad.validate().is_err());
        bad.sunrise = cycle.sunrise.clone();
        bad.max_sun_elevation = f32::NAN;
        assert!(bad.validate().is_err());
        bad.max_sun_elevation = cycle.max_sun_elevation;
        bad.sunrise_azimuth = f32::INFINITY;
        assert!(bad.validate().is_err());
        bad.sunrise_azimuth = cycle.sunrise_azimuth;
        bad.keys[0].environment = 9.0;
        assert!(bad.validate().is_err());
        bad.keys[0].environment = cycle.keys[0].environment;
        bad.keys[0].color = Vec3::new(1.0, -0.5, 1.0);
        assert!(bad.validate().is_err());
        bad.keys[0].color = cycle.keys[0].color;
        bad.keys[0].illuminance = -1.0;
        assert!(bad.validate().is_err());
        bad.keys[0].illuminance = cycle.keys[0].illuminance;
        bad.keys.push(bad.keys[0].clone());
        let error = scene
            .set_day_cycle(lamp, bad)
            .expect_err("duplicate key is rejected");
        assert!(error.to_string().contains("duplicate time"));
        assert_eq!(scene.day_cycle(lamp).as_deref(), Some(&cycle));
        assert!(scene.day_cycle_sample(lamp, f64::NAN).is_none());
        Ok(())
    }

    #[test]
    fn scene_round_trip_saves_only_authored_light_pose_and_cycle_parameters() -> Result<()> {
        let mut assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let lamp = scene.spawn()?;
        let uuid = scene.uuid(lamp).context("created light UUID")?;
        let light = LightComponent::directional();
        let authored = Transform {
            rotation: Quat::from_rotation_y(0.4),
            ..Default::default()
        };
        let cycle = DayCycle::default();
        scene.set_light(lamp, light)?;
        scene.set_transform(lamp, authored)?;
        scene.set_day_cycle(lamp, cycle.clone())?;
        let snapshot = |scene: &Scene| {
            SceneFile::from_scene_flattened(scene, &SerializeContext { assets: &assets }, &registry)
        };
        let before = snapshot(&scene)?;
        let sampled = scene
            .day_cycle_sample(lamp, hour(14.0))
            .context("sampled day cycle")?;
        assert_eq!(snapshot(&scene)?, before);
        assert_eq!(
            scene.component::<Transform>(lamp).as_deref(),
            Some(&authored)
        );
        let text = before.to_ron()?;
        assert!(text.contains("DayCycle"));
        assert!(!text.contains("shadow_strength"));
        assert!(!text.contains("sun_weight"));
        let restored = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let lamp = restored
            .entity_by_uuid(uuid)
            .context("restored light UUID")?;
        assert_eq!(restored.day_cycle_sample(lamp, hour(14.0)), Some(sampled));
        assert_eq!(restored.day_cycle(lamp).as_deref(), Some(&cycle));
        assert_eq!(
            restored.component::<LightComponent>(lamp).as_deref(),
            Some(&light)
        );
        assert_eq!(
            restored.component::<Transform>(lamp).as_deref(),
            Some(&authored)
        );
        Ok(())
    }
}
