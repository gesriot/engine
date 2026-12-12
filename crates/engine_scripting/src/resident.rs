//! Runtime state for authored residents. Routing is event-driven; fixed steps
//! only advance a cursor and steer capsules along the selected path.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

use engine_gameplay::{ResidentSave, Route, Schedule, WaypointGraph};
use engine_physics::PhysicsWorld;
use engine_scene::{Animator, Entity, Resident, Scene, Transform, Uuid};
use glam::{Quat, Vec2, Vec3};
use mlua::UserDataMethods;

use crate::api::{EntityHandle, read_context, with_context};

const FADE: f32 = 0.2;
const STUCK_SECONDS: f32 = 3.0;

#[derive(Default)]
pub struct ResidentSystem {
    graph: WaypointGraph,
    schedules: HashMap<String, Option<Schedule>>,
    states: HashMap<Uuid, Progress>,
    warned_goals: HashMap<Uuid, HashSet<String>>,
    actors: Vec<(Uuid, Entity)>,
    peers: Vec<Peer>,
    ancestors: Vec<Entity>,
    arrivals: Vec<Arrival>,
    catch_up: bool,
}

struct Progress {
    saved: ResidentSave,
    activity: Option<String>,
    route: Option<Route>,
    revision: Option<u64>,
    schedule_path: String,
    animation: Option<Entity>,
    walking: bool,
    position: Vec2,
    no_progress: f32,
    waiting: bool,
    retrying: bool,
    warn_clip: bool,
}

impl Progress {
    fn new(saved: ResidentSave) -> Self {
        Self {
            saved,
            activity: None,
            route: None,
            revision: None,
            schedule_path: String::new(),
            animation: None,
            walking: false,
            position: Vec2::ZERO,
            no_progress: 0.0,
            waiting: false,
            retrying: false,
            warn_clip: false,
        }
    }

    fn set_goal(&mut self, goal: &str, position: Vec3, graph: &mut WaypointGraph) {
        self.saved.point = Some(goal.to_owned());
        self.saved.arrived = false;
        self.replan(position, graph);
    }

    fn replan(&mut self, position: Vec3, graph: &mut WaypointGraph) {
        self.route = self
            .saved
            .point
            .as_deref()
            .and_then(|goal| graph.route(position, goal));
        self.revision = Some(graph.revision());
        self.position = xz(position);
        self.no_progress = 0.0;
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

    /// Cache this scene's authored graph and schedules before running scripts,
    /// so a synchronous go_to request in on_start can already validate a route.
    pub fn refresh(&mut self, scene: &Scene, root: &Path) {
        self.actors.clear();
        if !scene.has_residents() {
            self.states.clear();
            return;
        }
        scene.visit_residents(|entity, uuid, config| {
            if scene
                .component::<engine_scene::CharacterController>(entity)
                .is_none()
                || scene.parent(entity).is_some()
            {
                return;
            }
            self.actors.push((uuid, entity));
            if !self.schedules.contains_key(&config.schedule) {
                let schedule = match Schedule::read(root, &config.schedule) {
                    Ok(schedule) => Some(schedule),
                    Err(error) => {
                        tracing::warn!(schedule = %config.schedule, %error, "Cannot read resident schedule");
                        None
                    }
                };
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
        if !self.actors.is_empty() {
            self.graph.refresh(scene);
        }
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
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                let (index, entry) = schedule.active(hour, minute);
                let target_changed = state.saved.point.as_deref() != Some(entry.point.as_str());
                let changed =
                    schedule_changed || state.saved.entry != Some(index) || target_changed;
                if state.activity.as_deref() != Some(entry.activity.as_str()) {
                    state.activity = Some(entry.activity.clone());
                }
                if changed {
                    state.saved.entry = Some(index);
                    state.waiting = false;
                    state.retrying = false;
                    if snap && let Some(point) = self.graph.position(&entry.point) {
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
                            state.revision = Some(self.graph.revision());
                            state.animation = find_animator(scene, entity, &mut self.ancestors);
                            arrive(state, scene, entity, uuid, &mut self.arrivals);
                        }
                        continue;
                    }
                    if target_changed || schedule_changed {
                        state.set_goal(&entry.point, pose.position, &mut self.graph);
                    } else if state.saved.arrived {
                        drop(config);
                        state.animation = find_animator(scene, entity, &mut self.ancestors);
                        arrive(state, scene, entity, uuid, &mut self.arrivals);
                    }
                }
            }
            if !state.saved.arrived && state.revision != Some(self.graph.revision()) {
                state.replan(pose.position, &mut self.graph);
            }
        }
    }

    pub fn steer(
        &mut self,
        scene: &mut Scene,
        physics: &mut PhysicsWorld,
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
            let direction = if talking {
                state.position = position;
                state.no_progress = 0.0;
                None
            } else {
                next_direction(
                    state,
                    &mut self.graph,
                    pose.position,
                    config.arrival_radius,
                    dt,
                )
            };

            let walking = direction.is_some();
            let reached = !talking
                && !state.waiting
                && !state.saved.arrived
                && state.route.is_some()
                && !walking;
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
                avoid(&self.peers, entity, position, radius, forward) * speed
            });
            physics.set_character_move_velocity(entity, movement);
            let facing = if talking {
                player.and_then(|player| (player - position).try_normalize())
            } else {
                movement.try_normalize()
            };
            if let Some(facing) = facing {
                // Character and camera conventions use local -Z as forward.
                let rotation = Quat::from_rotation_y((-facing.x).atan2(-facing.y));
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

    fn go_to(&mut self, scene: &Scene, uuid: Uuid, point: &str) -> bool {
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
            state.set_goal(point, position, &mut self.graph);
        }
        if state.saved.arrived || state.route.is_some() {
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
            state.route = None;
            state.revision = None;
            state.waiting = false;
            state.retrying = false;
        }
    }
}

fn next_direction(
    state: &mut Progress,
    graph: &mut WaypointGraph,
    position: Vec3,
    radius: f32,
    dt: f32,
) -> Option<Vec2> {
    let origin = xz(position);
    if state.waiting {
        state.no_progress += dt;
        if state.no_progress >= STUCK_SECONDS {
            state.waiting = false;
            state.retrying = false;
            state.replan(position, graph);
        } else {
            return None;
        }
    }
    let target = state.route.as_mut()?.next_target(position, radius)?;
    // Accumulate meaningful displacement, not tiny contact jitter.
    if state.position.distance_squared(origin) > 0.05_f32.powi(2) {
        state.position = origin;
        state.no_progress = 0.0;
        state.retrying = false;
    } else {
        state.no_progress += dt;
        if state.no_progress >= STUCK_SECONDS {
            state.replan(position, graph);
            if state.retrying {
                state.waiting = true;
                return None;
            }
            state.retrying = true;
        }
    }
    (xz(target) - origin).try_normalize()
}

fn avoid(peers: &[Peer], entity: Entity, position: Vec2, radius: f32, forward: Vec2) -> Vec2 {
    // All walkers choose their own right; a head-on pair therefore chooses
    // opposite sides. Use the strongest threat, not a sum that can oscillate.
    let right = Vec2::new(-forward.y, forward.x);
    let mut steer: f32 = 0.0;
    for peer in peers {
        if peer.entity == entity {
            continue;
        }
        let offset = peer.position - position;
        let ahead = offset.dot(forward);
        let lateral = offset.dot(right);
        let separation = radius + peer.radius + 0.15;
        if (0.0..1.45).contains(&ahead) && lateral.abs() < separation {
            let proximity = (1.45 - ahead) / 1.45;
            steer = steer.max((separation + lateral) * proximity * 3.0);
        }
    }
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
    state.route = None;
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
            Ok(context.residents.go_to(&context.scene, handle.0, &point))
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
    use engine_scene::{CharacterController, Waypoint};
    use std::fs;

    use super::*;

    #[test]
    fn only_a_changed_goal_or_graph_replans_during_normal_scheduling() -> Result<()> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("schedules"))?;
        let schedule = "schedules/counter.schedule.ron";
        fs::write(
            temp.path().join(schedule),
            r#"(version:1, entries:[
                (at:"08:00",point:"east",activity:"morning"),
                (at:"09:00",point:"east",activity:"break"),
                (at:"10:00",point:"west",activity:"evening"),
            ])"#,
        )?;
        let mut scene = Scene::new();
        let east = scene.spawn()?;
        let west = scene.spawn()?;
        let east_id = scene.uuid(east).context("east UUID")?;
        let west_id = scene.uuid(west).context("west UUID")?;
        scene.set_waypoint(
            east,
            Waypoint {
                name: "east".into(),
                links: vec![west_id],
            },
        )?;
        scene.set_waypoint(
            west,
            Waypoint {
                name: "west".into(),
                links: vec![east_id],
            },
        )?;
        let pose = |position| Transform {
            position,
            ..Default::default()
        };
        scene.set_transform(east, pose(Vec3::X * 5.0))?;
        let actor = scene.spawn()?;
        scene.set_character_controller(actor, CharacterController::default())?;
        scene.set_resident(
            actor,
            Resident {
                schedule: schedule.into(),
                ..Default::default()
            },
        )?;
        let mut residents = ResidentSystem::default();
        let mut physics = PhysicsWorld::new();
        for hour in [8, 8, 9, 9] {
            residents.refresh(&scene, temp.path());
            residents.select_schedules(&mut scene, &mut physics, hour, 0, false);
        }
        assert_eq!(residents.graph.searches(), 1);
        residents.select_schedules(&mut scene, &mut physics, 10, 0, false);
        assert_eq!(residents.graph.searches(), 2);
        scene.set_transform(west, pose(-Vec3::X))?;
        residents.refresh(&scene, temp.path());
        residents.select_schedules(&mut scene, &mut physics, 10, 0, false);
        assert_eq!(residents.graph.searches(), 3);
        Ok(())
    }
}
