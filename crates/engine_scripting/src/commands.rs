use std::{collections::HashSet, sync::Arc};

use engine_assets::{AssetPath, AssetServer};
use engine_physics::PhysicsWorld;
use engine_scene::{
    CharacterController, ComponentRegistry, DeserializeContext, Entity, ItemPickup, PrefabAsset,
    PrefabInstance, RigidBodyComponent, RigidBodyKind, Scene, SceneError, Tag, Transform, Uuid,
    prefab_node_uuid,
};
use glam::{EulerRot, Quat, Vec2, Vec3};

use crate::{
    GameApi,
    inventory_api::{ItemApiError, WorldItem},
};

#[derive(Clone, Copy)]
pub(crate) enum PoseChange {
    Position(Vec3),
    Translate(Vec3),
    /// XYZ radians interpreted as a YXZ Euler sequence.
    RotationEuler(Vec3),
}

impl PoseChange {
    fn value(self) -> Vec3 {
        match self {
            Self::Position(value) | Self::Translate(value) | Self::RotationEuler(value) => value,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PhysicsChange {
    Impulse(Vec3),
    Velocity(Vec3),
    CharacterVelocity(Vec2),
    CharacterJump(f32),
}

impl PhysicsChange {
    fn is_finite(self) -> bool {
        match self {
            Self::Impulse(value) | Self::Velocity(value) => value.is_finite(),
            Self::CharacterVelocity(value) => value.is_finite(),
            Self::CharacterJump(value) => value.is_finite(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Mutation {
    Pose(PoseChange),
    Physics(PhysicsChange),
    Enable(Switch, bool),
    Destroy,
}

/// Components that a script can switch off without removing them.
#[derive(Clone, Copy)]
pub(crate) enum Switch {
    Character,
    Interactable,
}

impl Mutation {
    pub(crate) fn is_finite(self) -> bool {
        match self {
            Self::Pose(pose) => pose.value().is_finite(),
            Self::Physics(physics) => physics.is_finite(),
            Self::Enable(..) | Self::Destroy => true,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Pose(PoseChange::Position(_)) => "set_position",
            Self::Pose(PoseChange::Translate(_)) => "translate",
            Self::Pose(PoseChange::RotationEuler(_)) => "set_rotation_euler",
            Self::Physics(PhysicsChange::Impulse(_)) => "apply_impulse",
            Self::Physics(PhysicsChange::Velocity(_)) => "set_linear_velocity",
            Self::Physics(PhysicsChange::CharacterVelocity(_)) => "set_move_velocity",
            Self::Physics(PhysicsChange::CharacterJump(_)) => "jump",
            Self::Enable(Switch::Character, _) => "set_character_enabled",
            Self::Enable(Switch::Interactable, _) => "set_interactable",
            Self::Destroy => "destroy",
        }
    }
}

enum Pending {
    SpawnEmpty {
        uuid: Uuid,
        name: String,
    },
    SpawnPrefab {
        prefab: Arc<PrefabAsset>,
        instance: PrefabInstance,
        script: Option<Uuid>,
        world_item: Option<Box<WorldItem>>,
    },
    Mutate {
        uuid: Uuid,
        action: Mutation,
        fixed_hook: bool,
    },
}

/// Separate queues keep structural changes ordered at each flush while
/// physics requests survive until Rapier handles are reconciled.
#[derive(Default)]
pub(crate) struct CommandBuffer {
    pending: Vec<Pending>,
    reserved: HashSet<Uuid>,
    physics: Vec<(Uuid, PhysicsChange)>,
    late_update: bool,
    late_edits: Vec<Entity>,
}

impl CommandBuffer {
    pub(crate) fn begin_late_update(&mut self) {
        self.late_update = true;
    }

    pub(crate) fn in_late_update(&self) -> bool {
        self.late_update
    }

    pub(crate) fn reserve_spawn(&mut self, scene: &Scene, name: String) -> Uuid {
        loop {
            let uuid = Uuid::new_v4();
            if scene.entity_by_uuid(uuid).is_none() && self.reserved.insert(uuid) {
                self.pending.push(Pending::SpawnEmpty { uuid, name });
                return uuid;
            }
        }
    }

    pub(crate) fn is_reserved(&self, uuid: Uuid) -> bool {
        self.reserved.contains(&uuid)
    }

    pub(crate) fn reserve_prefab(
        &mut self,
        scene: &Scene,
        path: AssetPath,
        prefab: Arc<PrefabAsset>,
        transform: Transform,
        script: Option<Uuid>,
    ) -> Uuid {
        self.reserve_prefab_inner(scene, path, prefab, transform, script, None)
    }

    pub(crate) fn reserve_world_item(
        &mut self,
        scene: &Scene,
        path: AssetPath,
        prefab: Arc<PrefabAsset>,
        transform: Transform,
        script: Option<Uuid>,
        item: WorldItem,
    ) -> Uuid {
        self.reserve_prefab_inner(scene, path, prefab, transform, script, Some(Box::new(item)))
    }

    fn reserve_prefab_inner(
        &mut self,
        scene: &Scene,
        path: AssetPath,
        prefab: Arc<PrefabAsset>,
        transform: Transform,
        script: Option<Uuid>,
        world_item: Option<Box<WorldItem>>,
    ) -> Uuid {
        loop {
            let instance_uuid = Uuid::new_v4();
            let root = prefab_node_uuid(instance_uuid, prefab.source_root());
            if scene.entity_by_uuid(root).is_none() && self.reserved.insert(root) {
                self.pending.push(Pending::SpawnPrefab {
                    prefab,
                    instance: PrefabInstance::new(instance_uuid, path, transform),
                    script,
                    world_item,
                });
                return root;
            }
        }
    }

    pub(crate) fn queue_or_apply(
        &mut self,
        scene: &mut Scene,
        uuid: Uuid,
        existing: Option<Entity>,
        action: Mutation,
        fixed_hook: bool,
    ) -> Result<(), SceneError> {
        if let (Some(entity), Mutation::Pose(pose)) = (existing, action) {
            set_pose(scene, entity, pose, fixed_hook)?;
            if self.late_update {
                self.late_edits.push(entity);
            }
            return Ok(());
        }
        if let (Some(entity), Mutation::Enable(switch, on)) = (existing, action) {
            return set_enabled(scene, entity, switch, on);
        }
        self.pending.push(Pending::Mutate {
            uuid,
            action,
            fixed_hook,
        });
        Ok(())
    }

    pub(crate) fn flush(
        &mut self,
        scene: &mut Scene,
        game: &mut GameApi,
        mut assets: Option<&mut AssetServer>,
    ) -> Result<(), SceneError> {
        // No VM hook runs while this queue is drained. Keep its allocation
        // and all reserved UUIDs invisible until actual creation in Scene.
        self.reserved.clear();
        let mut first_error = None;
        for command in self.pending.drain(..) {
            let result = match command {
                Pending::SpawnEmpty { uuid, name } => {
                    scene.spawn_with_uuid(uuid).and_then(|entity| {
                        if self.late_update {
                            self.late_edits.push(entity);
                        }
                        scene.set_tag(entity, Tag(name))
                    })
                }
                Pending::SpawnPrefab {
                    prefab,
                    instance,
                    script,
                    world_item,
                } => {
                    if let Some(item) = world_item {
                        if let Some(assets) = assets.as_deref_mut() {
                            if let Err(error) =
                                spawn_world_item(scene, game, assets, &prefab, instance, &item)
                            {
                                tracing::warn!(?script, %error, item = %item.stack.id, "World item was not spawned");
                            }
                        } else {
                            tracing::warn!(?script, item = %item.stack.id, "World items need mutable project assets");
                        }
                    } else if let Some(assets) = assets.as_deref_mut() {
                        match scene.instantiate_prefab(
                            &prefab,
                            instance,
                            None,
                            &mut DeserializeContext::new(assets),
                            &ComponentRegistry::new(),
                        ) {
                            Ok(entity) if self.late_update => self.late_edits.push(entity),
                            Ok(_) => {}
                            Err(error) => tracing::error!(
                                ?script,
                                %error,
                                "Scene.spawn_prefab could not complete"
                            ),
                        }
                    }
                    Ok(())
                }
                Pending::Mutate {
                    uuid,
                    action,
                    fixed_hook,
                } => {
                    // A repeated destroy or mutation queued after destroy is
                    // harmless: this entity no longer exists in command order.
                    if let Some(entity) = scene.entity_by_uuid(uuid) {
                        match action {
                            Mutation::Pose(pose) => {
                                let result = set_pose(scene, entity, pose, fixed_hook);
                                if self.late_update && result.is_ok() {
                                    self.late_edits.push(entity);
                                }
                                result
                            }
                            Mutation::Physics(action) => {
                                self.physics.push((uuid, action));
                                Ok(())
                            }
                            // Queued only for an entity that did not exist yet.
                            Mutation::Enable(switch, on) => {
                                if let Err(error) = set_enabled(scene, entity, switch, on) {
                                    tracing::warn!(%error, "ignored {}", action.name());
                                }
                                Ok(())
                            }
                            Mutation::Destroy => scene.despawn_recursive(entity),
                        }
                    } else {
                        Ok(())
                    }
                }
            };
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if std::mem::take(&mut self.late_update) {
            scene.propagate_edits_after_interpolation(&self.late_edits);
            self.late_edits.clear();
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(crate) fn apply_physics(&mut self, scene: &Scene, physics: &mut PhysicsWorld) {
        for (uuid, command) in self.physics.drain(..) {
            let Some(entity) = scene.entity_by_uuid(uuid) else {
                continue;
            };
            match command {
                PhysicsChange::Impulse(value) => {
                    physics.apply_impulse(entity, value);
                }
                PhysicsChange::Velocity(value) => {
                    physics.set_linear_velocity(entity, value);
                }
                PhysicsChange::CharacterVelocity(value) => {
                    physics.set_character_move_velocity(entity, value);
                }
                PhysicsChange::CharacterJump(speed) => {
                    physics.jump_character(entity, speed);
                }
            }
        }
    }
}

fn spawn_world_item(
    scene: &mut Scene,
    game: &mut GameApi,
    assets: &mut AssetServer,
    prefab: &PrefabAsset,
    instance: PrefabInstance,
    world: &WorldItem,
) -> Result<(), ItemApiError> {
    let drop = world.stage_drop(scene, game)?;
    let entity = scene.instantiate_prefab(
        prefab,
        instance,
        None,
        &mut DeserializeContext::new(assets),
        &ComponentRegistry::new(),
    )?;
    let setup = scene
        .set_item_pickup(entity, ItemPickup(world.stack.clone()))
        .map_err(ItemApiError::from)
        .and_then(|()| {
            if let Some((inventory, replacement)) = drop {
                inventory.write(scene, &mut game.inventories, replacement)?;
            }
            Ok(())
        });
    if let Err(error) = setup {
        scene.despawn_recursive(entity)?;
        return Err(error);
    }
    scene.propagate_edits_after_interpolation(&[entity]);
    Ok(())
}

fn set_enabled(
    scene: &mut Scene,
    entity: Entity,
    switch: Switch,
    on: bool,
) -> Result<(), SceneError> {
    match switch {
        Switch::Character => scene.set_character_enabled(entity, on),
        Switch::Interactable => scene.set_interactable_enabled(entity, on),
    }
}

fn set_pose(
    scene: &mut Scene,
    entity: Entity,
    change: PoseChange,
    fixed_hook: bool,
) -> Result<(), SceneError> {
    let mut transform = *scene
        .component::<Transform>(entity)
        .ok_or(SceneError::NoSuchEntity(entity))?;
    match change {
        PoseChange::Position(position) => transform.position = position,
        PoseChange::Translate(offset) => transform.position += offset,
        PoseChange::RotationEuler(xyz) => {
            transform.rotation = Quat::from_euler(EulerRot::YXZ, xyz.y, xyz.x, xyz.z);
        }
    }
    if !transform.position.is_finite() || !transform.rotation.is_finite() {
        tracing::warn!(?entity, "script pose edit would overflow; ignoring it");
        return Ok(());
    }
    let kinematic_target = fixed_hook
        && scene
            .component::<RigidBodyComponent>(entity)
            .is_some_and(|body| body.kind == RigidBodyKind::KinematicPositionBased);
    scene.set_transform(entity, transform)?;
    // In fixed hooks, a position-based platform's authored Transform is its
    // next kinematic target. Treating that as a teleport erases platform
    // velocity and prevents it from pushing / interpolating.
    let character_visual_rotation = matches!(change, PoseChange::RotationEuler(_))
        && scene.component::<CharacterController>(entity).is_some();
    if !kinematic_target && !character_visual_rotation {
        scene.mark_physics_teleport(entity)?;
    }
    Ok(())
}
