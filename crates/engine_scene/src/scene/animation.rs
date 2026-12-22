use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use engine_assets::{AssetServer, ClipMarker, GltfModel, Handle, JointTransform, SkinData};
use engine_core::Aabb;
use glam::{Mat4, Vec3};
use hecs::Ref;

mod overlay;

use self::overlay::Overlay;
use super::Scene;
use crate::{
    AnimationEvent, AnimationOverlay, AnimationPlayback, AnimationPreview, Animator,
    BoneAttachment, Entity, Parent, RenderGlobalTransform, RenderSkinPose, SceneError, Uuid,
};

/// A long frame of a very short or fast clip passes only so many repeats.
const MAX_LAPS: u64 = 32;

#[derive(Default)]
pub(super) struct SceneAnimationScratch {
    followers: Vec<(Entity, Entity)>,
    attachments: Vec<PendingAttachment>,
    attachment_rows: HashMap<Entity, usize>,
    applied: Vec<(Entity, Mat4)>,
    events: Vec<AnimationEvent>,
}

struct PendingAttachment {
    entity: Entity,
    owner: Entity,
    bone: Mat4,
    base: Mat4,
    applied: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Edit,
    Preview,
    Play,
}

struct Resolved {
    /// Both translation and rotation for attachment locations use this
    /// mesh-space conversion, but never the per-joint inverse-bind matrix.
    inverse_mesh_bind: Mat4,
    clips: Vec<(Arc<str>, f32)>,
    bones: Vec<(String, usize)>,
}

impl Resolved {
    fn clip(&self, name: &str) -> Result<usize, SceneError> {
        self.clips
            .iter()
            .position(|(clip, _)| **clip == *name)
            .ok_or_else(|| SceneError::UnknownAnimationClip {
                name: name.to_owned(),
                available: self
                    .clips
                    .iter()
                    .map(|(name, _)| &**name)
                    .collect::<Vec<_>>()
                    .join(", "),
            })
    }
}

#[derive(Default)]
struct Player {
    resolved: Option<Resolved>,
    attempted: bool,
    current: Option<AnimationPlayback>,
    clip: Option<usize>,
    /// The end of the current clip was already announced.
    ended: bool,
    fade: Option<Fade>,
    overlay: Option<Box<Overlay>>,
    mode: Option<Mode>,
    preview: AnimationPreview,
    /// Previewed in place of the default clip.
    preview_clip: Option<usize>,
    dirty: bool,
    locals: Vec<JointTransform>,
    source: Vec<JointTransform>,
    globals: Vec<Mat4>,
}

struct Fade {
    from: Option<Cursor>,
    time: f32,
    duration: f32,
}

#[derive(Clone, Copy)]
struct Cursor {
    clip: usize,
    time: f32,
    speed: f32,
    looping: bool,
}

impl Player {
    fn resolve(&mut self, model: &GltfModel, animator: &Animator) -> Option<()> {
        let skin = model.skins().get(animator.skin)?;
        let inverse_mesh_bind = model.inverse_mesh_bind(animator.node)?;
        if model.skin_for_node(animator.node) != Some(animator.skin) {
            return None;
        }
        self.locals
            .resize(model.nodes().len(), JointTransform::default());
        self.source
            .resize(model.nodes().len(), JointTransform::default());
        self.globals.resize(model.nodes().len(), Mat4::IDENTITY);
        self.resolved = Some(Resolved {
            inverse_mesh_bind,
            clips: model
                .clips()
                .iter()
                .map(|clip| (clip.name().into(), clip.duration()))
                .collect(),
            bones: skin
                .joints()
                .iter()
                .map(|joint| (joint.name.clone(), joint.node))
                .collect(),
        });
        Some(())
    }

    fn reset_mode(&mut self, animator: &Animator, resolved: &Resolved, mode: Mode) {
        self.mode = Some(mode);
        self.fade = None;
        self.dirty = true;
        self.clip = None;
        self.ended = false;
        self.current = None;
        if let Some(overlay) = &mut self.overlay {
            overlay.reset();
        }
        if mode == Mode::Play && !animator.autoplay {
            return;
        }
        let previewed = self
            .preview_clip
            .filter(|&clip| mode == Mode::Preview && clip < resolved.clips.len());
        let clip = if previewed.is_some() {
            previewed
        } else if animator.clip.is_empty() {
            (!resolved.clips.is_empty()).then_some(0)
        } else {
            resolved
                .clips
                .iter()
                .position(|(name, _)| **name == *animator.clip)
        };
        if let Some(clip) = clip {
            let (name, duration) = &resolved.clips[clip];
            let initial = if mode == Mode::Play {
                animator.start_time
            } else {
                0.0
            };
            self.clip = Some(clip);
            self.current = Some(AnimationPlayback {
                name: name.to_string(),
                time: advance(initial, 0.0, animator.speed, *duration, animator.looping).0,
                speed: animator.speed,
                looping: animator.looping,
            });
        } else if !animator.clip.is_empty() {
            tracing::warn!(clip = %animator.clip, "using bind pose for an unknown default clip");
        }
    }

    fn sample(
        &mut self,
        assets: &AssetServer,
        (handle, model): (Handle<GltfModel>, &GltfModel),
        animator: &Animator,
        (mode, dt): (Mode, f32),
        pose: &mut RenderSkinPose,
        events: &mut Vec<AnimationEvent>,
    ) {
        // Move the metadata out temporarily so reset_mode can mutate the
        // player without cloning clip names or touching its allocation.
        let Some(resolved) = self.resolved.take() else {
            return;
        };
        if self.mode != Some(mode) {
            self.reset_mode(animator, &resolved, mode);
        }
        let held = match self.preview {
            AnimationPreview::Held(time) if mode == Mode::Preview => Some(time),
            _ => None,
        };
        if let (Some(time), Some(clip), Some(current)) = (held, self.clip, &mut self.current) {
            current.time = time.min(resolved.clips[clip].1);
        }
        let dt = if mode == Mode::Edit || held.is_some() {
            0.0
        } else {
            dt
        };
        let overlay = self.overlay.as_mut().filter(|overlay| overlay.is_active());
        if self.dirty || (dt > 0.0 && (self.current.is_some() || overlay.is_some())) {
            let time = if let (Some(clip), Some(current)) = (self.clip, &mut self.current) {
                let (name, duration) = &resolved.clips[clip];
                let markers = assets.clip_markers(handle, clip);
                play(current, &mut self.ended, dt, *duration, markers, |marker| {
                    if mode == Mode::Play {
                        events.push(AnimationEvent::new(name, marker));
                    }
                });
                current.time
            } else {
                0.0
            };
            model.sample_locals(
                self.clip.map(|clip| &model.clips()[clip]),
                time,
                &mut self.locals,
            );
            if let Some(fade) = &mut self.fade {
                fade.time = (fade.time + dt).min(fade.duration);
                if let Some(from) = &mut fade.from {
                    from.time = advance(
                        from.time,
                        dt,
                        from.speed,
                        resolved.clips[from.clip].1,
                        from.looping,
                    )
                    .0;
                    model.sample_locals(
                        Some(&model.clips()[from.clip]),
                        from.time,
                        &mut self.source,
                    );
                }
                let alpha = fade.time / fade.duration;
                for (pose, &from) in self.locals.iter_mut().zip(&self.source) {
                    *pose = from.blend(*pose, alpha);
                }
                if alpha >= 1.0 {
                    self.fade = None;
                }
            }
            let locals = if let Some(overlay) = overlay {
                let clip = overlay.clip();
                let markers = assets.clip_markers(handle, clip);
                overlay.pose(model, &self.locals, dt, markers, |marker| {
                    events.push(AnimationEvent::new(&resolved.clips[clip].0, marker));
                })
            } else {
                &self.locals
            };
            model.global_transforms(locals, &mut self.globals);
            let skin = &model.skins()[animator.skin];
            self.write_skin(skin, resolved.inverse_mesh_bind, pose);
            self.dirty = false;
        }
        self.resolved = Some(resolved);
    }

    fn write_skin(&self, skin: &SkinData, inverse_mesh_bind: Mat4, pose: &mut RenderSkinPose) {
        pose.palette.clear();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for joint in skin.joints() {
            let matrix = inverse_mesh_bind * self.globals[joint.node];
            pose.palette.push(matrix * joint.inverse_bind);
            if joint.has_influences {
                let center = matrix.w_axis.truncate();
                // The length of each affine row is that axis's projected
                // unit-sphere radius; supports scale, shear and reflections.
                let half = Vec3::new(
                    matrix.row(0).truncate().length(),
                    matrix.row(1).truncate().length(),
                    matrix.row(2).truncate().length(),
                ) * joint.radius;
                min = min.min(center - half);
                max = max.max(center + half);
            }
        }
        // All weighted points are convex combinations of points bounded by
        // these spheres, hence also lie inside their enclosing AABB.
        pose.local_bounds = Aabb::new(min, max);
    }

    fn request(
        &mut self,
        entity: Entity,
        animator: &Animator,
        name: &str,
        fade: f32,
        speed: Option<f32>,
        looping: Option<bool>,
    ) -> Result<(), SceneError> {
        let resolved = self
            .resolved
            .as_ref()
            .ok_or(SceneError::MissingAnimator(entity))?;
        let index = resolved.clip(name)?;
        let speed = speed.unwrap_or(animator.speed);
        let looping = looping.unwrap_or(animator.looping);
        if let Some(current) = &mut self.current
            && self.clip == Some(index)
        {
            // Repeated requests from a frame-driven state machine should not
            // continuously rewind the clip or reinitialize its crossfade.
            current.speed = speed;
            current.looping = looping;
            return Ok(());
        }
        self.fade = if fade > 0.0 {
            let from = if self.fade.is_none() && !self.dirty {
                self.clip
                    .zip(self.current.as_ref())
                    .map(|(clip, state)| Cursor {
                        clip,
                        time: state.time,
                        speed: state.speed,
                        looping: state.looping,
                    })
            } else {
                None
            };
            if from.is_none() {
                // An interrupted crossfade begins at the pose last displayed,
                // not at the nominal old target clip, avoiding a discontinuity.
                self.source.copy_from_slice(&self.locals);
            }
            Some(Fade {
                from,
                time: 0.0,
                duration: fade,
            })
        } else {
            None
        };
        self.clip = Some(index);
        self.ended = false;
        self.current = Some(AnimationPlayback {
            name: resolved.clips[index].0.to_string(),
            time: 0.0,
            speed,
            looping,
        });
        self.dirty = true;
        Ok(())
    }

    fn request_overlay(
        &mut self,
        (entity, uuid): (Entity, Uuid),
        name: &str,
        options: &AnimationOverlay<'_>,
    ) -> Result<(), SceneError> {
        let resolved = self
            .resolved
            .as_ref()
            .ok_or(SceneError::MissingAnimator(entity))?;
        let clip = resolved.clip(name)?;
        let root = options
            .bone
            .map(|name| {
                resolved
                    .bones
                    .iter()
                    .find(|(bone, _)| bone == name)
                    .map(|(_, node)| *node)
                    .ok_or_else(|| SceneError::UnknownAnimationBone {
                        owner: uuid,
                        bone: name.to_owned(),
                    })
            })
            .transpose()?;
        let nodes = self.locals.len();
        let playback = AnimationPlayback {
            name: name.to_owned(),
            time: 0.0,
            speed: options.speed,
            looping: options.looping,
        };
        self.overlay
            .get_or_insert_with(|| Box::new(Overlay::new(nodes)))
            .start(clip, playback, root, (options.fade_in, options.fade_out));
        self.dirty = true;
        Ok(())
    }

    fn bone(&self, name: &str) -> Option<Mat4> {
        let binding = self.resolved.as_ref()?;
        let (_, node) = binding.bones.iter().find(|(bone, _)| bone == name)?;
        Some(binding.inverse_mesh_bind * self.globals[*node])
    }
}

/// The time after a step and how many times it crossed the loop border.
fn advance(time: f32, delta: f32, speed: f32, duration: f32, looping: bool) -> (f32, u64) {
    let next = f64::from(time) + f64::from(delta) * f64::from(speed);
    let duration = f64::from(duration);
    if looping && duration > 0.0 {
        let laps = (next / duration).floor();
        let time = (next - laps * duration).clamp(0.0, duration);
        (time as f32, laps.abs() as u64)
    } else {
        (next.clamp(0.0, duration) as f32, 0)
    }
}

fn at_end(time: f32, speed: f32, duration: f32, looping: bool) -> bool {
    !looping
        && if speed >= 0.0 {
            time >= duration
        } else {
            time <= 0.0
        }
}

/// Moves playback by `dt` and reports what it passed: each marker once per
/// pass at any frame rate, in the order of travel, then `None` for the end of
/// a clip that does not loop. A step includes the moment it starts from and
/// leaves the one it stops at to the next step.
fn play(
    playback: &mut AnimationPlayback,
    ended: &mut bool,
    dt: f32,
    duration: f32,
    markers: &[ClipMarker],
    mut passed: impl FnMut(Option<&ClipMarker>),
) {
    let speed = playback.speed;
    if dt <= 0.0 || speed == 0.0 {
        return;
    }
    let looping = playback.looping;
    let at_end = |time: f32| at_end(time, speed, duration, looping);
    let start = playback.time;
    if !at_end(start) {
        *ended = false;
    } else if *ended {
        return;
    }
    let (time, laps) = advance(start, dt, speed, duration, looping);
    playback.time = time;
    let finished = at_end(time);
    let laps = laps.min(MAX_LAPS);
    for lap in 0..=laps {
        let whole = lap < laps || finished;
        if speed > 0.0 {
            let from = if lap == 0 { start } else { 0.0 };
            for marker in markers {
                if marker.time >= from && (whole || marker.time < time) {
                    passed(Some(marker));
                }
            }
        } else {
            let from = if lap == 0 { start } else { duration };
            for marker in markers.iter().rev() {
                if marker.time <= from && (whole || marker.time > time) {
                    passed(Some(marker));
                }
            }
        }
    }
    if finished {
        *ended = true;
        passed(None);
    }
}

impl Scene {
    pub fn set_animator(&mut self, entity: Entity, animator: Animator) -> Result<(), SceneError> {
        finite(animator.speed, "speed must be finite")?;
        nonnegative(
            animator.start_time,
            "start time must be finite and nonnegative",
        )?;
        self.check_entity(entity)?;
        self.world
            .insert(
                entity,
                (animator, Player::default(), RenderSkinPose::default()),
            )
            .expect("the validated animator entity is alive");
        Ok(())
    }

    pub fn remove_animator(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        if self.component::<Animator>(entity).is_some() {
            self.world
                .remove::<(Animator, Player, RenderSkinPose)>(entity)
                .expect("an animator always owns its runtime columns");
        }
        Ok(())
    }

    pub fn update_animation_poses(&mut self, assets: &AssetServer, delta_seconds: f32, play: bool) {
        let dt = if delta_seconds.is_finite() {
            delta_seconds.max(0.0)
        } else {
            0.0
        };
        self.animation.followers.clear();
        self.animation.events.clear();
        {
            let mut query = self.world.query::<(
                Entity,
                &Animator,
                &mut Player,
                &mut RenderSkinPose,
                Option<&Parent>,
            )>();
            for (entity, animator, player, pose, parent) in &mut query {
                if let Some(owner) = self.follows_parent(animator, parent.map(|parent| parent.0)) {
                    self.animation.followers.push((entity, owner));
                    continue;
                }
                let Some(model) = animator
                    .model
                    .and_then(|handle| Some((handle, assets.gltf_model(handle)?)))
                else {
                    pose.palette.clear();
                    pose.local_bounds = None;
                    continue;
                };
                if !player.attempted {
                    player.attempted = true;
                    if player.resolve(model.1, animator).is_none() {
                        tracing::warn!(
                            ?entity,
                            skin = animator.skin,
                            node = animator.node,
                            "invalid animation skin binding"
                        );
                    }
                }
                let mode = if play {
                    Mode::Play
                } else if player.preview != AnimationPreview::Off {
                    Mode::Preview
                } else {
                    Mode::Edit
                };
                let events = &mut self.animation.events;
                let first = events.len();
                player.sample(assets, model, animator, (mode, dt), pose, events);
                if events.len() > first
                    && let Some(uuid) = self.uuid(entity)
                {
                    for (order, event) in self.animation.events[first..].iter_mut().enumerate() {
                        event.entity = uuid;
                        event.order = order;
                    }
                }
            }
        }
        // Rows follow the component storage; scripts get a stable order.
        self.animation
            .events
            .sort_unstable_by_key(|event| (event.entity, event.order));
        for &(entity, owner) in &self.animation.followers {
            let [Ok(destination), Ok(source)] = self
                .world
                .query_disjoint_mut::<&mut RenderSkinPose, 2>([entity, owner])
            else {
                continue;
            };
            destination.palette.clone_from(&source.palette);
            destination.local_bounds = source.local_bounds;
        }
    }

    /// Markers and clip ends passed by the last animation update. The caller
    /// may take the buffer to deliver them and give it back afterwards.
    pub fn animation_events_mut(&mut self) -> &mut Vec<AnimationEvent> {
        &mut self.animation.events
    }

    pub fn has_animation_events(&self) -> bool {
        !self.animation.events.is_empty()
    }

    fn follows_parent(&self, animator: &Animator, parent: Option<Entity>) -> Option<Entity> {
        let parent = parent.filter(|_| animator.follow_parent)?;
        let other = self.component::<Animator>(parent)?;
        (!other.follow_parent
            && animator.model == other.model
            && animator.skin == other.skin
            && animator.node == other.node)
            .then_some(parent)
    }

    fn animator_owner(&self, entity: Entity) -> Entity {
        self.component::<Animator>(entity)
            .and_then(|animator| self.follows_parent(&animator, self.parent(entity)))
            .unwrap_or(entity)
    }

    pub fn play_animation(
        &mut self,
        entity: Entity,
        name: &str,
        fade: f32,
        speed: Option<f32>,
        looping: Option<bool>,
    ) -> Result<(), SceneError> {
        nonnegative(fade, "fade must be finite and nonnegative")?;
        if let Some(speed) = speed {
            finite(speed, "speed must be finite")?;
        }
        let entity = self.animator_owner(entity);
        let (animator, player) = self
            .world
            .query_one_mut::<(&Animator, &mut Player)>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        player.request(entity, animator, name, fade, speed, looping)
    }

    pub fn animation(&self, entity: Entity) -> Option<Ref<'_, AnimationPlayback>> {
        let player = self.component::<Player>(self.animator_owner(entity))?;
        player.current.as_ref()?;
        Some(Ref::map(player, |p| {
            p.current
                .as_ref()
                .expect("playback exists in the borrowed player")
        }))
    }

    /// Seek the current clip. No marker is passed on the way, and a clip put
    /// at its very end does not announce it.
    pub fn set_animation_time(&mut self, entity: Entity, seconds: f32) -> Result<(), SceneError> {
        nonnegative(seconds, "time must be finite and nonnegative")?;
        let entity = self.animator_owner(entity);
        let mut player = self
            .world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        let player = &mut *player;
        let (Some(resolved), Some(clip), Some(current)) =
            (&player.resolved, player.clip, &mut player.current)
        else {
            return Err(SceneError::InvalidAnimation("no clip is playing"));
        };
        let duration = resolved.clips[clip].1;
        let (speed, looping) = (current.speed, current.looping);
        current.time = advance(seconds, 0.0, speed, duration, looping).0;
        player.ended = at_end(current.time, speed, duration, looping);
        player.dirty = true;
        Ok(())
    }

    /// Play a clip over the current one, from its start on every call.
    pub fn play_overlay(
        &mut self,
        entity: Entity,
        name: &str,
        options: &AnimationOverlay<'_>,
    ) -> Result<(), SceneError> {
        nonnegative(options.fade_in, "fade_in must be finite and nonnegative")?;
        nonnegative(options.fade_out, "fade_out must be finite and nonnegative")?;
        finite(options.speed, "speed must be finite")?;
        let entity = self.animator_owner(entity);
        let uuid = self.uuid(entity).ok_or(SceneError::NoSuchEntity(entity))?;
        self.world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?
            .request_overlay((entity, uuid), name, options)
    }

    /// Give way to the current clip over `fade` seconds, or over the overlay's
    /// own `fade_out`. Without an overlay there is nothing to stop.
    pub fn stop_overlay(&mut self, entity: Entity, fade: Option<f32>) -> Result<(), SceneError> {
        if let Some(fade) = fade {
            nonnegative(fade, "fade must be finite and nonnegative")?;
        }
        let entity = self.animator_owner(entity);
        let mut player = self
            .world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        let player = &mut *player;
        if let Some(overlay) = &mut player.overlay {
            overlay.stop(fade);
            player.dirty = true;
        }
        Ok(())
    }

    /// The overlay in charge. One that ended or was stopped is already gone,
    /// even while its pose still fades out.
    pub fn animation_overlay(&self, entity: Entity) -> Option<Ref<'_, AnimationPlayback>> {
        let player = self.component::<Player>(self.animator_owner(entity))?;
        player.overlay.as_ref()?.playback()?;
        Some(Ref::map(player, |player| {
            player
                .overlay
                .as_ref()
                .and_then(|overlay| overlay.playback())
                .expect("playback exists in the borrowed overlay")
        }))
    }

    pub fn set_animation_speed(&mut self, entity: Entity, speed: f32) -> Result<(), SceneError> {
        finite(speed, "speed must be finite")?;
        let entity = self.animator_owner(entity);
        let mut player = self
            .world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        let current = player
            .current
            .as_mut()
            .ok_or(SceneError::InvalidAnimation("no clip is playing"))?;
        current.speed = speed;
        Ok(())
    }

    pub fn set_animation_preview(
        &mut self,
        entity: Entity,
        preview: AnimationPreview,
    ) -> Result<(), SceneError> {
        if let AnimationPreview::Held(time) = preview {
            nonnegative(time, "time must be finite and nonnegative")?;
        }
        let entity = self.animator_owner(entity);
        let mut player = self
            .world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        player.preview = preview;
        player.dirty = true;
        Ok(())
    }

    /// Preview this clip of the model, or the default one, from its start.
    pub fn set_animation_preview_clip(
        &mut self,
        entity: Entity,
        clip: Option<usize>,
    ) -> Result<(), SceneError> {
        let entity = self.animator_owner(entity);
        let mut player = self
            .world
            .get::<&mut Player>(entity)
            .map_err(|_| SceneError::MissingAnimator(entity))?;
        player.preview_clip = clip;
        if player.mode == Some(Mode::Preview) {
            player.mode = None;
        }
        Ok(())
    }

    pub fn animation_preview_clip(&self, entity: Entity) -> Option<usize> {
        self.component::<Player>(self.animator_owner(entity))?
            .preview_clip
    }

    pub fn animation_preview(&self, entity: Entity) -> AnimationPreview {
        self.component::<Player>(self.animator_owner(entity))
            .map_or_else(Default::default, |player| player.preview)
    }

    pub fn render_skin_pose(&self, entity: Entity) -> Option<Ref<'_, RenderSkinPose>> {
        self.component(entity)
    }

    pub fn set_bone_attachment(
        &mut self,
        entity: Entity,
        attachment: BoneAttachment,
    ) -> Result<(), SceneError> {
        let offset = attachment.offset;
        if !offset.position.is_finite()
            || !offset.rotation.is_normalized()
            || !offset.scale.is_finite()
        {
            return Err(SceneError::InvalidAnimation(
                "invalid bone attachment offset",
            ));
        }
        self.check_entity(entity)?;
        if let Some(owner) = self.entity_by_uuid(attachment.owner)
            && self.bone_attachment_depends_on(owner, entity)
        {
            return Err(SceneError::BoneAttachmentCycle);
        }
        self.set_component(entity, attachment)
    }

    pub fn has_animation_bone(&self, entity: Entity, bone: &str) -> bool {
        self.component::<Player>(self.animator_owner(entity))
            .is_some_and(|player| player.bone(bone).is_some())
    }

    pub fn attach_to_bone(
        &mut self,
        entity: Entity,
        owner: Uuid,
        bone: &str,
    ) -> Result<(), SceneError> {
        let found = self
            .entity_by_uuid(owner)
            .and_then(|entity| self.component::<Player>(self.animator_owner(entity)))
            .is_some_and(|player| player.bone(bone).is_some());
        if !found {
            return Err(SceneError::UnknownAnimationBone {
                owner,
                bone: bone.to_owned(),
            });
        }
        self.set_bone_attachment(
            entity,
            BoneAttachment {
                owner,
                bone: bone.to_owned(),
                ..BoneAttachment::default()
            },
        )
    }

    pub(crate) fn remap_bone_attachments(&mut self, mapping: &BTreeMap<Uuid, Uuid>) {
        for attachment in self.world.query_mut::<&mut BoneAttachment>() {
            if let Some(&owner) = mapping.get(&attachment.owner) {
                attachment.owner = owner;
            }
        }
    }

    pub fn detach_from_bone(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.remove_component::<BoneAttachment>(entity)
    }

    fn bone_attachment_depends_on(&self, owner: Entity, dependent: Entity) -> bool {
        // Mutations may allocate, but evaluating existing attachments does
        // not. Follow both hierarchy and authored attachment links for cycles.
        let mut stack = vec![owner];
        let mut seen = HashSet::new();
        while let Some(entity) = stack.pop() {
            if entity == dependent {
                return true;
            }
            if seen.insert(entity) {
                stack.extend(self.parent(entity));
                stack.extend(
                    self.component::<BoneAttachment>(entity)
                        .and_then(|link| self.entity_by_uuid(link.owner)),
                );
            }
        }
        false
    }

    pub(super) fn restore_bone_attachments(&mut self) {
        while let Some((entity, base)) = self.animation.applied.pop() {
            if self.world.contains(entity) {
                self.propagate_render_branch(entity, base);
            }
        }
    }

    /// Call after normal render interpolation. The owner uses its current
    /// interpolated visual pose, not physics state or the preceding frame.
    pub fn apply_bone_attachments(&mut self) {
        self.restore_bone_attachments();
        self.animation.attachments.clear();
        self.animation.attachment_rows.clear();
        {
            let mut query = self
                .world
                .query::<(Entity, &BoneAttachment, &RenderGlobalTransform)>();
            for (entity, attachment, base) in &mut query {
                let Some(owner) = self.entity_by_uuid(attachment.owner) else {
                    continue;
                };
                let Some(bone) = self
                    .component::<Player>(self.animator_owner(owner))
                    .and_then(|player| player.bone(&attachment.bone))
                else {
                    continue;
                };
                self.animation
                    .attachment_rows
                    .insert(entity, self.animation.attachments.len());
                self.animation.attachments.push(PendingAttachment {
                    entity,
                    owner,
                    bone: bone * attachment.offset.matrix(),
                    base: base.0,
                    applied: false,
                });
            }
        }
        let count = self.animation.attachments.len();
        let mut remaining = count;
        while remaining != 0 {
            let before = remaining;
            for row in 0..count {
                let PendingAttachment {
                    entity,
                    owner,
                    bone,
                    base,
                    applied,
                } = self.animation.attachments[row];
                if applied
                    || self.has_unapplied_attachment(self.parent(entity))
                    || self.has_unapplied_attachment(Some(owner))
                {
                    continue;
                }
                let owner_pose = self
                    .component::<RenderGlobalTransform>(owner)
                    .expect("an attachment owner is a live entity")
                    .0;
                self.propagate_render_branch(entity, owner_pose * bone);
                self.animation.applied.push((entity, base));
                self.animation.attachments[row].applied = true;
                remaining -= 1;
            }
            if remaining == before {
                // A hierarchy edit can invalidate a previously valid authored
                // link. Keep its normal render transform rather than looping.
                break;
            }
        }
    }

    fn has_unapplied_attachment(&self, mut ancestor: Option<Entity>) -> bool {
        while let Some(entity) = ancestor {
            if self
                .animation
                .attachment_rows
                .get(&entity)
                .is_some_and(|&row| !self.animation.attachments[row].applied)
            {
                return true;
            }
            ancestor = self.parent(entity);
        }
        false
    }
}

fn finite(value: f32, error: &'static str) -> Result<(), SceneError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(SceneError::InvalidAnimation(error))
    }
}

fn nonnegative(value: f32, error: &'static str) -> Result<(), SceneError> {
    finite(value, error)?;
    if value >= 0.0 {
        Ok(())
    } else {
        Err(SceneError::InvalidAnimation(error))
    }
}
