//! A second clip over one branch of the skeleton.

use engine_assets::{ClipMarker, GltfModel, JointTransform};

use super::play;
use crate::AnimationPlayback;

/// The overlay clip covers this node.
const OVER: u8 = 1;
/// An interrupted overlay moved this node before the current one began.
const BEFORE: u8 = 2;

/// Kept after the clip ends, so that the next one reuses the buffers.
pub(super) struct Overlay {
    active: bool,
    /// Not drawn yet: `parts` still describe only what it interrupted.
    fresh: bool,
    clip: usize,
    playback: AnimationPlayback,
    ended: bool,
    root: Option<usize>,
    age: f32,
    fade_in: f32,
    fade_out: f32,
    /// Seconds since the clip began to give way, and how long that takes.
    leaving: Option<(f32, f32)>,
    parts: Vec<u8>,
    locals: Vec<JointTransform>,
    /// The pose shown at the moment of the interruption.
    before: Vec<JointTransform>,
    posed: Vec<JointTransform>,
}

impl Overlay {
    pub(super) fn new(nodes: usize) -> Self {
        Self {
            active: false,
            fresh: false,
            clip: 0,
            playback: AnimationPlayback {
                name: String::new(),
                time: 0.0,
                speed: 0.0,
                looping: false,
            },
            ended: false,
            root: None,
            age: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            leaving: None,
            parts: vec![0; nodes],
            locals: vec![JointTransform::default(); nodes],
            before: vec![JointTransform::default(); nodes],
            posed: vec![JointTransform::default(); nodes],
        }
    }

    /// Start from the beginning, taking over smoothly from an active overlay
    /// even when it covered another branch.
    pub(super) fn start(
        &mut self,
        clip: usize,
        playback: AnimationPlayback,
        root: Option<usize>,
        (fade_in, fade_out): (f32, f32),
    ) {
        if !self.active {
            self.parts.fill(0);
        } else if !self.fresh {
            self.before.copy_from_slice(&self.posed);
            for part in &mut self.parts {
                *part = if *part == 0 { 0 } else { BEFORE };
            }
        }
        self.active = true;
        self.fresh = true;
        self.clip = clip;
        self.playback = playback;
        self.ended = false;
        self.root = root;
        self.age = 0.0;
        self.fade_in = fade_in;
        self.fade_out = fade_out;
        self.leaving = None;
    }

    pub(super) fn stop(&mut self, fade: Option<f32>) {
        let fade = fade.unwrap_or(self.fade_out);
        match self.leaving {
            None => self.leaving = Some((0.0, fade)),
            // Hurry up from the weight that is left, never slow down.
            Some((time, total)) if fade < total - time => {
                let total = fade * total / (total - time);
                self.leaving = Some((total - fade, total));
            }
            Some(_) => {}
        }
    }

    pub(super) fn reset(&mut self) {
        self.active = false;
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn clip(&self) -> usize {
        self.clip
    }

    /// `None` as soon as the clip gives way to the main one.
    pub(super) fn playback(&self) -> Option<&AnimationPlayback> {
        (self.active && self.leaving.is_none()).then_some(&self.playback)
    }

    /// The main pose with the overlay on top. A leaving clip keeps moving,
    /// but its markers no longer count.
    pub(super) fn pose(
        &mut self,
        model: &GltfModel,
        main: &[JointTransform],
        dt: f32,
        markers: &[ClipMarker],
        passed: impl FnMut(Option<&ClipMarker>),
    ) -> &[JointTransform] {
        let clip = &model.clips()[self.clip];
        if std::mem::take(&mut self.fresh) {
            for (node, part) in self.parts.iter_mut().enumerate() {
                if self.root.is_none_or(|root| model.in_branch(node, root)) {
                    *part |= OVER;
                }
            }
        }
        let duration = clip.duration();
        if let Some((time, _)) = &mut self.leaving {
            *time += dt;
            play(
                &mut self.playback,
                &mut self.ended,
                dt,
                duration,
                &[],
                |_| {},
            );
        } else {
            self.age += dt;
            play(
                &mut self.playback,
                &mut self.ended,
                dt,
                duration,
                markers,
                passed,
            );
            if self.ended {
                self.leaving = Some((0.0, self.fade_out));
            }
        }
        let kept = match self.leaving {
            Some((time, fade)) if time >= fade => 0.0,
            Some((time, fade)) => 1.0 - time / fade,
            None => 1.0,
        };
        self.posed.copy_from_slice(main);
        if kept == 0.0 {
            self.active = false;
            return &self.posed;
        }
        let arrived = if self.age < self.fade_in {
            self.age / self.fade_in
        } else {
            1.0
        };
        model.sample_locals(Some(clip), self.playback.time, &mut self.locals);
        for (node, pose) in self.posed.iter_mut().enumerate() {
            if self.parts[node] & BEFORE != 0 && arrived < 1.0 {
                *pose = pose.blend(self.before[node], (1.0 - arrived) * kept);
            }
            if self.parts[node] & OVER != 0 {
                *pose = pose.blend(self.locals[node], arrived * kept);
            }
        }
        &self.posed
    }
}
