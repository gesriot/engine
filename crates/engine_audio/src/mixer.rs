use std::{collections::HashMap, path::PathBuf, time::Duration};

use engine_assets::AssetPath;
use engine_core::{AudioAttenuation, AudioBus};
use glam::{Quat, Vec3};
use kira::{
    AudioManager, AudioManagerSettings, Decibels, Easing, ResourceLimitReached, Tween,
    backend::{
        Backend,
        mock::{MockBackend, MockBackendSettings},
    },
    listener::ListenerHandle,
    sound::{
        PlaybackState,
        static_sound::{StaticSoundData, StaticSoundHandle},
    },
    track::{SpatialTrackBuilder, SpatialTrackHandle, TrackBuilder, TrackHandle},
};
use tracing::warn;

use crate::{
    device::{DEFAULT_SAMPLE_RATE, NativeBackend},
    sources::{Loaded, MusicHandle, PreparedMusic, Request, Sources},
};

const MAX_VOICES: usize = 128;
const MOCK_BLOCK: usize = 128;
const SPATIAL_TWEEN_MS: u64 = 15;

/// Opaque handle valid only for the mixer that created it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct VoiceId(u64);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListenerPose {
    pub position: Vec3,
    pub rotation: Quat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialVoice {
    pub position: Vec3,
    pub min_distance: f32,
    pub max_distance: f32,
    pub attenuation: AudioAttenuation,
}

impl SpatialVoice {
    fn valid(self) -> bool {
        self.position.is_finite()
            && self.min_distance.is_finite()
            && self.max_distance.is_finite()
            && self.min_distance > 0.0
            && self.max_distance > self.min_distance
    }

    fn gain(self, listener: Vec3) -> f32 {
        let distance = self
            .position
            .distance(listener)
            .clamp(self.min_distance, self.max_distance);
        let linear = (self.max_distance - distance) / (self.max_distance - self.min_distance);
        match self.attenuation {
            AudioAttenuation::Linear => linear,
            AudioAttenuation::Inverse => linear * (self.min_distance / distance),
        }
    }
}

/// Per-playback controls independent of serialized scene components.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceOptions {
    pub bus: AudioBus,
    pub volume: f32,
    pub looping: bool,
    pub spatial: Option<SpatialVoice>,
}

impl Default for VoiceOptions {
    fn default() -> Self {
        Self {
            bus: AudioBus::Sfx,
            volume: 1.0,
            looping: false,
            spatial: None,
        }
    }
}

enum Driver {
    Native {
        _manager: Box<AudioManager<NativeBackend>>,
    },
    Mock(Box<AudioManager<MockBackend>>),
    #[cfg(test)]
    Capture(Box<AudioManager<tests::CaptureBackend>>),
}

struct Tracks {
    master: TrackHandle,
    music: TrackHandle,
    sfx: TrackHandle,
    ui: TrackHandle,
}

impl Tracks {
    fn new<B: Backend>(manager: &mut AudioManager<B>) -> Result<Self, ResourceLimitReached> {
        let bus = || {
            TrackBuilder::new()
                .sound_capacity(MAX_VOICES)
                // The audio callback may not have reclaimed replaced spatial
                // tracks yet when a hot reload restarts a batch of loops.
                .sub_track_capacity(MAX_VOICES * 2)
        };
        let mut master = manager.add_sub_track(bus().sub_track_capacity(MAX_VOICES * 2 + 3))?;
        Ok(Self {
            music: master.add_sub_track(bus())?,
            sfx: master.add_sub_track(bus())?,
            ui: master.add_sub_track(bus())?,
            master,
        })
    }

    fn get(&mut self, bus: AudioBus) -> &mut TrackHandle {
        match bus {
            AudioBus::Master => &mut self.master,
            AudioBus::Music => &mut self.music,
            AudioBus::Sfx => &mut self.sfx,
            AudioBus::Ui => &mut self.ui,
        }
    }
}

enum Clip {
    Loading,
    Ready(Box<StaticSoundData>),
    Unavailable,
}

struct Playing {
    sound: StaticSoundHandle,
    spatial: Option<SpatialTrackHandle>,
}

struct Voice {
    path: AssetPath,
    options: VoiceOptions,
    playing: Option<Playing>,
}

impl Voice {
    fn start(
        &mut self,
        clip: &StaticSoundData,
        tracks: &mut Tracks,
        listener: &ListenerHandle,
        listener_position: Vec3,
        game_paused: bool,
    ) -> bool {
        self.stop();
        let mut data = clip.volume(db(self.options.volume));
        if self.options.looping {
            data = data.loop_region(..);
        }
        let track = tracks.get(self.options.bus);
        let playing = if let Some(spatial) = self.options.spatial {
            let track_settings = SpatialTrackBuilder::new()
                // Exact, normalized attenuation is computed by the engine; let
                // Kira calculate directional panning in listener space.
                .attenuation_function(None)
                .volume(db(spatial.gain(listener_position)))
                .spatialization_strength(1.0)
                .sub_track_capacity(0)
                .sound_capacity(1);
            track
                .add_spatial_sub_track(listener, spatial.position.to_array(), track_settings)
                .ok()
                .and_then(|mut spatial| {
                    let mut sound = spatial.play(data).ok()?;
                    if game_paused {
                        sound.pause(instant());
                    }
                    Some(Playing {
                        sound,
                        spatial: Some(spatial),
                    })
                })
        } else {
            track.play(data).ok().map(|sound| Playing {
                sound,
                spatial: None,
            })
        };
        self.playing = playing;
        self.playing.is_some()
    }

    fn stop(&mut self) {
        if let Some(mut playing) = self.playing.take() {
            playing.sound.stop(instant());
        }
    }

    fn active(&self) -> bool {
        self.playing
            .as_ref()
            .is_none_or(|playing| playing.sound.state() != PlaybackState::Stopped)
    }

    fn set_spatial_playback(&mut self, paused: bool) {
        if let Some(playing) = &mut self.playing
            && playing.spatial.is_some()
        {
            if paused {
                playing.sound.pause(instant());
            } else {
                playing.sound.resume(instant());
            }
        }
    }

    fn update_gain(&mut self, listener: Vec3) {
        if let Some(playing) = &mut self.playing
            && let Some(spatial) = &mut playing.spatial
            && let Some(options) = self.options.spatial
        {
            spatial.set_volume(db(options.gain(listener)), spatial_tween());
        }
    }
}

struct Active {
    driver: Driver,
    sources: Sources,
    tracks: Tracks,
    listener: ListenerHandle,
    pose: ListenerPose,
    game_paused: bool,
    frozen: bool,
    clips: HashMap<AssetPath, Clip>,
    voices: HashMap<VoiceId, Voice>,
    voice_serial: u64,
    requested_music: Option<AssetPath>,
    music_serial: u64,
    fade_out: Tween,
    music: Option<MusicHandle>,
    music_tails: Vec<MusicHandle>,
    capacity_warned: bool,
}

impl Active {
    fn accept(&mut self, result: Loaded) {
        match result {
            Loaded::Clip { path, clip } => {
                if let Some(clip) = clip {
                    self.voices.retain(|_, voice| {
                        voice.path != path
                            || (voice.playing.is_some() && !voice.options.looping)
                            || voice.start(
                                &clip,
                                &mut self.tracks,
                                &self.listener,
                                self.pose.position,
                                self.game_paused,
                            )
                    });
                    self.clips.insert(path, Clip::Ready(clip));
                } else if !matches!(self.clips.get(&path), Some(Clip::Ready(_))) {
                    self.voices
                        .retain(|_, voice| voice.path != path || voice.playing.is_some());
                    self.clips.insert(path, Clip::Unavailable);
                }
            }
            Loaded::Music { serial, music } if serial == self.music_serial => {
                self.replace_music(music);
            }
            Loaded::Music { .. } => {}
        }
    }

    fn replace_music(&mut self, music: PreparedMusic) {
        match self.tracks.music.play(music) {
            Ok(next) => {
                self.fade_music_out();
                self.music = Some(next);
            }
            Err(error) => warn!(%error, "could not start music"),
        }
    }

    fn fade_music_out(&mut self) {
        if let Some(mut previous) = self.music.take() {
            previous.stop(self.fade_out);
            self.music_tails.push(previous);
        }
    }

    fn warn_capacity(&mut self) {
        if !self.capacity_warned {
            warn!("audio mixer voice or request capacity reached");
            self.capacity_warned = true;
        }
    }
}

/// Audio entry point for the host. Methods never open project files or block
/// waiting for a device. Construct one for runtime/Play and drop it on Stop.
#[derive(Default)]
pub struct AudioMixer {
    active: Option<Box<Active>>,
}

impl AudioMixer {
    /// Uses the OS's default output when available; otherwise discards output
    /// while still allowing device changes to make sound available later.
    pub fn new(asset_root: PathBuf) -> Self {
        match AudioManager::<NativeBackend>::new(AudioManagerSettings::default()) {
            Ok(manager) => Self::with_manager(asset_root, manager, |manager| Driver::Native {
                _manager: Box::new(manager),
            }),
            Err(error) => {
                warn!(%error, "could not start audio device worker; sound disabled");
                Self::silent()
            }
        }
    }

    /// Explicit device-free playback for headless simulation.
    pub fn silent() -> Self {
        Self::default()
    }

    /// Uses Kira's MockBackend, without opening a physical output.
    pub fn mock(asset_root: PathBuf) -> Self {
        let manager = AudioManager::<MockBackend>::new(AudioManagerSettings {
            backend_settings: MockBackendSettings {
                sample_rate: DEFAULT_SAMPLE_RATE,
            },
            internal_buffer_size: MOCK_BLOCK,
            ..Default::default()
        })
        .expect("Kira's MockBackend setup always succeeds");
        Self::with_manager(asset_root, manager, |manager| {
            Driver::Mock(Box::new(manager))
        })
    }

    fn with_manager<B: Backend>(
        asset_root: PathBuf,
        mut manager: AudioManager<B>,
        driver: impl FnOnce(AudioManager<B>) -> Driver,
    ) -> Self {
        let Ok(sources) = Sources::new(asset_root).inspect_err(|error| {
            warn!(%error, "could not start audio asset worker; sound disabled");
        }) else {
            return Self::silent();
        };
        let tracks = Tracks::new(&mut manager)
            .expect("default Kira capacities can accommodate the four mixer buses");
        let pose = ListenerPose::default();
        let listener = manager
            .add_listener(pose.position.to_array(), pose.rotation.to_array())
            .expect("default Kira capacity accommodates one listener");
        Self {
            active: Some(Box::new(Active {
                driver: driver(manager),
                sources,
                tracks,
                listener,
                pose,
                game_paused: false,
                frozen: false,
                clips: HashMap::new(),
                voices: HashMap::new(),
                voice_serial: 0,
                requested_music: None,
                music_serial: 0,
                fade_out: instant(),
                music: None,
                music_tails: Vec::new(),
                capacity_warned: false,
            })),
        }
    }

    /// Process enough complete MockBackend blocks to cover `frames` samples.
    /// No effect on the native and silent backends.
    pub fn process_mock(&mut self, frames: usize) {
        self.update();
        if let Some(active) = &mut self.active
            && let Driver::Mock(manager) = &mut active.driver
        {
            for _ in 0..frames.div_ceil(MOCK_BLOCK) {
                manager.backend_mut().on_start_processing();
                manager.backend_mut().process();
            }
        }
    }

    pub fn play(&mut self, path: &AssetPath, options: VoiceOptions) -> Option<VoiceId> {
        let active = self.active.as_mut()?;
        if options.spatial.is_some_and(|spatial| !spatial.valid()) {
            warn!(%path, "invalid spatial audio options");
            return None;
        }
        if active.voices.len() >= MAX_VOICES {
            active.warn_capacity();
            return None;
        }
        let mut voice = Voice {
            path: path.clone(),
            options,
            playing: None,
        };
        match active.clips.get(path) {
            Some(Clip::Ready(clip)) => {
                if !voice.start(
                    clip,
                    &mut active.tracks,
                    &active.listener,
                    active.pose.position,
                    active.game_paused,
                ) {
                    active.warn_capacity();
                    return None;
                }
            }
            Some(Clip::Loading) => {}
            Some(Clip::Unavailable) => return None,
            None => {
                if active
                    .sources
                    .requests
                    .try_send(Request::WatchClip(path.clone()))
                    .is_err()
                {
                    active.warn_capacity();
                    return None;
                }
                active.clips.insert(path.clone(), Clip::Loading);
            }
        }
        active.voice_serial = active.voice_serial.wrapping_add(1);
        let id = VoiceId(active.voice_serial);
        active.voices.insert(id, voice);
        Some(id)
    }

    pub fn stop(&mut self, id: VoiceId) {
        if let Some(active) = &mut self.active
            && let Some(mut voice) = active.voices.remove(&id)
        {
            voice.stop();
        }
    }

    /// True while decoding, playing or paused. A stopped/completed voice is
    /// false before it's removed by `update`.
    pub fn is_active(&self, id: VoiceId) -> bool {
        self.active
            .as_ref()
            .and_then(|active| active.voices.get(&id))
            .is_some_and(Voice::active)
    }

    pub fn active_voice_count(&self) -> usize {
        self.active.as_ref().map_or(0, |active| {
            active
                .voices
                .values()
                .filter(|voice| voice.active())
                .count()
                + usize::from(active.music.is_some())
                + active.music_tails.len()
        })
    }

    pub fn set_position(&mut self, id: VoiceId, position: Vec3) {
        if !position.is_finite() {
            return;
        }
        if let Some(active) = &mut self.active
            && let Some(voice) = active.voices.get_mut(&id)
            && let Some(options) = &mut voice.options.spatial
            && options.position != position
        {
            options.position = position;
            if let Some(playing) = &mut voice.playing
                && let Some(spatial) = &mut playing.spatial
            {
                spatial.set_position(position.to_array(), spatial_tween());
            }
            voice.update_gain(active.pose.position);
        }
    }

    pub fn set_listener(&mut self, pose: ListenerPose) {
        if !pose.position.is_finite() || !pose.rotation.is_normalized() {
            return;
        }
        if let Some(active) = &mut self.active {
            if active.pose.position != pose.position {
                active
                    .listener
                    .set_position(pose.position.to_array(), spatial_tween());
                for voice in active.voices.values_mut() {
                    voice.update_gain(pose.position);
                }
            }
            if active.pose.rotation != pose.rotation {
                active
                    .listener
                    .set_orientation(pose.rotation.to_array(), spatial_tween());
            }
            active.pose = pose;
        }
    }

    /// Game pause applies only to the spatial voices.
    pub fn set_game_paused(&mut self, paused: bool) {
        if let Some(active) = &mut self.active
            && active.game_paused != paused
        {
            active.game_paused = paused;
            for voice in active.voices.values_mut() {
                voice.set_spatial_playback(paused);
            }
        }
    }

    /// The editor's own Pause freezes the master track, hence also UI/music.
    pub fn set_frozen(&mut self, frozen: bool) {
        if let Some(active) = &mut self.active
            && active.frozen != frozen
        {
            active.frozen = frozen;
            if frozen {
                active.tracks.master.pause(instant());
            } else {
                active.tracks.master.resume(instant());
            }
        }
    }

    pub fn set_volume(&mut self, bus: AudioBus, volume: f32) {
        if let Some(active) = &mut self.active {
            active
                .tracks
                .get(bus)
                .set_volume(db(volume), Tween::default());
        }
    }

    /// Start/replace looping streaming music. A new track is prepared before
    /// the old one fades out. Passing `None` fades to silence.
    pub fn set_music(&mut self, path: Option<&AssetPath>, fade_seconds: f32) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active.requested_music.as_ref() == path {
            return;
        }
        let duration = Duration::try_from_secs_f32(fade_seconds.max(0.0)).unwrap_or(Duration::ZERO);
        // Kira interpolates volume in dB, where a linear tween in dB would
        // make both tracks nearly silent in the middle. The paired curves
        // put each track at about -3 dB there (constant power approximation).
        let fade_in = Tween {
            duration,
            easing: Easing::OutPowf(4.32),
            ..Tween::default()
        };
        let fade_out = Tween {
            duration,
            easing: Easing::InPowf(4.32),
            ..Tween::default()
        };
        let serial = active.music_serial.wrapping_add(1);
        if active
            .sources
            .requests
            .try_send(Request::Music {
                path: path.cloned(),
                serial,
                fade_in,
            })
            .is_err()
        {
            active.warn_capacity();
            if path.is_some() {
                return;
            }
        }
        active.requested_music = path.cloned();
        active.music_serial = serial;
        active.fade_out = fade_out;
        if path.is_none() {
            active.fade_music_out();
        }
    }

    /// Stop spatial voices on scene transition. Music and detached 2D sounds
    /// (e.g. a door opening while the destination scene is loaded) survive.
    pub fn clear_scene_voices(&mut self) {
        if let Some(active) = &mut self.active {
            active.voices.retain(|_, voice| {
                if voice.options.spatial.is_some() {
                    voice.stop();
                    false
                } else {
                    true
                }
            });
        }
    }

    /// Stop every voice and forget pending plays while retaining decoded clips.
    pub fn clear(&mut self) {
        if let Some(active) = &mut self.active {
            for (_, mut voice) in active.voices.drain() {
                voice.stop();
            }
            active.requested_music = None;
            active.music_serial = active.music_serial.wrapping_add(1);
            let _ = active.sources.requests.try_send(Request::Music {
                path: None,
                serial: active.music_serial,
                fade_in: instant(),
            });
            if let Some(mut music) = active.music.take() {
                music.stop(instant());
            }
            for mut tail in active.music_tails.drain(..) {
                tail.stop(instant());
            }
        }
    }

    /// Drain prepared assets without waiting and reap finished voices.
    pub fn update(&mut self) {
        if let Some(active) = &mut self.active {
            while let Ok(result) = active.sources.loaded.try_recv() {
                active.accept(result);
            }
            active.voices.retain(|_, voice| voice.active());
            active
                .music_tails
                .retain(|music| music.state() != PlaybackState::Stopped);
            if let Some(music) = &mut active.music
                && let Some(error) = music.pop_error()
            {
                warn!(path = ?active.requested_music, %error, "music decoding failed");
            }
        }
    }
}

fn db(gain: f32) -> Decibels {
    if !gain.is_finite() || gain <= 0.001 {
        Decibels::SILENCE
    } else {
        Decibels(20.0 * gain.min(1.0).log10())
    }
}

fn instant() -> Tween {
    Tween {
        duration: Duration::ZERO,
        ..Tween::default()
    }
}

fn spatial_tween() -> Tween {
    Tween {
        duration: Duration::from_millis(SPATIAL_TWEEN_MS),
        ..Tween::default()
    }
}

#[cfg(test)]
mod tests;
