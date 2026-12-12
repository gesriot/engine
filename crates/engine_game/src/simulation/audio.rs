//! Translate scene state and Lua requests at the end of a frame. The mixer
//! owns decoding, device I/O and handles; it never borrows a Scene.
use std::collections::HashMap;

use engine_assets::AssetPath;
use engine_audio::{AudioMixer, ListenerPose, SpatialVoice, VoiceId, VoiceOptions};
use engine_core::AudioBus;
use engine_scene::{AudioSource, RenderGlobalTransform, Scene, Uuid};
use engine_scripting::ScriptContext;
use glam::Vec3;

use super::Simulation;

struct Emitter {
    source: AudioSource,
    voice: Option<VoiceId>,
    frame: u64,
}

pub(super) struct AudioOutput {
    mixer: AudioMixer,
    emitters: HashMap<Uuid, Emitter>,
    shots: Vec<(Uuid, VoiceId)>,
    frame: u64,
    volumes: [Option<f32>; 4],
    music: Option<AssetPath>,
}

impl AudioOutput {
    fn new(mixer: AudioMixer) -> Self {
        Self {
            mixer,
            emitters: HashMap::new(),
            shots: Vec::new(),
            frame: 0,
            volumes: [None; 4],
            music: None,
        }
    }

    fn clear_owners(&mut self) {
        for voice in self
            .emitters
            .drain()
            .filter_map(|(_, emitter)| emitter.voice)
            .chain(self.shots.drain(..).map(|(_, voice)| voice))
        {
            self.mixer.stop(voice);
        }
    }

    fn sync(&mut self, context: &mut ScriptContext, camera: Option<RenderGlobalTransform>) {
        self.mixer.set_frozen(false);
        self.mixer.set_game_paused(context.presentation.paused);
        let scene = &context.scene;
        if let Some(listener) = scene
            .first_audio_listener()
            .or(camera)
            .and_then(listener_pose)
        {
            self.mixer.set_listener(listener);
        }
        for (index, bus) in AudioBus::ALL.into_iter().enumerate() {
            let gain = context
                .audio
                .volume(bus, context.presentation.player_settings());
            if self.volumes[index] != Some(gain) {
                self.mixer.set_volume(bus, gain);
                self.volumes[index] = Some(gain);
            }
        }
        if self.music != context.audio.music {
            self.mixer.set_music(
                context.audio.music.as_ref(),
                context.audio.music_fade_seconds,
            );
            self.music.clone_from(&context.audio.music);
        }
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        scene.visit_audio_sources(|uuid, pose, source| {
            if !source.autoplay || source.clip.is_empty() {
                return;
            }
            let position = pose.0.w_axis.truncate();
            let emitter = self.emitters.entry(uuid).or_insert_with(|| Emitter {
                source: AudioSource::default(),
                voice: None,
                frame,
            });
            emitter.frame = frame;
            if emitter.source != *source {
                if let Some(voice) = emitter.voice.take() {
                    self.mixer.stop(voice);
                }
                if let Ok(clip) = source.clip.parse::<AssetPath>() {
                    emitter.voice = self
                        .mixer
                        .play(&clip, voice_options(source, position, source.looped));
                }
                emitter.source.clone_from(source);
            } else if source.spatial
                && let Some(voice) = emitter.voice
            {
                self.mixer.set_position(voice, position);
            }
        });
        self.emitters.retain(|_, emitter| {
            if emitter.frame == frame {
                return true;
            }
            if let Some(voice) = emitter.voice {
                self.mixer.stop(voice);
            }
            false
        });
        for sound in context.audio.sounds.drain(..) {
            let position = match sound.owner {
                Some(uuid) => match render_position(scene, uuid) {
                    Some(position) => position,
                    None => continue,
                },
                None => Vec3::ZERO,
            };
            if let Some(voice) = self
                .mixer
                .play(&sound.clip, voice_options(&sound.source, position, false))
                && let Some(owner) = sound.owner
            {
                self.shots.push((owner, voice));
            }
        }
        self.shots.retain(|(owner, voice)| {
            let Some(position) = render_position(scene, *owner) else {
                self.mixer.stop(*voice);
                return false;
            };
            if !self.mixer.is_active(*voice) {
                return false;
            }
            self.mixer.set_position(*voice, position);
            true
        });
        self.mixer.update();
    }
}

fn render_position(scene: &Scene, uuid: Uuid) -> Option<Vec3> {
    let entity = scene.entity_by_uuid(uuid)?;
    Some(
        scene
            .component::<RenderGlobalTransform>(entity)?
            .0
            .w_axis
            .truncate(),
    )
}

fn listener_pose(transform: RenderGlobalTransform) -> Option<ListenerPose> {
    let matrix = transform.0;
    if !matrix.is_finite() || matrix.determinant().abs() <= f32::EPSILON {
        return None;
    }
    // The camera looks along -Z; the mixer receives the same orientation
    // and only its rotation, not the camera's authoring scale.
    let (_, rotation, position) = matrix.to_scale_rotation_translation();
    Some(ListenerPose {
        position,
        rotation: rotation.normalize(),
    })
}

fn voice_options(source: &AudioSource, position: Vec3, looping: bool) -> VoiceOptions {
    VoiceOptions {
        bus: source.bus,
        volume: source.volume,
        looping,
        spatial: source.spatial.then_some(SpatialVoice {
            position,
            min_distance: source.min_distance,
            max_distance: source.max_distance,
            attenuation: source.attenuation,
        }),
    }
}

impl Simulation {
    /// Native hosts opt in; headless simulations never open a sound device.
    pub fn enable_audio(&mut self, root: &std::path::Path) {
        self.set_audio_mixer(AudioMixer::new(root.to_owned()));
    }

    pub fn set_audio_mixer(&mut self, mixer: AudioMixer) {
        self.stop_audio();
        self.audio_output = Some(AudioOutput::new(mixer));
    }

    pub fn freeze_audio(&mut self) {
        if let Some(output) = &mut self.audio_output {
            output.mixer.set_frozen(true);
        }
    }

    pub fn stop_audio(&mut self) {
        if let Some(output) = &mut self.audio_output {
            output.clear_owners();
            output.mixer.clear();
            output.music = None;
        }
    }

    pub(super) fn leave_audio_scene(&mut self) {
        if let Some(output) = &mut self.audio_output {
            output.clear_owners();
            output.mixer.clear_scene_voices();
        }
    }

    pub(super) fn sync_audio(&mut self) {
        // Do not even query the camera/hierarchy for a headless simulation.
        if self.audio_output.is_none() {
            self.context_mut().audio.sounds.clear();
            return;
        }
        let camera = self
            .preferred_camera()
            .and_then(|uuid| self.scene().render_camera(uuid))
            .or_else(|| self.scene().first_render_camera())
            .map(|(pose, _)| pose);
        let context = self
            .context
            .as_mut()
            .expect("audio runs outside Lua phases");
        if let Some(output) = &mut self.audio_output {
            output.sync(context, camera);
        }
    }

    pub fn current_music(&self) -> Option<&AssetPath> {
        self.context().audio.music.as_ref()
    }

    pub fn active_audio_voices(&self) -> usize {
        self.audio_output
            .as_ref()
            .map_or(0, |output| output.mixer.active_voice_count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use engine_assets::AssetServer;
    use std::{fs, time::Duration};

    #[test]
    fn scene_voices_stop_on_despawn_and_stop_audio() -> Result<()> {
        let root = tempfile::tempdir()?;
        // A one-second mono PCM WAV. No dependencies on the demo assets,
        // system audio hardware, or wall-clock audio callback scheduling.
        let samples = 8_000_u32;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples * 2).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(8_000_u32.to_le_bytes());
        wav.extend(16_000_u32.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((samples * 2).to_le_bytes());
        for sample in 0..samples {
            let pcm = if sample % 40 < 20 {
                1_500_i16
            } else {
                -1_500_i16
            };
            wav.extend(pcm.to_le_bytes());
        }
        fs::write(root.path().join("loop.wav"), wav)?;
        let assets = AssetServer::with_root(root.path())?;
        let mut scene = Scene::new();
        let one = scene.spawn()?;
        let two = scene.spawn()?;
        for entity in [one, two] {
            scene.set_audio_source(
                entity,
                AudioSource {
                    clip: "loop.wav".to_owned(),
                    looped: true,
                    ..Default::default()
                },
            )?;
        }
        let mut simulation = Simulation::new(scene);
        simulation.set_audio_mixer(AudioMixer::mock(root.path().to_owned()));
        simulation.tick(Duration::ZERO, &assets)?;
        assert_eq!(simulation.active_audio_voices(), 2);
        simulation.scene_mut().despawn_recursive(one)?;
        simulation.tick(Duration::ZERO, &assets)?;
        assert_eq!(simulation.active_audio_voices(), 1);
        simulation.stop_audio();
        assert_eq!(simulation.active_audio_voices(), 0);
        Ok(())
    }
}
