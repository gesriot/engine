use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::SceneError;

/// Authored per camera. Absence of a section leaves that part of the base
/// pipeline unchanged, and the same component is used in prefabs and saves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostProcess {
    pub bloom: Option<Bloom>,
    pub fog: Option<Fog>,
    pub grading: Option<ColorGrading>,
}

/// Bloom is applied in exposure-adjusted linear HDR, before tone mapping.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bloom {
    pub threshold: f32,
    /// Fraction of the threshold used for the transition into bloom.
    pub knee: f32,
    pub intensity: f32,
    pub radius: f32,
}

impl Bloom {
    pub const THRESHOLD_RANGE: RangeInclusive<f32> = 0.0..=65_504.0;
    pub const KNEE_RANGE: RangeInclusive<f32> = 0.0..=1.0;
    pub const INTENSITY_RANGE: RangeInclusive<f32> = 0.0..=16.0;
    pub const RADIUS_RANGE: RangeInclusive<f32> = 0.0..=4.0;
}

impl Default for Bloom {
    fn default() -> Self {
        Self {
            threshold: 1.0,
            knee: 0.5,
            intensity: 0.12,
            radius: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fog {
    /// Exposure-adjusted linear HDR RGB; values may exceed one.
    pub color: [f32; 3],
    /// Exponential decay per metre beyond `start`.
    pub density: f32,
    pub start: f32,
}

impl Fog {
    pub const COLOR_RANGE: RangeInclusive<f32> = 0.0..=65_504.0;
    pub const DENSITY_RANGE: RangeInclusive<f32> = 0.0..=100.0;
    pub const START_RANGE: RangeInclusive<f32> = 0.0..=100_000.0;
}

impl Default for Fog {
    fn default() -> Self {
        Self {
            color: [0.25, 0.35, 0.5],
            density: 0.015,
            start: 8.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ColorGrading {
    pub temperature: f32,
    pub tint: f32,
    pub saturation: f32,
    pub contrast: f32,
}

impl ColorGrading {
    pub const TEMPERATURE_RANGE: RangeInclusive<f32> = -1.0..=1.0;
    pub const TINT_RANGE: RangeInclusive<f32> = -1.0..=1.0;
    pub const SATURATION_RANGE: RangeInclusive<f32> = 0.0..=4.0;
    pub const CONTRAST_RANGE: RangeInclusive<f32> = 0.0..=4.0;
}

impl Default for ColorGrading {
    fn default() -> Self {
        Self {
            temperature: 0.0,
            tint: 0.0,
            saturation: 1.0,
            contrast: 1.0,
        }
    }
}

impl PostProcess {
    pub(crate) fn validate(self) -> Result<(), SceneError> {
        if let Some(bloom) = self.bloom {
            field("bloom.threshold", bloom.threshold, Bloom::THRESHOLD_RANGE)?;
            field("bloom.knee", bloom.knee, Bloom::KNEE_RANGE)?;
            field("bloom.intensity", bloom.intensity, Bloom::INTENSITY_RANGE)?;
            field("bloom.radius", bloom.radius, Bloom::RADIUS_RANGE)?;
        }
        if let Some(fog) = self.fog {
            for (name, value) in ["fog.color[1]", "fog.color[2]", "fog.color[3]"]
                .into_iter()
                .zip(fog.color)
            {
                field(name, value, Fog::COLOR_RANGE)?;
            }
            field("fog.density", fog.density, Fog::DENSITY_RANGE)?;
            field("fog.start", fog.start, Fog::START_RANGE)?;
        }
        if let Some(grading) = self.grading {
            field(
                "grading.temperature",
                grading.temperature,
                ColorGrading::TEMPERATURE_RANGE,
            )?;
            field("grading.tint", grading.tint, ColorGrading::TINT_RANGE)?;
            field(
                "grading.saturation",
                grading.saturation,
                ColorGrading::SATURATION_RANGE,
            )?;
            field(
                "grading.contrast",
                grading.contrast,
                ColorGrading::CONTRAST_RANGE,
            )?;
        }
        Ok(())
    }
}

fn field(name: &'static str, value: f32, range: RangeInclusive<f32>) -> Result<(), SceneError> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(SceneError::InvalidPostProcess {
            field: name,
            min: *range.start(),
            max: *range.end(),
        })
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use engine_assets::AssetServer;

    use crate::{
        CameraComponent, ComponentRegistry, DeserializeContext, PrefabAsset, PrefabInstance, Scene,
        SceneFile, SerializeContext, Transform, Uuid,
    };

    use super::*;

    #[test]
    fn camera_post_process_serializes_and_round_trips_with_prefab_overrides() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut assets = AssetServer::with_root(temp.path())?;
        let registry = ComponentRegistry::new();
        let mut template = Scene::new();
        let camera = template.spawn()?;
        template.set_camera(camera, CameraComponent::default())?;
        let original = PostProcess {
            fog: Some(Fog::default()),
            bloom: Some(Bloom {
                threshold: 1.75,
                ..Bloom::default()
            }),
            grading: Some(ColorGrading {
                temperature: -0.25,
                ..ColorGrading::default()
            }),
        };
        template.set_post_process(camera, original)?;
        let prefab_file =
            SceneFile::from_scene(&template, &SerializeContext { assets: &assets }, &registry)?;
        let address = "camera.prefab.ron".parse()?;
        prefab_file.write_atomic(&temp.path().join("camera.prefab.ron"))?;
        let prefab = PrefabAsset::load(&address, temp.path())?;
        let mut scene = Scene::new();
        let edited = scene.instantiate_prefab(
            &prefab,
            PrefabInstance::new(Uuid::new_v4(), address, Transform::default()),
            None,
            &mut DeserializeContext::new(&mut assets),
            &registry,
        )?;
        assert_eq!(scene.post_process(edited), Some(original));
        let edited_uuid = scene.uuid(edited).context("camera instance UUID")?;
        let inside = PostProcess {
            fog: None,
            ..original
        };
        scene.set_post_process(edited, inside)?;
        let save_path = temp.path().join("interior.ron");
        SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?
            .write_atomic(&save_path)?;
        let reloaded = SceneFile::read(&save_path)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let edited = reloaded
            .entity_by_uuid(edited_uuid)
            .context("restored camera instance")?;
        assert_eq!(reloaded.post_process(edited), Some(inside));
        assert!(reloaded.component::<CameraComponent>(edited).is_some());
        Ok(())
    }

    #[test]
    fn invalid_config_reports_named_field_without_replacing_valid_component() -> Result<()> {
        let mut assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let camera = scene.spawn()?;
        scene.set_camera(camera, CameraComponent::default())?;
        let config = PostProcess {
            fog: Some(Fog::default()),
            ..PostProcess::default()
        };
        scene.set_post_process(camera, config)?;
        let invalid = PostProcess {
            fog: Some(Fog {
                start: f32::NAN,
                ..Fog::default()
            }),
            ..config
        };
        assert!(matches!(
            scene.set_post_process(camera, invalid),
            Err(SceneError::InvalidPostProcess {
                field: "fog.start",
                ..
            })
        ));
        let entry = registry
            .get("PostProcess")
            .context("registered PostProcess")?;
        let invalid = ron::from_str(r#"{"bloom": Some({"knee": 1.25})}"#)?;
        assert!(matches!(
            entry.deserialize_into(
                &mut scene,
                camera,
                &invalid,
                &mut DeserializeContext::new(&mut assets)
            ),
            Err(SceneError::InvalidPostProcess {
                field: "bloom.knee",
                ..
            })
        ));
        assert_eq!(scene.post_process(camera), Some(config));
        Ok(())
    }
}
