//! Runtime state for authored residents. Fixed steps steer their capsules along
//! routes over the map of the scene.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use engine_gameplay::{NavigationError, ResidentSave, Schedule, Waypoints};
use engine_navigation::Guide;
use engine_physics::PhysicsWorld;
use engine_scene::{Animator, Entity, Resident, Scene, Transform, Uuid};
use glam::{Quat, Vec2, Vec3};
use mlua::UserDataMethods;

use crate::{
    Navigation,
    api::{EntityHandle, read_context, with_context},
};

const FADE: f32 = 0.2;
const STUCK_SECONDS: f32 = 3.0;
const SCHEDULE_POLL: Duration = Duration::from_millis(250);
const TURN_RADIANS_PER_SECOND: f32 = 240.0_f32.to_radians();
/// Somebody this far aside is passed on the other side, in meters.
const ON_RIGHT: f32 = 0.1;
/// So much less room on one side is a wall and not the coarseness of the map.
const LESS_ROOM: f32 = 0.15;

pub struct ResidentSystem {
    waypoints: Waypoints,
    assets_root: PathBuf,
    schedules: HashMap<String, CachedSchedule>,
    states: HashMap<Uuid, Progress>,
    warned_goals: HashMap<Uuid, HashSet<String>>,
    actors: Vec<(Uuid, Entity)>,
    peers: Vec<Peer>,
    ancestors: Vec<Entity>,
    arrivals: Vec<Arrival>,
    catch_up: bool,
    watch_files: bool,
}

impl Default for ResidentSystem {
    fn default() -> Self {
        Self {
            waypoints: Waypoints::default(),
            assets_root: PathBuf::new(),
            schedules: HashMap::new(),
            states: HashMap::new(),
            warned_goals: HashMap::new(),
            actors: Vec::new(),
            peers: Vec::new(),
            ancestors: Vec::new(),
            arrivals: Vec::new(),
            catch_up: false,
            watch_files: true,
        }
    }
}

#[derive(PartialEq, Eq)]
enum ScheduleSource {
    Unreadable,
    Contents { hash: u64, points_revision: u64 },
}

struct CachedSchedule {
    last_good: Option<Schedule>,
    observed: Option<ScheduleSource>,
    poll_at: Instant,
}

impl CachedSchedule {
    fn new(now: Instant) -> Self {
        Self {
            last_good: None,
            observed: None,
            poll_at: now,
        }
    }

    fn refresh(&mut self, root: &Path, path: &str, waypoints: &Waypoints, now: Instant) {
        if now < self.poll_at {
            return;
        }
        self.poll_at = now + SCHEDULE_POLL;
        let source = Schedule::read_source(root, path);
        let observed = match &source {
            Ok(source) => {
                let mut hasher = DefaultHasher::new();
                source.hash(&mut hasher);
                ScheduleSource::Contents {
                    hash: hasher.finish(),
                    points_revision: waypoints.revision(),
                }
            }
            Err(_) => ScheduleSource::Unreadable,
        };
        if self.observed.as_ref() == Some(&observed) {
            return;
        }
        self.observed = Some(observed);
        let loaded = source.and_then(|source| {
            let schedule = Schedule::from_ron(&source)?;
            if let Some(entry) = schedule
                .entries()
                .iter()
                .find(|entry| waypoints.position(&entry.point).is_none())
            {
                // The scene of an older slot may lack a point added since then:
                // the resident stays put for that entry and keeps the others.
                if self.last_good.is_none() {
                    tracing::warn!(
                        schedule = %path, point = %entry.point,
                        "Resident schedule names an unknown waypoint"
                    );
                    return Ok(schedule);
                }
                return Err(NavigationError::Invalid(format!(
                    "unknown waypoint {:?}",
                    entry.point
                )));
            }
            Ok(schedule)
        });
        match loaded {
            Ok(schedule) => self.last_good = Some(schedule),
            Err(error) => tracing::warn!(
                schedule = %path, %error, retained = self.last_good.is_some(),
                "Cannot read resident schedule; keeping last valid version if available"
            ),
        }
    }
}

struct Progress {
    saved: ResidentSave,
    activity: Option<String>,
    guide: Guide,
    schedule_path: String,
    animation: Option<Entity>,
    walking: bool,
    position: Vec2,
    no_progress: f32,
    /// Who is being passed, and on which side.
    passing: Option<(Entity, f32)>,
    waiting: bool,
    retrying: bool,
    warn_clip: bool,
}

impl Progress {
    fn new(saved: ResidentSave) -> Self {
        Self {
            saved,
            activity: None,
            guide: Guide::default(),
            schedule_path: String::new(),
            animation: None,
            walking: false,
            position: Vec2::ZERO,
            no_progress: 0.0,
            passing: None,
            waiting: false,
            retrying: false,
            warn_clip: false,
        }
    }

    fn set_goal(&mut self, goal: &str, position: Vec2) {
        self.saved.point = Some(goal.to_owned());
        self.saved.arrived = false;
        self.replan(position);
    }

    fn replan(&mut self, position: Vec2) {
        self.guide.reset();
        self.position = position;
        self.no_progress = 0.0;
        self.passing = None;
    }
}

#[derive(Clone, Copy)]
struct Peer {
    entity: Entity,
    uuid: Uuid,
    position: Vec2,
    radius: f32,
}

pub(crate) struct Arrival {
    pub(crate) uuid: Uuid,
    pub(crate) point: String,
    pub(crate) activity: Option<String>,
}

pub struct ResidentView<'a> {
    pub point: Option<&'a str>,
    pub activity: Option<&'a str>,
    pub moving: bool,
    pub scheduled: bool,
}

impl ResidentSystem {
    pub fn view(&self, uuid: Uuid) -> Option<ResidentView<'_>> {
        let state = self.states.get(&uuid)?;
        Some(ResidentView {
            point: state.saved.point.as_deref(),
            activity: state.activity.as_deref(),
            moving: state.walking,
            scheduled: state.saved.scheduled,
        })
    }

    pub fn snapshot(&self, scene: &Scene) -> BTreeMap<Uuid, ResidentSave> {
        self.states
            .iter()
            .filter(|&(&uuid, _)| {
                scene
                    .entity_by_uuid(uuid)
                    .is_some_and(|entity| scene.component::<Resident>(entity).is_some())
            })
            .map(|(&uuid, state)| (uuid, state.saved.clone()))
            .collect()
    }

    pub fn restore(&mut self, states: BTreeMap<Uuid, ResidentSave>) {
        self.states = states
            .into_iter()
            .map(|(uuid, state)| (uuid, Progress::new(state)))
            .collect();
        self.catch_up = true;
    }

    pub fn pending_arrivals(&self) -> bool {
        !self.arrivals.is_empty()
    }

    pub(crate) fn take_arrivals(&mut self) -> Vec<Arrival> {
        std::mem::take(&mut self.arrivals)
    }

    pub(crate) fn return_arrivals(&mut self, arrivals: Vec<Arrival>) {
        self.arrivals = arrivals;
    }

    /// Without watching, a schedule is read until it is valid, then kept.
    pub fn set_watch_files(&mut self, watch: bool) {
        self.watch_files = watch;
    }

    /// Cache this scene's waypoints and schedules before running scripts, so a
    /// synchronous go_to request in on_start already knows them.
    pub fn refresh(&mut self, scene: &Scene, root: &Path) {
        self.refresh_at(scene, root, Instant::now());
    }

    fn refresh_at(&mut self, scene: &Scene, root: &Path, now: Instant) {
        self.actors.clear();
        if !scene.has_residents() {
            self.states.clear();
            return;
        }
        if self.assets_root != root {
            self.assets_root = root.to_owned();
            self.schedules.clear();
        }
        self.waypoints.refresh(scene);
        scene.visit_residents(|entity, uuid, config| {
            if scene
                .component::<engine_scene::CharacterController>(entity)
                .is_none()
                || scene.parent(entity).is_some()
            {
                return;
            }
            self.actors.push((uuid, entity));
            if let Some(schedule) = self.schedules.get_mut(&config.schedule) {
                if self.watch_files || schedule.last_good.is_none() {
                    schedule.refresh(root, &config.schedule, &self.waypoints, now);
                }
            } else {
                let mut schedule = CachedSchedule::new(now);
                schedule.refresh(root, &config.schedule, &self.waypoints, now);
                self.schedules.insert(config.schedule.clone(), schedule);
            }
            self.states
                .entry(uuid)
                .or_insert_with(|| Progress::new(ResidentSave::default()));
        });
        self.actors.sort_unstable_by_key(|&(uuid, _)| uuid);
        self.states.retain(|uuid, _| {
            self.actors
                .binary_search_by_key(uuid, |item| item.0)
                .is_ok()
        });
    }

    /// Select only the final entry after a jump in time. Ordinary fixed ticks
    /// take the same selection path but let residents walk, not teleport.
    pub fn select_schedules(
        &mut self,
        scene: &mut Scene,
        physics: &mut PhysicsWorld,
        hour: u8,
        minute: u8,
        advanced: bool,
    ) {
        let snap = advanced | std::mem::take(&mut self.catch_up);
        for &(uuid, entity) in &self.actors {
            let Some(state) = self.states.get_mut(&uuid) else {
                continue;
            };
            let Some(config) = scene.component::<Resident>(entity) else {
                continue;
            };
            let Some(&pose) = scene.component::<Transform>(entity).as_deref() else {
                continue;
            };
            let schedule_changed =
                !state.schedule_path.is_empty() && state.schedule_path != config.schedule;
            if state.schedule_path != config.schedule {
                state.schedule_path.clone_from(&config.schedule);
            }
            if state.saved.scheduled {
                let Some(schedule) = self
                    .schedules
                    .get(&config.schedule)
                    .and_then(|cached| cached.last_good.as_ref())
                else {
                    continue;
                };
                let (index, entry) = schedule.active(hour, minute);
                let target_changed = state.saved.point.as_deref() != Some(entry.point.as_str());
                let activity_changed = state
                    .activity
                    .as_deref()
                    .is_some_and(|activity| activity != entry.activity);
                let changed = schedule_changed
                    || state.saved.entry != Some(index)
                    || target_changed
                    || activity_changed;
                if state.activity.as_deref() != Some(entry.activity.as_str()) {
                    state.activity = Some(entry.activity.clone());
                }
                if changed {
                    state.saved.entry = Some(index);
                    state.waiting = false;
                    state.retrying = false;
                    if snap && let Some(point) = self.waypoints.position(&entry.point) {
                        let height = scene
                            .component::<engine_scene::CharacterController>(entity)
                            .map_or(0.0, |capsule| capsule.height * 0.5 + 0.01);
                        drop(config);
                        let transform = Transform {
                            position: point + Vec3::Y * height,
                            ..pose
                        };
                        if scene.set_transform(entity, transform).is_ok() {
                            let _ = scene.mark_physics_teleport(entity);
                            physics.set_character_move_velocity(entity, Vec2::ZERO);
                            state.saved.point = Some(entry.point.clone());
                            state.animation = find_animator(scene, entity, &mut self.ancestors);
                            arrive(state, scene, entity, uuid, &mut self.arrivals);
                        }
                        continue;
                    }
                    if target_changed || schedule_changed {
                        state.set_goal(&entry.point, xz(pose.position));
                    } else if state.saved.arrived {
                        drop(config);
                        state.animation = find_animator(scene, entity, &mut self.ancestors);
                        arrive(state, scene, entity, uuid, &mut self.arrivals);
                    }
                }
            }
        }
    }

    pub fn steer(
        &mut self,
        scene: &mut Scene,
        physics: &mut PhysicsWorld,
        navigation: &mut Navigation,
        speaker: Option<Uuid>,
        dt: f32,
    ) {
        if self.actors.is_empty() {
            return;
        }
        let player = speaker
            .and_then(|_| scene.first_interactor())
            .and_then(|(entity, _, _)| scene.world_position_now(entity))
            .map(xz);
        self.peers.clear();
        scene.visit_character_controllers(|entity, capsule, has_parent| {
            if !has_parent
                && let Some(uuid) = scene.uuid(entity)
                && let Some(position) = scene.world_position_now(entity)
            {
                self.peers.push(Peer {
                    entity,
                    uuid,
                    position: xz(position),
                    radius: capsule.radius,
                });
            }
        });
        self.peers.sort_unstable_by_key(|peer| peer.uuid);
        for &(uuid, entity) in &self.actors {
            let Some(state) = self.states.get_mut(&uuid) else {
                continue;
            };
            let Some(&pose) = scene.component::<Transform>(entity).as_deref() else {
                continue;
            };
            let Some(config) = scene.component::<Resident>(entity) else {
                continue;
            };
            let position = xz(pose.position);
            let talking = speaker == Some(uuid);
            let step = if talking {
                state.position = position;
                state.no_progress = 0.0;
                Step::Stand
            } else {
                next_step(
                    state,
                    &self.waypoints,
                    navigation,
                    scene,
                    entity,
                    config.arrival_radius,
                    dt,
                )
            };
            let reached = matches!(step, Step::Arrived);
            let direction = match step {
                Step::Walk(direction) => Some(direction),
                Step::Arrived | Step::Stand => None,
            };
            let walking = direction.is_some();
            if walking != state.walking && !reached {
                let clip = if walking {
                    config.walk_clip.clone()
                } else {
                    None
                };
                drop(config);
                set_walk(
                    state,
                    scene,
                    entity,
                    uuid,
                    walking,
                    clip.as_deref(),
                    &mut self.ancestors,
                );
            } else {
                drop(config);
            }

            let radius = scene
                .component::<engine_scene::CharacterController>(entity)
                .map_or(0.3, |capsule| capsule.radius);
            let speed = scene
                .component::<Resident>(entity)
                .map_or(0.0, |resident| resident.speed);
            let movement = direction.map_or(Vec2::ZERO, |forward| {
                let room = |at: Vec2| navigation.distance_to_room(scene, entity, at);
                avoid(
                    &self.peers,
                    entity,
                    position,
                    radius,
                    forward,
                    &mut state.passing,
                    room,
                ) * speed
            });
            physics.set_character_move_velocity(entity, movement);
            let facing = if talking {
                player.and_then(|player| (player - position).try_normalize())
            } else {
                movement.try_normalize()
            };
            if let Some(facing) = facing {
                let rotation = turn_towards(pose.rotation, facing, dt);
                if rotation != pose.rotation {
                    let _ = scene.set_transform(entity, Transform { rotation, ..pose });
                }
            }
            if reached {
                if state.animation.is_none() {
                    state.animation = find_animator(scene, entity, &mut self.ancestors);
                }
                arrive(state, scene, entity, uuid, &mut self.arrivals);
            }
        }
    }

    /// Return whether there is a way to the point.
    fn go_to(
        &mut self,
        navigation: &mut Navigation,
        scene: &Scene,
        uuid: Uuid,
        point: &str,
    ) -> bool {
        let Some(entity) = scene.entity_by_uuid(uuid) else {
            return false;
        };
        let Some(position) = scene.world_position_now(entity) else {
            return false;
        };
        let Some(state) = self.states.get_mut(&uuid) else {
            return false;
        };
        let unchanged = !state.saved.scheduled && state.saved.point.as_deref() == Some(point);
        state.saved.scheduled = false;
        state.saved.entry = None;
        state.activity = None;
        if !unchanged {
            state.waiting = false;
            state.retrying = false;
            state.set_goal(point, xz(position));
        }
        if state.saved.arrived
            || self
                .waypoints
                .position(point)
                .and_then(|goal| navigation.lead(&mut state.guide, scene, entity, goal))
                .is_some()
        {
            return true;
        }
        let reported = self.warned_goals.entry(uuid).or_default();
        if !reported.contains(point) {
            reported.insert(point.to_owned());
            tracing::warn!(entity = %uuid, %point, "Resident cannot reach requested waypoint");
        }
        false
    }

    fn follow_schedule(&mut self, uuid: Uuid) {
        if let Some(state) = self.states.get_mut(&uuid)
            && !state.saved.scheduled
        {
            state.saved = ResidentSave::default();
            state.guide.reset();
            state.waiting = false;
            state.retrying = false;
        }
    }
}

fn turn_towards(rotation: Quat, facing: Vec2, dt: f32) -> Quat {
    // Character and camera conventions use local -Z as forward. Advance the
    // shortest arc by at most one fixed step; render history interpolates it.
    let target = Quat::from_rotation_y((-facing.x).atan2(-facing.y));
    let angle = rotation.angle_between(target);
    let limit = TURN_RADIANS_PER_SECOND * dt;
    if angle <= limit {
        target
    } else {
        rotation.slerp(target, limit / angle).normalize()
    }
}

enum Step {
    Walk(Vec2),
    Arrived,
    Stand,
}

fn next_step(
    state: &mut Progress,
    waypoints: &Waypoints,
    navigation: &mut Navigation,
    scene: &Scene,
    entity: Entity,
    arrival_radius: f32,
    dt: f32,
) -> Step {
    if state.saved.arrived {
        return Step::Stand;
    }
    let goal = state.saved.point.as_deref();
    let (Some(goal), Some(position)) = (
        goal.and_then(|point| waypoints.position(point)),
        scene.world_position_now(entity).map(xz),
    ) else {
        return Step::Stand;
    };
    if state.waiting {
        state.no_progress += dt;
        if state.no_progress < STUCK_SECONDS {
            return Step::Stand;
        }
        state.waiting = false;
        state.retrying = false;
        state.replan(position);
    }
    let Some(heading) = navigation.lead(&mut state.guide, scene, entity, goal) else {
        return Step::Stand;
    };
    if heading.left <= arrival_radius {
        return Step::Arrived;
    }
    // Accumulate meaningful displacement, not tiny contact jitter.
    if state.position.distance_squared(position) > 0.05_f32.powi(2) {
        state.position = position;
        state.no_progress = 0.0;
        state.retrying = false;
    } else {
        state.no_progress += dt;
        if state.no_progress >= STUCK_SECONDS {
            state.replan(position);
            if state.retrying {
                state.waiting = true;
                return Step::Stand;
            }
            state.retrying = true;
        }
    }
    Step::Walk(heading.direction)
}

/// Turn a little to pass the others. `passing` remembers who is being passed and
/// on which side: 1 for the right, -1 for the left.
fn avoid(
    peers: &[Peer],
    entity: Entity,
    position: Vec2,
    radius: f32,
    forward: Vec2,
    passing: &mut Option<(Entity, f32)>,
    mut distance_to_room: impl FnMut(Vec2) -> f32,
) -> Vec2 {
    // Use the strongest threat, not a sum that can oscillate.
    let right = Vec2::new(-forward.y, forward.x);
    let mut steer: f32 = 0.0;
    let mut strongest = None;
    for peer in peers {
        if peer.entity == entity {
            continue;
        }
        let offset = peer.position - position;
        let ahead = offset.dot(forward);
        let lateral = offset.dot(right);
        let separation = radius + peer.radius + 0.15;
        if (0.0..1.45).contains(&ahead) && lateral.abs() < separation {
            let side = match *passing {
                Some((known, side)) if known == peer.entity => side,
                _ => {
                    // All walkers choose their own right, unless the other one
                    // is there: a head-on pair chooses opposite sides. A wall
                    // beside the other one changes the choice.
                    let side = if lateral > ON_RIGHT { -1.0 } else { 1.0 };
                    let beside = right * (separation * side);
                    if distance_to_room(peer.position + beside)
                        > distance_to_room(peer.position - beside) + LESS_ROOM
                    {
                        -side
                    } else {
                        side
                    }
                }
            };
            let proximity = (1.45 - ahead) / 1.45;
            let turn = (separation + lateral * side) * proximity * 3.0;
            if turn > steer.abs() {
                steer = turn * side;
                strongest = Some((peer.entity, side));
            }
        }
    }
    *passing = strongest;
    (forward + right * steer).normalize_or_zero()
}

fn xz(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

fn find_animator(scene: &Scene, root: Entity, stack: &mut Vec<Entity>) -> Option<Entity> {
    stack.clear();
    stack.push(root);
    while let Some(entity) = stack.pop() {
        if scene.component::<Animator>(entity).is_some() {
            return Some(entity);
        }
        if let Some(children) = scene.children(entity) {
            stack.extend(children.0.iter().rev().copied());
        }
    }
    None
}

fn play(
    scene: &mut Scene,
    animator: Entity,
    clip: Option<&str>,
) -> Result<(), engine_scene::SceneError> {
    if let Some(clip) = clip {
        return scene.play_animation(animator, clip, FADE, None, Some(true));
    }
    if let Some((clip, looping)) = scene
        .component::<Animator>(animator)
        .map(|authoring| (authoring.clip.clone(), authoring.looping))
        && !clip.is_empty()
    {
        scene.play_animation(animator, &clip, FADE, None, Some(looping))?;
    }
    Ok(())
}

fn set_walk(
    state: &mut Progress,
    scene: &mut Scene,
    entity: Entity,
    uuid: Uuid,
    walking: bool,
    clip: Option<&str>,
    stack: &mut Vec<Entity>,
) {
    state.walking = walking;
    if walking && clip.is_none() {
        return;
    }
    state.animation = find_animator(scene, entity, stack);
    if let Some(animator) = state.animation
        && let Err(error) = play(scene, animator, clip)
        && !std::mem::replace(&mut state.warn_clip, true)
    {
        tracing::warn!(entity = %uuid, %error, "Cannot play resident animation");
    }
}

fn arrive(
    state: &mut Progress,
    scene: &mut Scene,
    entity: Entity,
    uuid: Uuid,
    arrivals: &mut Vec<Arrival>,
) {
    state.guide.reset();
    state.waiting = false;
    state.walking = false;
    state.saved.arrived = true;
    if let Some(animator) = state.animation
        && let Err(error) = play(scene, animator, None)
        && !std::mem::replace(&mut state.warn_clip, true)
    {
        tracing::warn!(entity = %uuid, %error, "Cannot return to resident idle animation");
    }
    if let Some(point) = &state.saved.point
        && scene
            .component::<engine_scene::ScriptComponent>(entity)
            .is_some()
    {
        arrivals.push(Arrival {
            uuid,
            point: point.clone(),
            activity: state.activity.clone(),
        });
    }
}

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("go_to", |lua, handle, point: mlua::String| {
        let point = point.to_str()?;
        with_context(lua, |context| {
            Ok(context
                .residents
                .go_to(&mut context.navigation, &context.scene, handle.0, &point))
        })
    });
    methods.add_method("follow_schedule", |lua, handle, ()| {
        with_context(lua, |context| {
            context.residents.follow_schedule(handle.0);
            Ok(())
        })
    });
    methods.add_method("resident", |lua, handle, ()| {
        read_context(lua, |context| {
            let Some(view) = context.residents.view(handle.0) else {
                return Ok(None);
            };
            let info = lua.create_table_with_capacity(0, 4)?;
            info.raw_set("point", view.point)?;
            info.raw_set("activity", view.activity)?;
            info.raw_set("moving", view.moving)?;
            info.raw_set("scheduled", view.scheduled)?;
            Ok(Some(info))
        })
    });
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use engine_assets::AssetServer;
    use engine_core::logging::LogBuffer;
    use engine_scene::{CharacterController, ColliderComponent, ColliderShape, Waypoint};
    use std::fs;
    use tracing_subscriber::prelude::*;

    use super::*;

    fn point(scene: &mut Scene, name: &str, x: f32) -> Result<Entity> {
        let entity = scene.spawn()?;
        scene.set_waypoint(entity, Waypoint { name: name.into() })?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X * x,
                ..Default::default()
            },
        )?;
        Ok(entity)
    }

    #[test]
    fn a_route_is_kept_until_the_goal_changes_or_moves() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let schedule = "counter.schedule.ron";
        fs::write(
            temp.path().join(schedule),
            r#"(version:1, entries:[
                (at:"08:00",point:"east",activity:"morning"),
                (at:"09:00",point:"east",activity:"break"),
                (at:"10:00",point:"west",activity:"evening"),
            ])"#,
        )?;
        let assets = AssetServer::with_root(temp.path())?;
        let mut scene = Scene::new();
        point(&mut scene, "east", 5.0)?;
        let west = point(&mut scene, "west", 0.0)?;
        for (y, half_extents) in [
            (-0.5, Vec3::new(8.0, 0.5, 8.0)),
            (1.0, Vec3::new(0.2, 1.0, 2.0)),
        ] {
            let block = scene.spawn()?;
            scene.set_transform(
                block,
                Transform {
                    position: Vec3::new(2.5, y, 0.0),
                    ..Default::default()
                },
            )?;
            let shape = ColliderShape::Cuboid { half_extents };
            scene.set_collider(
                block,
                ColliderComponent {
                    shape,
                    ..Default::default()
                },
            )?;
        }
        let actor = scene.spawn()?;
        scene.set_transform(
            actor,
            Transform {
                position: Vec3::Y * 0.91,
                ..Default::default()
            },
        )?;
        scene.set_character_controller(actor, CharacterController::default())?;
        scene.set_resident(
            actor,
            Resident {
                schedule: schedule.into(),
                ..Default::default()
            },
        )?;
        let actor = scene.uuid(actor).context("resident UUID")?;
        let mut residents = ResidentSystem::default();
        let mut navigation = Navigation::default();
        navigation.enter(&scene, &assets);
        let mut physics = PhysicsWorld::new();
        let mut searches = |scene: &mut Scene, hour| -> Result<_> {
            residents.refresh(scene, temp.path());
            residents.select_schedules(scene, &mut physics, hour, 0, false);
            residents.steer(scene, &mut physics, &mut navigation, None, 0.01);
            let view = residents.view(actor).context("runtime resident")?;
            assert_eq!(view.moving, hour < 10 || navigation.explorations() > 1);
            Ok(navigation.explorations())
        };
        for hour in [8, 8, 9, 9] {
            assert_eq!(searches(&mut scene, hour)?, 1);
        }
        // The resident already stands there.
        assert_eq!(searches(&mut scene, 10)?, 1);
        scene.set_transform(
            west,
            Transform {
                position: Vec3::X * 4.0,
                ..Default::default()
            },
        )?;
        // An arrival is not taken back when the point moves away.
        assert_eq!(searches(&mut scene, 8)?, 2);
        assert_eq!(searches(&mut scene, 10)?, 3);
        Ok(())
    }

    #[test]
    fn shared_schedule_reloads_only_after_a_valid_edit_and_warns_once_per_failure() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let filename = "town.schedule.ron";
        let path = temp.path().join(filename);
        let write = |target, activity| {
            fs::write(
                &path,
                format!(
                    r#"(version:1, entries:[(at:"08:00",point:"{target}",activity:"{activity}")])"#
                ),
            )
        };
        write("east", "work")?;
        let mut scene = Scene::new();
        point(&mut scene, "east", 4.0)?;
        point(&mut scene, "west", -4.0)?;
        let mut actors = Vec::new();
        for _ in 0..2 {
            let actor = scene.spawn()?;
            scene.set_character_controller(actor, CharacterController::default())?;
            scene.set_resident(
                actor,
                Resident {
                    schedule: filename.into(),
                    ..Default::default()
                },
            )?;
            actors.push(scene.uuid(actor).context("resident UUID")?);
        }
        let mut residents = ResidentSystem::default();
        let mut physics = PhysicsWorld::new();
        let now = Instant::now();
        let logs = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || -> Result<()> {
            let mut check = |poll, point, activity| -> Result<()> {
                residents.refresh_at(&scene, temp.path(), now + poll);
                residents.select_schedules(&mut scene, &mut physics, 8, 0, false);
                for &actor in &actors {
                    let view = residents.view(actor).context("runtime resident")?;
                    assert_eq!((view.point, view.activity), (Some(point), Some(activity)));
                }
                Ok(())
            };
            check(Duration::ZERO, "east", "work")?;
            fs::write(&path, "incomplete RON")?;
            check(SCHEDULE_POLL, "east", "work")?;
            check(SCHEDULE_POLL * 2, "east", "work")?;
            write("missing", "unknown destination")?;
            check(SCHEDULE_POLL * 3, "east", "work")?;
            fs::remove_file(&path)?;
            check(SCHEDULE_POLL * 4, "east", "work")?;
            check(SCHEDULE_POLL * 5, "east", "work")?;
            write("west", "rest")?;
            check(
                SCHEDULE_POLL * 5 + Duration::from_millis(100),
                "east",
                "work",
            )?;
            check(SCHEDULE_POLL * 6, "west", "rest")?;
            write("west", "chat")?;
            check(SCHEDULE_POLL * 7, "west", "chat")?;
            Ok(())
        })?;
        let messages = logs.snapshot();
        assert_eq!(
            messages
                .iter()
                .filter(|entry| entry.level == tracing::Level::WARN
                    && entry.message.contains("keeping last valid version"))
                .count(),
            3,
            "{messages:?}"
        );
        Ok(())
    }

    #[test]
    fn an_older_scene_without_a_new_waypoint_keeps_the_rest_of_the_schedule() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let schedule = "town.schedule.ron";
        fs::write(
            temp.path().join(schedule),
            r#"(version:1, entries:[
                (at:"08:00",point:"east",activity:"work"),
                (at:"20:00",point:"added_later",activity:"rest"),
            ])"#,
        )?;
        let mut scene = Scene::new();
        point(&mut scene, "east", 4.0)?;
        let actor = scene.spawn()?;
        scene.set_character_controller(actor, CharacterController::default())?;
        scene.set_resident(
            actor,
            Resident {
                schedule: schedule.into(),
                ..Default::default()
            },
        )?;
        let actor = scene.uuid(actor).context("resident UUID")?;
        let mut residents = ResidentSystem::default();
        let mut physics = PhysicsWorld::new();
        let logs = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || -> Result<()> {
            for (hour, activity) in [(8, "work"), (20, "rest"), (8, "work")] {
                residents.refresh(&scene, temp.path());
                residents.select_schedules(&mut scene, &mut physics, hour, 0, false);
                let view = residents.view(actor).context("runtime resident")?;
                assert_eq!(view.activity, Some(activity));
            }
            Ok(())
        })?;
        let messages = logs.snapshot();
        let warned = messages
            .iter()
            .filter(|entry| entry.message.contains("added_later"));
        assert_eq!(warned.count(), 1, "{messages:?}");
        Ok(())
    }

    #[test]
    fn resident_turns_across_the_yaw_seam_by_the_short_arc() {
        let start = Quat::from_rotation_y(170.0_f32.to_radians());
        let target = Quat::from_rotation_y((-170.0_f32).to_radians());
        let dt = 1.0 / 60.0;
        let limit = TURN_RADIANS_PER_SECOND * dt;
        let facing = xz(target * -Vec3::Z);
        let mut pose = start;
        for _ in 0..8 {
            let next = turn_towards(pose, facing, dt);
            assert!(next.angle_between(target) <= pose.angle_between(target) + 1e-4);
            assert!(next.angle_between(pose) <= limit + 1e-4);
            pose = next;
        }
        assert!((pose * -Vec3::Z).abs_diff_eq(target * -Vec3::Z, 1e-5));
    }
}
