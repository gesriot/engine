//! A clip over one branch of the skeleton of the walking townsfolk.

use anyhow::{Context, Result};
use engine_assets::{AssetServer, GltfModel, Handle};
use engine_scene::{AnimationOverlay, Animator, Entity, Scene, SceneError};
use glam::Mat4;

const FRAME: f32 = 1.0 / 60.0;

struct Walker {
    assets: AssetServer,
    model: Handle<GltfModel>,
    scene: Scene,
    entity: Entity,
}

impl Walker {
    fn new() -> Result<Self> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets");
        let mut assets = AssetServer::with_root(root)?;
        let model = assets.load_gltf_model(&"models/skinned_townsfolk.glb".parse()?)?;
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let mut animator = Animator::new(model, 0, 0);
        animator.clip = "walk".into();
        scene.set_animator(entity, animator)?;
        let mut walker = Self {
            assets,
            model,
            scene,
            entity,
        };
        walker.step(0.0)?;
        Ok(walker)
    }

    fn step(&mut self, dt: f32) -> Result<Vec<Mat4>> {
        self.scene.update_animation_poses(&self.assets, dt, true);
        let pose = self.scene.render_skin_pose(self.entity);
        Ok(pose.context("walker pose")?.palette().to_vec())
    }

    fn overlay(&mut self, clip: &str, options: AnimationOverlay<'_>) -> Result<()> {
        Ok(self.scene.play_overlay(self.entity, clip, &options)?)
    }

    /// Is this joint of the skin in the branch of the named bone?
    fn branch(&self, bone: &str) -> Result<Vec<bool>> {
        let model = self.assets.gltf_model(self.model).context("model")?;
        let joints = model.skins()[0].joints();
        let root = joints
            .iter()
            .find(|joint| joint.name == bone)
            .context("branch root")?
            .node;
        Ok(joints
            .iter()
            .map(|joint| model.in_branch(joint.node, root))
            .collect())
    }
}

fn difference(a: &[Mat4], b: &[Mat4]) -> f32 {
    a.iter()
        .zip(b)
        .flat_map(|(a, b)| (*a - *b).to_cols_array())
        .fold(0.0, |max, value| max.max(value.abs()))
}

#[test]
fn an_overlay_moves_only_its_branch_and_gives_it_back() -> Result<()> {
    let mut plain = Walker::new()?;
    let mut covered = Walker::new()?;
    let arm = covered.branch("right.upper_arm")?;
    assert!(arm.iter().any(|inside| *inside) && arm.iter().any(|inside| !inside));
    covered.overlay(
        "idle",
        AnimationOverlay {
            bone: Some("right.upper_arm"),
            looping: true,
            ..Default::default()
        },
    )?;
    let mut moved = 0.0_f32;
    for _ in 0..90 {
        let (plain, covered) = (plain.step(FRAME)?, covered.step(FRAME)?);
        for (joint, inside) in arm.iter().enumerate() {
            if *inside {
                moved = moved.max(difference(&plain[joint..=joint], &covered[joint..=joint]));
            } else {
                assert_eq!(plain[joint], covered[joint], "joint {joint} is outside");
            }
        }
    }
    assert!(moved > 0.1, "the arm swings with the walk, moved {moved}");
    covered.scene.stop_overlay(covered.entity, None)?;
    for _ in 0..8 {
        plain.step(FRAME)?;
        covered.step(FRAME)?;
    }
    assert_eq!(plain.step(FRAME)?, covered.step(FRAME)?);
    Ok(())
}

#[test]
fn a_whole_body_overlay_shows_exactly_its_clip_after_the_fade() -> Result<()> {
    let mut walker = Walker::new()?;
    let mut idle = Walker::new()?;
    idle.scene
        .play_animation(idle.entity, "idle", 0.0, None, None)?;
    walker.overlay("idle", AnimationOverlay::default())?;
    for _ in 0..30 {
        walker.step(FRAME)?;
        idle.step(FRAME)?;
    }
    assert!(difference(&walker.step(FRAME)?, &idle.step(FRAME)?) < 1e-5);
    Ok(())
}

#[test]
fn an_interrupted_overlay_never_makes_the_pose_jump() -> Result<()> {
    let mut walker = Walker::new()?;
    let mut shown = walker.step(FRAME)?;
    let mut largest = 0.0_f32;
    let branches = [
        Some("chest"),
        None,
        Some("right.upper_arm"),
        Some("left.thigh"),
        None,
        Some("chest"),
    ];
    // Interrupt while fading in, at full weight and while giving way.
    for frames in [2, 5, 40, 160] {
        for (index, bone) in branches.into_iter().enumerate() {
            walker.overlay(
                if index % 2 == 0 { "idle" } else { "walk" },
                AnimationOverlay {
                    bone,
                    fade_in: 0.15,
                    fade_out: 0.2,
                    speed: 1.1,
                    looping: false,
                },
            )?;
            if index == 3 {
                walker.scene.stop_overlay(walker.entity, Some(0.1))?;
            }
            if index == 4 {
                // The clip below may change at the same moment.
                walker
                    .scene
                    .play_animation(walker.entity, "idle", 0.1, None, None)?;
            }
            let started = walker.step(0.0)?;
            assert!(
                difference(&shown, &started) < 1e-5,
                "overlay {index} after {frames} frames jumped"
            );
            shown = started;
            for _ in 0..frames {
                let next = walker.step(FRAME)?;
                largest = largest.max(difference(&shown, &next));
                shown = next;
            }
        }
        walker
            .scene
            .play_animation(walker.entity, "walk", 0.1, None, None)?;
        shown = walker.step(0.0)?;
    }
    assert!(largest < 0.15, "a frame moved the pose by {largest}");
    Ok(())
}

#[test]
fn an_unknown_bone_or_clip_is_an_error_and_keeps_the_current_overlay() -> Result<()> {
    let mut walker = Walker::new()?;
    walker.overlay("idle", AnimationOverlay::default())?;
    let tail = AnimationOverlay {
        bone: Some("tail"),
        ..Default::default()
    };
    let entity = walker.entity;
    assert!(matches!(
        walker.scene.play_overlay(entity, "idle", &tail),
        Err(SceneError::UnknownAnimationBone { bone, .. }) if bone == "tail"
    ));
    assert!(matches!(
        walker.scene.play_overlay(entity, "swim", &AnimationOverlay::default()),
        Err(SceneError::UnknownAnimationClip { name, .. }) if name == "swim"
    ));
    let overlay = walker.scene.animation_overlay(entity);
    assert_eq!(overlay.context("the first overlay")?.name, "idle");
    Ok(())
}
