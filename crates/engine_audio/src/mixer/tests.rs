use std::{fs, path::Path, thread, time::Instant};

use anyhow::{Context, Result, ensure};
use kira::backend::Renderer;

use super::*;

#[derive(Default)]
pub(super) struct CaptureBackend(Option<Renderer>);

impl Backend for CaptureBackend {
    type Settings = ();
    type Error = std::convert::Infallible;

    fn setup(_: (), _: usize) -> Result<(Self, u32), Self::Error> {
        Ok((Self::default(), DEFAULT_SAMPLE_RATE))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), Self::Error> {
        self.0 = Some(renderer);
        Ok(())
    }
}

fn with_capture(root: &Path) -> Result<AudioMixer> {
    let manager = AudioManager::<CaptureBackend>::new(AudioManagerSettings::default())?;
    Ok(AudioMixer::with_manager(
        root.to_owned(),
        manager,
        |manager| Driver::Capture(Box::new(manager)),
    ))
}

fn capture(mixer: &mut AudioMixer, frames: usize) -> Result<Vec<f32>> {
    mixer.update();
    let active = mixer.active.as_mut().context("test mixer must be active")?;
    let Driver::Capture(manager) = &mut active.driver else {
        anyhow::bail!("test mixer must use PCM capture");
    };
    let renderer = manager.backend_mut().0.as_mut().context("Kira renderer")?;
    let mut pcm = vec![0.0; frames * 2];
    renderer.on_start_processing();
    renderer.process(&mut pcm, 2);
    Ok(pcm)
}

fn wav(path: &Path, frames: usize, samples: [i16; 2]) -> Result<()> {
    // A constant stereo PCM clip makes energy, pan and transition direction
    // measurable with exact thresholds independent of the output hardware.
    let data_length = u32::try_from(frames * 4)?;
    let mut bytes = Vec::with_capacity(44 + data_length as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_length).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&DEFAULT_SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(DEFAULT_SAMPLE_RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_length.to_le_bytes());
    for _ in 0..frames {
        for value in samples {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn gentle_wait(mut ready: impl FnMut() -> bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        ensure!(Instant::now() < deadline, "audio worker did not respond");
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn wait_for_voice(mixer: &mut AudioMixer, voice: VoiceId) -> Result<()> {
    gentle_wait(|| {
        mixer.update();
        mixer.active.as_ref().is_some_and(|a| {
            a.voices
                .get(&voice)
                .is_some_and(|voice| voice.playing.is_some())
        })
    })
}

fn wait_for_music(mixer: &mut AudioMixer, replacing: bool) -> Result<()> {
    gentle_wait(|| {
        mixer.update();
        mixer
            .active
            .as_ref()
            .is_some_and(|a| a.music.is_some() && (!replacing || !a.music_tails.is_empty()))
    })?;
    // Kira's streaming decoder fills its ring in a different thread. Wait
    // briefly before consuming at test speed, not real-time device speed.
    thread::sleep(Duration::from_millis(50));
    Ok(())
}

fn levels(pcm: &[f32]) -> [f32; 2] {
    let (frames, remainder) = pcm.as_chunks::<2>();
    assert!(remainder.is_empty());
    let energy = frames
        .iter()
        .fold([0.0; 2], |e, &p| [e[0] + p[0] * p[0], e[1] + p[1] * p[1]]);
    energy.map(|e| (e / frames.len() as f32).sqrt())
}

fn spatial(position: Vec3, attenuation: AudioAttenuation) -> SpatialVoice {
    SpatialVoice {
        position,
        min_distance: 1.0,
        max_distance: 10.0,
        attenuation,
    }
}

#[test]
fn captured_pcm_pans_and_attenuates_in_listener_space() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path: AssetPath = "loop.wav".parse()?;
    wav(&directory.path().join("loop.wav"), 24_000, [8_000; 2])?;
    let mut mixer = with_capture(directory.path())?;
    let id = mixer
        .play(
            &path,
            VoiceOptions {
                looping: true,
                spatial: Some(spatial(Vec3::X, AudioAttenuation::Inverse)),
                ..Default::default()
            },
        )
        .context("start spatial voice")?;
    wait_for_voice(&mut mixer, id)?;
    let [near_left, near_right] = levels(&capture(&mut mixer, 1_024)?);
    assert!(
        near_right > near_left * 3.0,
        "near: {near_left} {near_right}"
    );

    mixer.set_position(id, Vec3::X * 5.0);
    let [_, far_right] = levels(&capture(&mut mixer, 2_048)?[2_048..]);
    assert!(far_right > 0.0 && far_right < 0.2 * near_right);

    mixer.set_position(id, Vec3::X * 10.0);
    let beyond = levels(&capture(&mut mixer, 2_048)?[2_048..]);
    assert!(beyond.iter().all(|sample| *sample < 1e-6));

    mixer.set_position(id, Vec3::X);
    mixer.set_listener(ListenerPose {
        rotation: Quat::from_rotation_y(std::f32::consts::PI),
        ..Default::default()
    });
    let [turned_left, turned_right] = levels(&capture(&mut mixer, 2_048)?[2_048..]);
    assert!(turned_left > turned_right * 3.0);
    assert!((turned_left - near_right).abs() < 0.01);
    Ok(())
}

#[test]
fn captured_pcm_keeps_buses_independent_and_obeys_master() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let sfx: AssetPath = "sfx.wav".parse()?;
    let ui: AssetPath = "ui.wav".parse()?;
    wav(&directory.path().join("sfx.wav"), 24_000, [8_000, 0])?;
    wav(&directory.path().join("ui.wav"), 24_000, [0, 4_000])?;
    let mut mixer = with_capture(directory.path())?;
    let looped = VoiceOptions {
        looping: true,
        ..Default::default()
    };
    let sfx = mixer.play(&sfx, looped).context("sfx voice")?;
    let ui = mixer
        .play(
            &ui,
            VoiceOptions {
                bus: AudioBus::Ui,
                ..looped
            },
        )
        .context("ui voice")?;
    wait_for_voice(&mut mixer, sfx)?;
    wait_for_voice(&mut mixer, ui)?;
    let [both_left, both_right] = levels(&capture(&mut mixer, 1_024)?);
    assert!(both_left > 0.15 && both_right > 0.08);

    mixer.set_volume(AudioBus::Sfx, 0.0);
    let [just_ui_left, just_ui_right] = levels(&capture(&mut mixer, 2_048)?[2_048..]);
    assert!(just_ui_left < 1e-6 && (just_ui_right - both_right).abs() < 0.005);

    mixer.set_volume(AudioBus::Master, 0.0);
    assert!(
        levels(&capture(&mut mixer, 2_048)?[2_048..])
            .iter()
            .all(|v| *v < 1e-6)
    );
    Ok(())
}

#[test]
fn streaming_music_crossfade_overlaps_the_two_tracks() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let first: AssetPath = "first.wav".parse()?;
    let second: AssetPath = "second.wav".parse()?;
    wav(&directory.path().join("first.wav"), 48_000, [8_000, 0])?;
    wav(&directory.path().join("second.wav"), 48_000, [0, 8_000])?;
    let mut mixer = with_capture(directory.path())?;
    mixer.set_music(Some(&first), 0.0);
    wait_for_music(&mut mixer, false)?;
    let first_level = levels(&capture(&mut mixer, 1_024)?);
    assert!(first_level[0] > 0.20 && first_level[1] < 1e-6);

    mixer.set_music(Some(&second), 0.050);
    // All audio stays on the first track until the new stream is prepared.
    wait_for_music(&mut mixer, true)?;
    let crossfade = capture(&mut mixer, 3_072)?;
    let start = levels(&crossfade[16..128]);
    let middle = levels(&crossfade[2_300..2_500]);
    let end = levels(&crossfade[5_600..6_000]);
    assert!(start[0] > 0.20 && start[1] < 0.015, "{start:?}");
    assert!(middle[0] > 0.12 && middle[1] > 0.12, "{middle:?}");
    assert!(end[0] < 1e-6 && end[1] > 0.20, "{end:?}");
    mixer.update();
    assert_eq!(mixer.active_voice_count(), 1);
    Ok(())
}

#[test]
fn paused_spatial_playhead_resumes_while_music_and_ui_continue() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let clip: AssetPath = "clip.wav".parse()?;
    let music: AssetPath = "music.wav".parse()?;
    let ui: AssetPath = "ui.wav".parse()?;
    wav(&directory.path().join("clip.wav"), 48_000, [8_000; 2])?;
    wav(&directory.path().join("music.wav"), 48_000, [5_000, 0])?;
    wav(&directory.path().join("ui.wav"), 48_000, [0, 4_000])?;

    let mut mixer = with_capture(directory.path())?;
    let voice = mixer
        .play(
            &clip,
            VoiceOptions {
                looping: true,
                spatial: Some(spatial(Vec3::X, AudioAttenuation::Linear)),
                ..Default::default()
            },
        )
        .context("3D voice")?;
    let ui = mixer
        .play(
            &ui,
            VoiceOptions {
                looping: true,
                bus: AudioBus::Ui,
                ..Default::default()
            },
        )
        .context("UI voice")?;
    wait_for_voice(&mut mixer, voice)?;
    wait_for_voice(&mut mixer, ui)?;
    mixer.set_music(Some(&music), 0.0);
    wait_for_music(&mut mixer, false)?;

    let position = |mixer: &AudioMixer| -> Result<(f64, f64)> {
        let active = mixer.active.as_ref().context("active")?;
        let voice = active.voices.get(&voice).context("voice")?;
        let playhead = voice.playing.as_ref().context("playhead")?.sound.position();
        let music = active.music.as_ref().context("music playhead")?.position();
        Ok((playhead, music))
    };
    capture(&mut mixer, 1_024)?;
    capture(&mut mixer, 0)?;
    let before = position(&mixer)?;
    assert!(before.0 > 0.0);

    mixer.set_game_paused(true);
    let paused = levels(&capture(&mut mixer, 1_024)?[200..]);
    capture(&mut mixer, 0)?;
    let during = position(&mixer)?;
    assert!((during.0 - before.0).abs() <= 1.0 / f64::from(DEFAULT_SAMPLE_RATE));
    assert!(during.1 > before.1);
    assert!(
        (0.14..0.17).contains(&paused[0]) && (0.11..0.13).contains(&paused[1]),
        "{paused:?}"
    );

    mixer.set_frozen(true);
    assert!(
        levels(&capture(&mut mixer, 1_024)?)
            .iter()
            .all(|v| *v < 0.001)
    );
    capture(&mut mixer, 0)?;
    let frozen = position(&mixer)?;
    assert!((frozen.1 - during.1).abs() <= 1.0 / f64::from(DEFAULT_SAMPLE_RATE));

    mixer.set_frozen(false);
    mixer.set_game_paused(false);
    let resumed = levels(&capture(&mut mixer, 1_024)?);
    capture(&mut mixer, 0)?;
    let after = position(&mixer)?;
    assert!(after.0 > during.0 && after.1 > during.1);
    assert!(resumed[1] > paused[1] + 0.10);
    Ok(())
}

#[test]
fn replacing_a_clip_hot_reloads_loop_and_broken_update_keeps_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let file = root.path().join("loop.wav");
    let asset: AssetPath = "loop.wav".parse()?;
    wav(&file, 24_000, [3_000; 2])?;
    let mut mixer = with_capture(root.path())?;
    let voice = mixer
        .play(
            &asset,
            VoiceOptions {
                looping: true,
                ..Default::default()
            },
        )
        .context("initial loop")?;
    wait_for_voice(&mut mixer, voice)?;
    let initial = levels(&capture(&mut mixer, 1_024)?);
    assert!((0.08..0.10).contains(&initial[0]), "{initial:?}");

    fs::write(&file, b"not valid WAV")?;
    // After a poll of the invalid replacement the old cached PCM remains.
    thread::sleep(Duration::from_millis(350));
    let damaged = levels(&capture(&mut mixer, 1_024)?);
    assert!((damaged[0] - initial[0]).abs() < 0.001);

    wav(&file, 25_000, [9_000; 2])?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let reloaded = levels(&capture(&mut mixer, 1_024)?);
        if reloaded[0] > initial[0] * 2.5 {
            break;
        }
        ensure!(Instant::now() < deadline, "clip loop was not hot-reloaded");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(mixer.is_active(voice));
    Ok(())
}

#[test]
fn stop_removes_pending_or_playing_spatial_voices_but_keeps_detached_audio_on_transition()
-> Result<()> {
    let root = tempfile::tempdir()?;
    let path: AssetPath = "clip.wav".parse()?;
    wav(&root.path().join("clip.wav"), 24_000, [8_000; 2])?;
    let mut mixer = AudioMixer::mock(root.path().to_owned());
    let looped = VoiceOptions {
        looping: true,
        ..Default::default()
    };
    let spatial_loop = VoiceOptions {
        spatial: Some(spatial(Vec3::ZERO, AudioAttenuation::Linear)),
        ..looped
    };
    let pending = mixer.play(&path, spatial_loop).context("pending voice")?;
    mixer.stop(pending);
    assert!(!mixer.is_active(pending));

    let attached = mixer.play(&path, spatial_loop).context("attached voice")?;
    let detached = mixer.play(&path, looped).context("detached voice")?;
    wait_for_voice(&mut mixer, attached)?;
    mixer.process_mock(1_024);
    mixer.clear_scene_voices();
    assert!(!mixer.is_active(attached));
    assert!(mixer.is_active(detached));

    mixer.clear();
    mixer.process_mock(1_024);
    assert!(!mixer.is_active(detached));
    assert_eq!(mixer.active_voice_count(), 0);
    Ok(())
}

#[test]
fn silent_backend_is_safe_without_any_device_or_files() -> Result<()> {
    let mut mixer = AudioMixer::silent();
    let clip: AssetPath = "does-not-exist.ogg".parse()?;
    mixer.set_music(Some(&clip), 0.5);
    assert!(mixer.play(&clip, VoiceOptions::default()).is_none());
    mixer.set_game_paused(true);
    mixer.set_frozen(true);
    mixer.update();
    mixer.clear();
    assert_eq!(mixer.active_voice_count(), 0);
    Ok(())
}

#[test]
fn walking_and_turning_around_a_loop_does_not_click() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path: AssetPath = "loop.wav".parse()?;
    // A constant signal: every change in the output comes from the mixer.
    wav(&directory.path().join("loop.wav"), 24_000, [16_000; 2])?;
    let mut mixer = with_capture(directory.path())?;
    let id = mixer
        .play(
            &path,
            VoiceOptions {
                looping: true,
                spatial: Some(spatial(Vec3::ZERO, AudioAttenuation::Inverse)),
                ..Default::default()
            },
        )
        .context("start spatial voice")?;
    wait_for_voice(&mut mixer, id)?;

    // A brisk 4 m/s walk around the source with quick turns of the head.
    let pose = |step: usize| {
        let time = step as f32 * 0.01;
        let angle = time * 4.0 / 2.5;
        ListenerPose {
            position: Vec3::new(angle.cos(), 0.0, angle.sin()) * (2.5 + time.sin()),
            rotation: Quat::from_rotation_y((time * 3.0).sin() * 3.0),
        }
    };
    // Arrive at the starting point first: a teleport is allowed to be abrupt.
    mixer.set_listener(pose(0));
    capture(&mut mixer, 4_800)?;

    let mut previous: Option<[f32; 2]> = None;
    let mut largest = 0.0_f32;
    // Ten seconds of ten-millisecond callbacks.
    for step in 0..1_000 {
        mixer.set_listener(pose(step));
        let pcm = capture(&mut mixer, 480)?;
        for &frame in pcm.as_chunks::<2>().0 {
            if let Some(last) = previous {
                for channel in 0..2 {
                    largest = largest.max((frame[channel] - last[channel]).abs());
                }
            }
            previous = Some(frame);
        }
    }
    // A step of one percent of full scale is an audible click.
    ensure!(largest < 0.01, "the mixer jumped by {largest}");
    Ok(())
}
