use engine_assets::AssetPath;

use super::Scene;
use crate::{AudioListener, AudioSource, Entity, RenderGlobalTransform, SceneError, Uuid};

impl Scene {
    pub fn set_audio_source(
        &mut self,
        entity: Entity,
        mut source: AudioSource,
    ) -> Result<(), SceneError> {
        if !source.clip.is_empty() {
            let path = source.clip.parse::<AssetPath>()?;
            if !path.is_audio_file() {
                return Err(SceneError::InvalidAudio(
                    "clip must be a WAV or Ogg file under assets",
                ));
            }
            source.clip = path.to_string();
        }
        if !source.volume.is_finite() || !(0.0..=1.0).contains(&source.volume) {
            return Err(SceneError::InvalidAudio("volume must be between 0 and 1"));
        }
        if !source.min_distance.is_finite()
            || !source.max_distance.is_finite()
            || source.min_distance <= 0.0
            || source.max_distance <= source.min_distance
        {
            return Err(SceneError::InvalidAudio(
                "distances must satisfy 0 < min < max",
            ));
        }
        self.set_component(entity, source)
    }

    pub fn set_audio_listener(
        &mut self,
        entity: Entity,
        listener: AudioListener,
    ) -> Result<(), SceneError> {
        self.set_component(entity, listener)
    }

    pub fn visit_audio_sources(
        &self,
        mut visit: impl FnMut(Uuid, RenderGlobalTransform, &AudioSource),
    ) {
        for (&uuid, &pose, source) in self
            .world
            .query::<(&Uuid, &RenderGlobalTransform, &AudioSource)>()
            .iter()
        {
            visit(uuid, pose, source);
        }
    }
}
