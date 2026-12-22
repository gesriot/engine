use std::{collections::HashMap, sync::Mutex};

use engine_assets::AssetServer;
use engine_scene::{
    BakedColliderShape, BodyOwner, CharacterController, ColliderComponent, Entity, PhysicsTeleport,
    PreviousTransform, RigidBodyComponent, RigidBodyKind, Scene, Transform, Uuid,
};
use glam::Vec3;
use rapier3d::{
    geometry::ContactPair,
    na::Isometry3,
    parry::{
        query::{ShapeCastOptions, cast_shapes},
        shape::{Ball, TriMeshBuilderError},
    },
    prelude::*,
};

use crate::conversion::{from_pose, from_vector, point, pose, vector};

mod character;
mod terrain;

pub const FIXED_DT: f32 = 1.0 / 60.0;

#[derive(Debug, thiserror::Error)]
pub enum PhysicsError {
    #[error("could not build TriMesh collider for {entity:?}")]
    TriMesh {
        entity: Entity,
        #[source]
        source: TriMeshBuilderError,
    },
    #[error("scaled TriMesh collider for {entity:?} contains a non-finite vertex")]
    NonFiniteTriMesh { entity: Entity },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub entity: Entity,
    pub position: Vec3,
    pub normal: Vec3,
    pub distance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overlap {
    pub entity: Entity,
    pub uuid: Uuid,
    /// From the center of the sphere to the nearest point of the collider;
    /// zero inside a solid one.
    pub distance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionEvent {
    CollisionStart { a: Entity, b: Entity },
    CollisionEnd { a: Entity, b: Entity },
}

#[derive(Clone, Copy)]
struct BodyState {
    handle: RigidBodyHandle,
    config: RigidBodyComponent,
    additional_mass: f32,
    seen: u64,
}

#[derive(Clone, Copy)]
struct ColliderState {
    handle: ColliderHandle,
    parent: Option<RigidBodyHandle>,
    shape: BakedColliderShape,
    attached_mass: Option<f32>,
    seen: u64,
}

#[derive(Clone, Copy)]
struct ColliderIdentity {
    entity: Entity,
    uuid: Uuid,
}

#[repr(u8)]
#[derive(Clone, Copy)]
enum Warning {
    NonrootBody,
    ColliderBelowBody,
    DynamicTriMesh,
    RoundScale,
    InvalidPose,
    MissingMesh,
    NonrootCharacter,
    CharacterOverridesBody,
    CharacterOverridesCollider,
}

/// A Rapier world independent of Scene ownership and render frame timing.
pub struct PhysicsWorld {
    pipeline: PhysicsPipeline,
    integration: IntegrationParameters,
    islands: IslandManager,
    broad_phase: BroadPhaseBvh,
    narrow_phase: NarrowPhase,
    bodies: RigidBodySet,
    characters: HashMap<Entity, character::CharacterState>,
    character_order: Vec<(Uuid, Entity)>,
    character_pushes: Vec<(RigidBodyHandle, Vec3)>,
    colliders: ColliderSet,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    ccd_solver: CCDSolver,
    body_states: HashMap<Entity, BodyState>,
    body_entities: HashMap<RigidBodyHandle, Entity>,
    collider_states: HashMap<Entity, ColliderState>,
    terrain_colliders: HashMap<Entity, terrain::TerrainCollider>,
    collider_entities: HashMap<ColliderHandle, ColliderIdentity>,
    retired_colliders: Vec<ColliderHandle>,
    warnings: HashMap<Entity, u16>,
    epoch: u64,
    events: Vec<CollisionEvent>,
    event_uuids: Vec<(Uuid, Uuid)>,
}

impl Default for PhysicsWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl PhysicsWorld {
    pub fn new() -> Self {
        Self {
            pipeline: PhysicsPipeline::new(),
            integration: IntegrationParameters {
                dt: FIXED_DT,
                ..IntegrationParameters::default()
            },
            islands: IslandManager::new(),
            broad_phase: BroadPhaseBvh::new(),
            narrow_phase: NarrowPhase::new(),
            bodies: RigidBodySet::new(),
            characters: HashMap::new(),
            character_order: Vec::new(),
            character_pushes: Vec::with_capacity(20),
            colliders: ColliderSet::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            ccd_solver: CCDSolver::new(),
            body_states: HashMap::new(),
            body_entities: HashMap::new(),
            collider_states: HashMap::new(),
            terrain_colliders: HashMap::new(),
            collider_entities: HashMap::new(),
            retired_colliders: Vec::new(),
            warnings: HashMap::new(),
            epoch: 0,
            events: Vec::new(),
            event_uuids: Vec::new(),
        }
    }

    /// Reconcile authored transforms, body parameters and colliders. The
    /// epoch marks existing entries in-place, without temporary sets per tick.
    pub fn sync_in(&mut self, scene: &mut Scene, assets: &AssetServer) -> Result<(), PhysicsError> {
        self.epoch = self.epoch.wrapping_add(1);

        // Authored character capsules own movement even when a scene also has
        // a legacy rigid-body or collider entry attached to that entity.
        self.sync_characters(scene);
        self.sync_terrains(scene, assets);
        scene.visit_physics_bodies_mut(
            |entity, config, transform, previous, teleport, _dirty, owner| {
                if owner == BodyOwner::Parent {
                    self.warn_once(
                        entity,
                        Warning::NonrootBody,
                        "RigidBody on a nonroot entity is ignored",
                    );
                } else if owner == BodyOwner::Character {
                    self.warn_once(
                        entity,
                        Warning::CharacterOverridesBody,
                        "RigidBody on a CharacterController entity is ignored",
                    );
                } else {
                    self.sync_body(entity, *config, *transform, previous, teleport);
                }
            },
        );

        let mut failure = None;
        scene.visit_physics_colliders(|entity, transform, config, has_parent| {
            if scene.component::<CharacterController>(entity).is_some() {
                self.warn_once(
                    entity,
                    Warning::CharacterOverridesCollider,
                    "Collider on a CharacterController entity is ignored",
                );
                return;
            }
            if let Err(error) =
                self.sync_collider(scene, assets, entity, transform, config, has_parent)
                && failure.is_none()
            {
                failure = Some(error);
            }
        });

        let epoch = self.epoch;
        self.collider_states.retain(|_, state| {
            if state.seen == epoch {
                return true;
            }
            self.colliders
                .remove(state.handle, &mut self.islands, &mut self.bodies, true);
            self.retired_colliders.push(state.handle);
            false
        });
        self.body_states.retain(|entity, state| {
            if state.seen != epoch {
                self.bodies.remove(
                    state.handle,
                    &mut self.islands,
                    &mut self.colliders,
                    &mut self.impulse_joints,
                    &mut self.multibody_joints,
                    true,
                );
                self.body_entities.remove(&state.handle);
                return false;
            }
            // Colliders carry their body's exact authored mass (and shape-
            // derived inertia). A colliderless dynamic body still has mass.
            let attached = self.collider_states.get(entity).is_some_and(|collider| {
                collider.seen == epoch && collider.parent == Some(state.handle)
            });
            let additional_mass = if state.config.kind == RigidBodyKind::Dynamic && !attached {
                state.config.mass
            } else {
                0.0
            };
            if state.additional_mass != additional_mass {
                if let Some(body) = self.bodies.get_mut(state.handle) {
                    body.set_additional_mass(additional_mass, true);
                }
                state.additional_mass = additional_mass;
            }
            true
        });

        self.warnings
            .retain(|entity, _| scene.uuid(*entity).is_some());
        failure.map_or(Ok(()), Err)
    }

    fn sync_body(
        &mut self,
        entity: Entity,
        config: RigidBodyComponent,
        transform: Transform,
        previous: &mut PreviousTransform,
        teleport: &mut PhysicsTeleport,
    ) {
        let Some(target) = pose(transform) else {
            self.warn_once(
                entity,
                Warning::InvalidPose,
                "Non-finite rigid-body pose is ignored",
            );
            return;
        };
        let state = self.body_states.entry(entity).or_insert_with(|| {
            let start = if config.kind == RigidBodyKind::KinematicPositionBased && !teleport.0 {
                // The first fixed hook can already provide a new kinematic
                // target before this body exists in Rapier.
                pose(previous.0).unwrap_or(target)
            } else {
                previous.0 = transform;
                target
            };
            let mut builder = RigidBodyBuilder::new(body_type(config.kind))
                .pose(start)
                .linear_damping(config.linear_damping)
                .angular_damping(config.angular_damping);
            if config.lock_rotations {
                builder = builder.lock_rotations();
            }
            let handle = self.bodies.insert(builder.build());
            self.body_entities.insert(handle, entity);
            BodyState {
                handle,
                config,
                additional_mass: 0.0,
                seen: self.epoch,
            }
        });

        let Some(body) = self.bodies.get(state.handle) else {
            return;
        };
        let kind_changed = config.kind != state.config.kind;
        let fixed_moved = config.kind == RigidBodyKind::Fixed && body.position() != &target;
        let touch_backend = fixed_moved
            || config.kind == RigidBodyKind::KinematicPositionBased
            || teleport.0
            || kind_changed
            || config.linear_damping != state.config.linear_damping
            || config.angular_damping != state.config.angular_damping
            || config.lock_rotations != state.config.lock_rotations;
        if !touch_backend {
            state.config = config;
            state.seen = self.epoch;
            return;
        }
        let Some(body) = self.bodies.get_mut(state.handle) else {
            return;
        };
        if kind_changed {
            body.set_body_type(body_type(config.kind), true);
        }
        if config.linear_damping != state.config.linear_damping {
            body.set_linear_damping(config.linear_damping);
        }
        if config.angular_damping != state.config.angular_damping {
            body.set_angular_damping(config.angular_damping);
        }
        if config.lock_rotations != state.config.lock_rotations {
            body.lock_rotations(config.lock_rotations, true);
        }
        if teleport.0 || kind_changed {
            body.set_position(target, true);
            previous.0 = transform;
            teleport.0 = false;
        } else {
            match config.kind {
                RigidBodyKind::Fixed => body.set_position(target, true),
                RigidBodyKind::KinematicPositionBased => body.set_next_kinematic_position(target),
                RigidBodyKind::Dynamic => {}
            }
        }
        state.config = config;
        state.seen = self.epoch;
    }

    fn sync_collider(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        entity: Entity,
        local: Transform,
        config: &ColliderComponent,
        has_parent: bool,
    ) -> Result<(), PhysicsError> {
        if has_parent && scene.has_physics_body_ancestor(entity) {
            self.warn_once(
                entity,
                Warning::ColliderBelowBody,
                "Collider on a descendant of a rigid body is ignored",
            );
            return Ok(());
        }

        let body = self
            .body_states
            .get(&entity)
            .copied()
            .filter(|state| state.seen == self.epoch);
        if body.is_none() && scene.component::<RigidBodyComponent>(entity).is_some() {
            // A body rejected during sync does not silently create a fixed collider.
            return Ok(());
        }

        let world = if has_parent {
            scene.physics_collider_pose(entity)
        } else {
            Some(local)
        };
        let Some(world) = world else {
            return Ok(());
        };
        let Some((shape, round_scale)) = config.shape.bake(world.scale) else {
            return Ok(());
        };
        if let BakedColliderShape::TriMesh { mesh, .. } = shape {
            if body.is_some_and(|body| body.config.kind == RigidBodyKind::Dynamic) {
                self.warn_once(
                    entity,
                    Warning::DynamicTriMesh,
                    "TriMesh collider on a Dynamic body is ignored",
                );
                return Ok(());
            }
            if assets.mesh(mesh).is_none() {
                self.warn_once(
                    entity,
                    Warning::MissingMesh,
                    "TriMesh asset is unavailable; collider is ignored",
                );
                return Ok(());
            }
        }
        if round_scale {
            self.warn_once(
                entity,
                Warning::RoundScale,
                "Nonuniform round collider scale uses its largest axis",
            );
        }

        let parent = body.map(|state| state.handle);
        let attached_mass = body.map(|state| state.config.mass);
        let collider_pose = if parent.is_some() {
            Isometry3::identity()
        } else if let Some(world) = pose(world) {
            world
        } else {
            self.warn_once(
                entity,
                Warning::InvalidPose,
                "Non-finite collider pose is ignored",
            );
            return Ok(());
        };

        let existing = self.collider_states.get_mut(&entity);
        if let Some(state) = existing
            && state.parent == parent
            && state.shape == shape
            && let Some(collider) = self.colliders.get(state.handle)
        {
            let position_changed = parent.is_none() && *collider.position() != collider_pose;
            let friction_changed = collider.friction() != config.friction;
            let restitution_changed = collider.restitution() != config.restitution;
            let sensor_changed = collider.is_sensor() != config.is_sensor;
            let mass_changed = state.attached_mass != attached_mass;
            if (position_changed
                || friction_changed
                || restitution_changed
                || sensor_changed
                || mass_changed)
                && let Some(collider) = self.colliders.get_mut(state.handle)
            {
                if position_changed {
                    collider.set_position(collider_pose);
                }
                if friction_changed {
                    collider.set_friction(config.friction);
                }
                if restitution_changed {
                    collider.set_restitution(config.restitution);
                }
                if sensor_changed {
                    collider.set_sensor(config.is_sensor);
                }
                if mass_changed && let Some(mass) = attached_mass {
                    collider.set_mass(mass);
                }
            }
            state.attached_mass = attached_mass;
            state.seen = self.epoch;
            return Ok(());
        }

        let Some(uuid) = scene.uuid(entity) else {
            return Ok(());
        };
        let Some(shared_shape) = make_shape(assets, entity, shape)? else {
            return Ok(());
        };
        if let Some(replaced) = self.collider_states.remove(&entity) {
            self.colliders
                .remove(replaced.handle, &mut self.islands, &mut self.bodies, true);
            self.retired_colliders.push(replaced.handle);
        }

        let mut builder = ColliderBuilder::new(shared_shape)
            .position(collider_pose)
            .friction(config.friction)
            .restitution(config.restitution)
            .sensor(config.is_sensor)
            .active_collision_types(ActiveCollisionTypes::all())
            .active_events(ActiveEvents::COLLISION_EVENTS);
        if let Some(mass) = attached_mass {
            builder = builder.mass(mass);
        }
        let handle = match parent {
            Some(parent) => {
                self.colliders
                    .insert_with_parent(builder.build(), parent, &mut self.bodies)
            }
            None => self.colliders.insert(builder.build()),
        };
        self.collider_entities
            .insert(handle, ColliderIdentity { entity, uuid });
        self.collider_states.insert(
            entity,
            ColliderState {
                handle,
                parent,
                shape,
                attached_mass,
                seen: self.epoch,
            },
        );
        Ok(())
    }

    pub fn step(&mut self) {
        self.events.clear();
        self.event_uuids.clear();
        let collector = EventCollector {
            entities: &self.collider_entities,
            sink: Mutex::new(EventSink {
                events: &mut self.events,
                uuids: &mut self.event_uuids,
            }),
        };
        self.pipeline.step(
            &vector(Vec3::new(0.0, -9.81, 0.0)),
            &self.integration,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.ccd_solver,
            &(),
            &collector,
        );

        self.step_characters();

        // Retain identities of removed colliders until Rapier has reported
        // CollisionEnd for any of their existing intersections.
        for handle in self.retired_colliders.drain(..) {
            self.collider_entities.remove(&handle);
        }
    }

    pub fn sync_out(&mut self, scene: &mut Scene) {
        self.sync_characters_out(scene);
        scene.visit_physics_bodies_mut(|entity, config, transform, _, _, dirty, owner| {
            if owner != BodyOwner::Body || config.kind != RigidBodyKind::Dynamic {
                return;
            }
            if let Some(state) = self.body_states.get(&entity)
                && let Some(body) = self.bodies.get(state.handle)
            {
                let (position, rotation) = from_pose(body.position());
                if transform.position != position || transform.rotation != rotation {
                    transform.position = position;
                    transform.rotation = rotation;
                    dirty.0 = true;
                }
            }
        });
    }

    /// Apply a world-space impulse to a synchronized Dynamic body.
    /// Missing or non-dynamic bodies are ignored.
    pub fn apply_impulse(&mut self, entity: Entity, impulse: Vec3) -> bool {
        if !impulse.is_finite() {
            return false;
        }
        let Some(state) = self.body_states.get(&entity) else {
            return false;
        };
        let Some(body) = self.bodies.get_mut(state.handle) else {
            return false;
        };
        if !body.is_dynamic() {
            return false;
        }
        // Do not introduce infinities if finite script input acts on a very
        // small mass or combines with an already extreme velocity.
        // A collider or additional mass may have been created in the
        // immediately preceding Sync IN, before Rapier's next pipeline step.
        body.recompute_mass_properties_from_colliders(&self.colliders);
        let mass = body.mass();
        if !mass.is_finite()
            || mass <= 0.0
            || !(from_vector(body.linvel()) + impulse / mass).is_finite()
        {
            return false;
        }
        body.apply_impulse(vector(impulse), true);
        true
    }

    /// Set the world-space velocity (m/s) of a synchronized Dynamic body.
    /// Missing or non-dynamic bodies are ignored.
    pub fn set_linear_velocity(&mut self, entity: Entity, velocity: Vec3) -> bool {
        if !velocity.is_finite() {
            return false;
        }
        let Some(state) = self.body_states.get(&entity) else {
            return false;
        };
        let Some(body) = self.bodies.get_mut(state.handle) else {
            return false;
        };
        if !body.is_dynamic() {
            return false;
        }
        body.set_linvel(vector(velocity), true);
        true
    }

    /// Read the independently simulated linear and angular velocities for
    /// a Dynamic body. Fixed bodies have no motion; position-based kinematic
    /// velocities are derived from the next authored/scripted pose by Rapier.
    pub fn dynamic_velocity(&self, entity: Entity) -> Option<(Vec3, Vec3)> {
        let state = self.body_states.get(&entity)?;
        let body = self.bodies.get(state.handle)?;
        body.is_dynamic()
            .then(|| (from_vector(body.linvel()), from_vector(body.angvel())))
    }

    /// Restore motion after Sync IN creates fresh backend handles, without
    /// trying to restore contacts or the sleep state of the previous solver.
    pub fn restore_dynamic_velocity(
        &mut self,
        entity: Entity,
        linear: Vec3,
        angular: Vec3,
    ) -> bool {
        if !(linear.is_finite() && angular.is_finite()) {
            return false;
        }
        let Some(state) = self.body_states.get(&entity) else {
            return false;
        };
        let Some(body) = self
            .bodies
            .get_mut(state.handle)
            .filter(|body| body.is_dynamic())
        else {
            return false;
        };
        body.set_linvel(vector(linear), true);
        body.set_angvel(vector(angular), true);
        true
    }

    /// Whether authored colliders have been reconciled for the first time.
    pub fn has_synchronized(&self) -> bool {
        self.epoch != 0
    }

    /// Test the current backend shapes, including mutations not yet flushed by
    /// a step into Rapier's broad phase. The reported distance is in meters.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
        self.raycast_where(origin, dir, max_dist, |_, _| true)
    }

    /// Filter by scene entity and sensor status without changing query behavior.
    pub fn raycast_where(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_dist: f32,
        accept: impl Fn(Entity, bool) -> bool,
    ) -> Option<RayHit> {
        if !origin.is_finite() || !max_dist.is_finite() || max_dist < 0.0 {
            return None;
        }
        let direction = dir.try_normalize()?;
        let ray = Ray::new(point(origin), vector(direction));
        let mut closest = max_dist;
        let mut result = None;
        for (handle, collider) in self.colliders.iter() {
            let Some(identity) = self.collider_entities.get(&handle) else {
                continue;
            };
            if !accept(identity.entity, collider.is_sensor()) {
                continue;
            }
            let Some(position) = self.collider_pose(collider) else {
                continue;
            };
            if let Some(hit) = collider
                .shape()
                .cast_ray_and_get_normal(&position, &ray, closest, true)
            {
                closest = hit.time_of_impact;
                result = Some(RayHit {
                    entity: identity.entity,
                    position: origin + direction * closest,
                    normal: from_vector(&hit.normal),
                    distance: closest,
                });
            }
        }
        result
    }

    /// Sweep a sphere against the accepted solid colliders. The hit position is
    /// its center, not the witness point; starting inside a solid reports
    /// distance zero.
    pub fn sphere_cast(
        &self,
        origin: Vec3,
        dir: Vec3,
        radius: f32,
        max_dist: f32,
        accept: impl Fn(Entity) -> bool,
    ) -> Option<RayHit> {
        if !origin.is_finite()
            || !max_dist.is_finite()
            || max_dist < 0.0
            || !radius.is_finite()
            || radius <= 0.0
        {
            return None;
        }
        let direction = dir.try_normalize()?;
        let sphere = Ball::new(radius);
        let start = Isometry3::translation(origin.x, origin.y, origin.z);
        let velocity = vector(direction);
        let zero = vector(Vec3::ZERO);
        let ray = Ray::new(point(origin), velocity);
        let mut closest = max_dist;
        let mut result = None;
        for (handle, collider) in self.colliders.iter() {
            let Some(identity) = self.collider_entities.get(&handle) else {
                continue;
            };
            if collider.is_sensor() || !accept(identity.entity) {
                continue;
            }
            let Some(pose) = self.collider_pose(collider) else {
                continue;
            };
            use rapier3d::parry::bounding_volume::BoundingVolume;
            // Use current poses (including newly synchronized or teleported
            // colliders). Only run a precise sweep against an intersected AABB.
            if collider
                .shape()
                .compute_aabb(&pose)
                .loosened(radius)
                .cast_local_ray(&ray, closest, true)
                .is_none()
            {
                continue;
            }
            if let Ok(Some(hit)) = cast_shapes(
                &pose,
                &zero,
                collider.shape(),
                &start,
                &velocity,
                &sphere,
                ShapeCastOptions {
                    max_time_of_impact: closest,
                    compute_impact_geometry_on_penetration: true,
                    ..Default::default()
                },
            ) {
                closest = hit.time_of_impact;
                result = Some(RayHit {
                    entity: identity.entity,
                    position: origin + direction * closest,
                    normal: from_vector(&(pose.rotation * hit.normal1.into_inner())),
                    distance: closest,
                });
            }
        }
        result
    }

    /// Entities with a solid collider within a sphere, each one once, from the
    /// nearest to the farthest and by UUID at equal distances.
    pub fn overlap_sphere(
        &self,
        center: Vec3,
        radius: f32,
        excluded: Option<Entity>,
    ) -> Vec<Overlap> {
        let mut found: Vec<Overlap> = Vec::new();
        if !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
            return found;
        }
        let center = point(center);
        for (handle, collider) in self.colliders.iter() {
            let Some(&ColliderIdentity { entity, uuid }) = self.collider_entities.get(&handle)
            else {
                continue;
            };
            if collider.is_sensor() || Some(entity) == excluded {
                continue;
            }
            let Some(pose) = self.collider_pose(collider) else {
                continue;
            };
            let Some(nearest) = collider
                .shape()
                .project_point_with_max_dist(&pose, &center, true, radius)
            else {
                continue;
            };
            let distance = (nearest.point - center).norm();
            match found.iter_mut().find(|other| other.entity == entity) {
                Some(other) => other.distance = other.distance.min(distance),
                None => found.push(Overlap {
                    entity,
                    uuid,
                    distance,
                }),
            }
        }
        found.sort_unstable_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.uuid.cmp(&b.uuid))
        });
        found
    }

    fn collider_pose(&self, collider: &Collider) -> Option<Isometry3<f32>> {
        if let (Some(parent), Some(local)) = (collider.parent(), collider.position_wrt_parent()) {
            Some(self.bodies.get(parent)?.position() * local)
        } else {
            Some(*collider.position())
        }
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    pub fn collider_count(&self) -> usize {
        self.colliders.len()
    }

    /// Collision events generated by the most recent fixed step.
    pub fn events(&self) -> &[CollisionEvent] {
        &self.events
    }

    /// Events with their UUIDs captured at collider creation. On a removal
    /// event, either Entity may already be absent from the current Scene.
    pub fn event_identities(&self) -> impl Iterator<Item = (CollisionEvent, Uuid, Uuid)> + '_ {
        self.events
            .iter()
            .copied()
            .zip(self.event_uuids.iter().copied())
            .map(|(event, (a, b))| (event, a, b))
    }

    fn warn_once(&mut self, entity: Entity, category: Warning, message: &str) {
        let flags = self.warnings.entry(entity).or_default();
        let bit = 1 << category as u8;
        if *flags & bit == 0 {
            *flags |= bit;
            tracing::warn!(?entity, "{message}");
        }
    }
}

fn body_type(kind: RigidBodyKind) -> RigidBodyType {
    match kind {
        RigidBodyKind::Dynamic => RigidBodyType::Dynamic,
        RigidBodyKind::Fixed => RigidBodyType::Fixed,
        RigidBodyKind::KinematicPositionBased => RigidBodyType::KinematicPositionBased,
    }
}

fn make_shape(
    assets: &AssetServer,
    entity: Entity,
    shape: BakedColliderShape,
) -> Result<Option<SharedShape>, PhysicsError> {
    Ok(Some(match shape {
        BakedColliderShape::Cuboid { half_extents } => {
            SharedShape::cuboid(half_extents.x, half_extents.y, half_extents.z)
        }
        BakedColliderShape::Ball { radius } => SharedShape::ball(radius),
        BakedColliderShape::Capsule {
            half_height,
            radius,
        } => SharedShape::capsule_y(half_height, radius),
        BakedColliderShape::TriMesh { mesh, scale } => {
            let Some(mesh) = assets.mesh(mesh) else {
                return Ok(None);
            };
            let vertices = mesh
                .positions()
                .iter()
                .map(|&v| {
                    let scaled = v * scale;
                    if scaled.is_finite() {
                        Ok(point(scaled))
                    } else {
                        Err(PhysicsError::NonFiniteTriMesh { entity })
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let indices = mesh.indices().as_chunks::<3>().0.to_vec();
            SharedShape::trimesh(vertices, indices)
                .map_err(|source| PhysicsError::TriMesh { entity, source })?
        }
    }))
}

struct EventSink<'a> {
    events: &'a mut Vec<CollisionEvent>,
    uuids: &'a mut Vec<(Uuid, Uuid)>,
}

struct EventCollector<'a> {
    entities: &'a HashMap<ColliderHandle, ColliderIdentity>,
    sink: Mutex<EventSink<'a>>,
}

impl EventHandler for EventCollector<'_> {
    fn handle_collision_event(
        &self,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        event: rapier3d::geometry::CollisionEvent,
        _contact_pair: Option<&ContactPair>,
    ) {
        let Some(&a) = self.entities.get(&event.collider1()) else {
            return;
        };
        let Some(&b) = self.entities.get(&event.collider2()) else {
            return;
        };
        if let Ok(mut sink) = self.sink.lock() {
            let (a_entity, b_entity) = (a.entity, b.entity);
            sink.events.push(if event.started() {
                CollisionEvent::CollisionStart {
                    a: a_entity,
                    b: b_entity,
                }
            } else {
                CollisionEvent::CollisionEnd {
                    a: a_entity,
                    b: b_entity,
                }
            });
            sink.uuids.push((a.uuid, b.uuid));
        }
    }

    fn handle_contact_force_event(
        &self,
        _dt: f32,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        _contact_pair: &ContactPair,
        _total_force_magnitude: f32,
    ) {
    }
}
