//! Named moments of a clip: when they are passed, and in which order.

use std::{fs, path::Path, thread, time::Duration};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{AnimationOverlay, AnimationPreview, Animator, Entity, Scene};

#[path = "../../engine_assets/tests/support/skinned_arm.rs"]
mod skinned_arm;

/// "bend" lasts one second. The list is out of order on purpose.
const MARKERS: &str = r#"(version: 1, clips: {"bend": [
    (name: "late", time: 0.8), (name: "start", time: 0.0),
    (name: "step", time: 0.25), (name: "sound", time: 0.25), (name: "last", time: 1.0),
]})"#;

struct Arm {
    root: tempfile::TempDir,
    assets: AssetServer,
    scene: Scene,
    entity: Entity,
}

fn write_markers(root: &Path, source: &str) -> Result<()> {
    Ok(fs::write(root.join("arm.markers.ron"), source)?)
}

fn arm(markers: &str) -> Result<Arm> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("arm.glb"), skinned_arm::skinned_arm_glb())?;
    write_markers(root.path(), markers)?;
    let mut assets = AssetServer::with_root(root.path())?;
    let model = assets.load_gltf_model(&"arm.glb".parse()?)?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let mut animator = Animator::new(model, 0, 0);
    animator.clip = "bend".into();
    scene.set_animator(entity, animator)?;
    let mut arm = Arm {
        root,
        assets,
        scene,
        entity,
    };
    arm.update(0.0);
    Ok(arm)
}

impl Arm {
    fn update(&mut self, dt: f32) -> Vec<String> {
        self.scene.update_animation_poses(&self.assets, dt, true);
        let uuid = self.scene.uuid(self.entity);
        self.scene
            .animation_events_mut()
            .iter()
            .map(|event| {
                assert_eq!(Some(event.entity), uuid);
                format!("{}:{}", event.clip, event.marker())
            })
            .collect()
    }

    fn run(&mut self, frames: usize, dt: f32) -> Vec<String> {
        (0..frames).flat_map(|_| self.update(dt)).collect()
    }
}

const LAP: [&str; 5] = [
    "bend:start",
    "bend:step",
    "bend:sound",
    "bend:late",
    "bend:last",
];

#[test]
fn a_looping_clip_passes_the_same_markers_at_any_frame_rate() -> Result<()> {
    // 2.9 s: two whole passes and a third that stops short of its last marker.
    let expected: Vec<_> = LAP.iter().cycle().take(14).copied().collect();
    for rate in [15, 60, 240] {
        let mut arm = arm(MARKERS)?;
        let frames = rate * 29 / 10;
        let passed = arm.run(frames, 1.0 / rate as f32);
        assert_eq!(passed, expected, "at {rate} frames per second");
    }
    // One long frame passes everything in the same order.
    assert_eq!(arm(MARKERS)?.update(2.9), expected);
    Ok(())
}

#[test]
fn a_clip_without_a_loop_announces_its_end_once() -> Result<()> {
    let expected: Vec<_> = LAP.into_iter().chain(["bend:end"]).collect();
    for rate in [15, 60, 240] {
        let mut arm = arm(MARKERS)?;
        arm.scene
            .play_animation(arm.entity, "idle", 0.0, None, None)?;
        arm.scene
            .play_animation(arm.entity, "bend", 0.0, None, Some(false))?;
        let passed = arm.run(rate * 2, 1.0 / rate as f32);
        assert_eq!(passed, expected, "at {rate} frames per second");
        // The way back starts at the end that was already announced.
        arm.scene.set_animation_speed(arm.entity, -1.0)?;
        assert_eq!(
            arm.run(rate * 2, 1.0 / rate as f32),
            [
                "bend:last",
                "bend:late",
                "bend:sound",
                "bend:step",
                "bend:start",
                "bend:end"
            ]
        );
    }
    Ok(())
}

#[test]
fn only_the_current_clip_in_motion_passes_markers() -> Result<()> {
    let mut arm = arm(MARKERS)?;
    assert_eq!(arm.update(0.1), ["bend:start"]);
    assert!(arm.update(0.0).is_empty(), "a pause stands still");
    arm.scene
        .play_animation(arm.entity, "idle", 0.5, None, None)?;
    assert!(
        arm.run(10, 0.1).is_empty(),
        "the clip fading out went past its markers"
    );
    // Edit and its preview move the pose only.
    arm.scene
        .play_animation(arm.entity, "bend", 0.0, None, None)?;
    arm.scene
        .set_animation_preview(arm.entity, AnimationPreview::Playing)?;
    arm.scene.update_animation_poses(&arm.assets, 0.9, false);
    assert!(!arm.scene.has_animation_events());
    Ok(())
}

#[test]
fn an_edited_marker_file_replaces_the_live_one_only_when_it_is_valid() -> Result<()> {
    let mut arm = arm(MARKERS)?;
    let mut lap_after = |source: &str| -> Result<Vec<String>> {
        write_markers(arm.root.path(), source)?;
        arm.assets.poll_marker_changes();
        thread::sleep(Duration::from_millis(260));
        arm.scene
            .play_animation(arm.entity, "idle", 0.0, None, None)?;
        arm.scene
            .play_animation(arm.entity, "bend", 0.0, None, None)?;
        Ok(arm.run(9, 0.1))
    };
    let edited = r#"(version: 1, clips: {"bend": [(name: "hit", time: 0.5)]})"#;
    assert_eq!(lap_after(edited)?, ["bend:hit"]);
    for invalid in [
        "(version: 1, clips: {",
        r#"(version: 2, clips: {})"#,
        r#"(version: 1, clips: {"wave": []})"#,
        r#"(version: 1, clips: {"bend": [(name: "hit", time: 1.5)]})"#,
        r#"(version: 1, clips: {"bend": [(name: "end", time: 0.5)]})"#,
    ] {
        assert_eq!(lap_after(invalid)?, ["bend:hit"], "{invalid}");
    }
    assert!(lap_after("(version: 1, clips: {})")?.is_empty());
    lap_after(edited)?;
    fs::remove_file(arm.root.path().join("arm.markers.ron"))?;
    arm.assets.poll_marker_changes();
    let clip = arm.scene.component::<Animator>(arm.entity);
    let model = clip.and_then(|clip| clip.model()).context("arm model")?;
    assert!(arm.assets.clip_markers(model, 1).is_empty());
    Ok(())
}

#[test]
fn an_overlay_passes_its_own_markers_beside_the_clip_below() -> Result<()> {
    let both: Vec<_> = LAP.into_iter().chain(["bend:end"]).collect();
    for rate in [15, 60, 240] {
        let mut arm = arm(MARKERS)?;
        arm.scene
            .play_animation(arm.entity, "idle", 0.0, None, None)?;
        arm.scene
            .play_overlay(arm.entity, "bend", &AnimationOverlay::default())?;
        assert_eq!(arm.run(rate * 2, 1.0 / rate as f32), both, "at {rate}");
        assert!(arm.scene.animation_overlay(arm.entity).is_none());
    }
    // A second call starts over, a stopped overlay goes on in silence.
    let mut arm = arm(MARKERS)?;
    arm.scene
        .play_animation(arm.entity, "idle", 0.0, None, None)?;
    for _ in 0..2 {
        arm.scene
            .play_overlay(arm.entity, "bend", &AnimationOverlay::default())?;
        assert_eq!(arm.update(0.5), &LAP[..3]);
    }
    arm.scene.stop_overlay(arm.entity, Some(2.0))?;
    assert!(arm.scene.animation_overlay(arm.entity).is_none());
    assert!(arm.run(15, 0.1).is_empty());
    Ok(())
}

#[test]
fn seeking_passes_nothing_and_leaves_a_finished_clip_silent() -> Result<()> {
    let mut arm = arm(MARKERS)?;
    arm.scene.set_animation_time(arm.entity, 2.3)?;
    let time = |arm: &Arm| arm.scene.animation(arm.entity).map(|clip| clip.time);
    assert!((time(&arm).context("looping clip")? - 0.3).abs() < 1e-5);
    assert_eq!(arm.update(0.6), ["bend:late"]);
    arm.scene
        .play_animation(arm.entity, "bend", 0.0, None, Some(false))?;
    arm.scene.set_animation_time(arm.entity, 1000.0)?;
    assert_eq!(time(&arm), Some(1.0));
    assert!(arm.run(5, 0.1).is_empty(), "a corpse does not fall again");
    arm.scene.set_animation_time(arm.entity, 0.9)?;
    assert_eq!(arm.run(5, 0.1), ["bend:last", "bend:end"]);
    assert!(arm.scene.set_animation_time(arm.entity, f32::NAN).is_err());
    Ok(())
}
