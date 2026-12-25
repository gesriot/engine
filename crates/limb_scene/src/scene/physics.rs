use glam::{Mat3, Mat4, Quat, Vec3};

use crate::{
    CharacterController, Children, ColliderComponent, ColliderShape, Entity, GlobalTransform,
    Parent, PhysicsTeleport, PreviousTransform, RenderGlobalTransform, RigidBodyComponent,
    SceneError, Transform, TransformDirty,
};

use super::Scene;

/// What moves an entity with a RigidBody. A character keeps its entity even
/// while its controller is disabled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BodyOwner {
    Body,
    Parent,
    Character,
}

impl Scene {
    pub fn set_rigid_body(
        &mut self,
        entity: Entity,
        body: RigidBodyComponent,
    ) -> Result<(), SceneError> {
        body.validate()?;
        let old_kind = self
            .component::<RigidBodyComponent>(entity)
            .map(|body| body.kind);
        if old_kind == Some(body.kind) {
            return self.set_component(entity, body);
        }
        let current = *self
            .component::<Transform>(entity)
            .ok_or(SceneError::NoSuchEntity(entity))?;
        self.world
            .insert(
                entity,
                (body, PreviousTransform(current), PhysicsTeleport(false)),
            )
            .map_err(|_| SceneError::NoSuchEntity(entity))
    }

    pub(crate) fn remove_rigid_body(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        if self.component::<RigidBodyComponent>(entity).is_some() {
            self.world
                .remove_one::<RigidBodyComponent>(entity)
                .expect("the checked entity has a rigid body");
            if self.component::<CharacterController>(entity).is_none() {
                self.remove_physics_history(entity);
            }
        }
        Ok(())
    }

    pub fn set_character_controller(
        &mut self,
        entity: Entity,
        character: CharacterController,
    ) -> Result<(), SceneError> {
        character.validate()?;
        if self.component::<PreviousTransform>(entity).is_some() {
            return self.set_component(entity, character);
        }
        let current = *self
            .component::<Transform>(entity)
            .ok_or(SceneError::NoSuchEntity(entity))?;
        self.world
            .insert(
                entity,
                (
                    character,
                    PreviousTransform(current),
                    PhysicsTeleport(false),
                ),
            )
            .map_err(|_| SceneError::NoSuchEntity(entity))
    }

    pub fn set_character_enabled(
        &mut self,
        entity: Entity,
        enabled: bool,
    ) -> Result<(), SceneError> {
        self.world
            .query_one_mut::<&mut CharacterController>(entity)
            .map_err(|_| SceneError::MissingComponent(entity, "CharacterController"))?
            .enabled = enabled;
        Ok(())
    }

    pub(crate) fn remove_character_controller(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        if self.component::<CharacterController>(entity).is_some() {
            self.world
                .remove_one::<CharacterController>(entity)
                .expect("the checked entity has a character controller");
            if self.component::<RigidBodyComponent>(entity).is_none() {
                self.remove_physics_history(entity);
            }
        }
        Ok(())
    }

    fn remove_physics_history(&mut self, entity: Entity) {
        self.world
            .remove::<(PreviousTransform, PhysicsTeleport)>(entity)
            .expect("physics actors are always stored with previous transform and teleport flag");
    }

    /// Enabled controllers. Their capsules are world-up and have no parent
    /// transform.
    pub fn visit_character_controllers(
        &self,
        mut visit: impl FnMut(Entity, &CharacterController, bool),
    ) {
        for (entity, controller, parent) in self
            .world
            .query::<(Entity, &CharacterController, Option<&Parent>)>()
            .iter()
        {
            if controller.enabled {
                visit(entity, controller, parent.is_some());
            }
        }
    }

    pub fn visit_character_controllers_mut(
        &mut self,
        mut visit: impl FnMut(
            Entity,
            &CharacterController,
            &mut Transform,
            &mut PreviousTransform,
            &mut PhysicsTeleport,
            &mut TransformDirty,
            bool,
        ),
    ) {
        for (entity, controller, current, previous, teleport, dirty, parent) in
            self.world.query_mut::<(
                Entity,
                &CharacterController,
                &mut Transform,
                &mut PreviousTransform,
                &mut PhysicsTeleport,
                &mut TransformDirty,
                Option<&Parent>,
            )>()
        {
            if !controller.enabled {
                continue;
            }
            visit(
                entity,
                controller,
                current,
                previous,
                teleport,
                dirty,
                parent.is_some(),
            );
        }
    }

    pub fn set_collider(
        &mut self,
        entity: Entity,
        collider: ColliderComponent,
    ) -> Result<(), SceneError> {
        collider.validate()?;
        self.set_component(entity, collider)
    }

    pub fn visit_physics_bodies(
        &self,
        mut visit: impl FnMut(Entity, Transform, &RigidBodyComponent, bool),
    ) {
        for (entity, transform, body, parent) in self
            .world
            .query::<(Entity, &Transform, &RigidBodyComponent, Option<&Parent>)>()
            .iter()
        {
            visit(entity, *transform, body, parent.is_some());
        }
    }

    /// Access only the physics-owned transform state. A Sync OUT visitor marks
    /// `dirty.0` when it writes position/rotation, without changing archetypes.
    pub fn visit_physics_bodies_mut(
        &mut self,
        mut visit: impl FnMut(
            Entity,
            &RigidBodyComponent,
            &mut Transform,
            &mut PreviousTransform,
            &mut PhysicsTeleport,
            &mut TransformDirty,
            BodyOwner,
        ),
    ) {
        for (entity, body, transform, previous, teleport, dirty, parent, controller) in
            self.world.query_mut::<(
                Entity,
                &RigidBodyComponent,
                &mut Transform,
                &mut PreviousTransform,
                &mut PhysicsTeleport,
                &mut TransformDirty,
                Option<&Parent>,
                Option<&CharacterController>,
            )>()
        {
            let owner = if parent.is_some() {
                BodyOwner::Parent
            } else if controller.is_some() {
                BodyOwner::Character
            } else {
                BodyOwner::Body
            };
            visit(entity, body, transform, previous, teleport, dirty, owner);
        }
    }

    /// Includes authored but disabled colliders so physics can report
    /// unsupported hierarchy combinations once. The pose here is local.
    pub fn visit_physics_colliders(
        &self,
        mut visit: impl FnMut(Entity, Transform, &ColliderComponent, bool),
    ) {
        for (entity, transform, collider, parent) in self
            .world
            .query::<(Entity, &Transform, &ColliderComponent, Option<&Parent>)>()
            .iter()
        {
            visit(entity, *transform, collider, parent.is_some());
        }
    }

    pub fn has_physics_body_ancestor(&self, entity: Entity) -> bool {
        let mut ancestor = self.parent(entity);
        while let Some(parent) = ancestor {
            if self.component::<RigidBodyComponent>(parent).is_some()
                || self.component::<CharacterController>(parent).is_some()
            {
                return true;
            }
            ancestor = self.parent(parent);
        }
        false
    }

    /// Visits colliders that can participate in physics: roots and standalone
    /// child colliders without an authored body on themselves or their ancestors.
    pub fn visit_render_colliders(
        &self,
        mut visit: impl FnMut(Entity, RenderGlobalTransform, &ColliderComponent),
    ) {
        for (entity, render, collider, parent, body, controller) in self
            .world
            .query::<(
                Entity,
                &RenderGlobalTransform,
                &ColliderComponent,
                Option<&Parent>,
                Option<&RigidBodyComponent>,
                Option<&CharacterController>,
            )>()
            .iter()
        {
            if controller.is_none()
                && (parent.is_none() || (body.is_none() && !self.has_physics_body_ancestor(entity)))
            {
                visit(entity, *render, collider);
            }
        }
        for (entity, render, controller, parent) in self
            .world
            .query::<(
                Entity,
                &RenderGlobalTransform,
                &CharacterController,
                Option<&Parent>,
            )>()
            .iter()
        {
            if parent.is_some() || !controller.enabled {
                continue;
            }
            visit(
                entity,
                *render,
                &ColliderComponent {
                    shape: ColliderShape::Capsule {
                        half_height: controller.capsule_half_height(),
                        radius: controller.radius,
                    },
                    ..Default::default()
                },
            );
        }
    }

    /// Read a current world pose for a standalone collider, even if its parent
    /// has moved since the previous hierarchy propagation.
    pub fn physics_collider_pose(&self, entity: Entity) -> Option<Transform> {
        if self.parent(entity).is_none() {
            let local = *self.component::<Transform>(entity)?;
            return rigid_local_is_finite(local).then_some(local);
        }
        collider_pose_from_world(self.world_matrix_from_locals(entity)?)
    }

    pub fn render_collider_pose(
        &self,
        entity: Entity,
        render: RenderGlobalTransform,
    ) -> Option<Transform> {
        if self.parent(entity).is_some() {
            return collider_pose_from_world(render.0);
        }

        if self.component::<CharacterController>(entity).is_some() {
            let position = render.0.w_axis.truncate();
            return position.is_finite().then_some(Transform {
                position,
                ..Default::default()
            });
        }

        let local = *self.component::<Transform>(entity)?;
        if !rigid_local_is_finite(local) {
            return None;
        }
        // In Edit mode the root's render matrix is its authored transform.
        // Keep its actual signed axes and rotation instead of letting a
        // decomposer assign every reflection to X.
        if render.0 == local.matrix() {
            return Some(local);
        }
        let sign = local.scale.signum();
        let mut world = render.0;
        world.x_axis *= sign.x;
        world.y_axis *= sign.y;
        world.z_axis *= sign.z;
        let mut pose = collider_pose_from_world(world)?;
        pose.scale *= sign;
        Some(pose)
    }

    fn visit_physics_history(
        &mut self,
        mut visit: impl FnMut(&Transform, &mut PreviousTransform, &mut PhysicsTeleport, bool, bool),
    ) {
        for (current, previous, teleport, dirty, parent, body, controller) in
            self.world.query_mut::<(
                &Transform,
                &mut PreviousTransform,
                &mut PhysicsTeleport,
                &TransformDirty,
                Option<&Parent>,
                Option<&RigidBodyComponent>,
                Option<&CharacterController>,
            )>()
        {
            let moving_root = parent.is_none() && is_moving(body, controller);
            visit(current, previous, teleport, moving_root, dirty.0);
        }
    }

    pub fn snapshot_physics_transforms(&mut self) {
        self.visit_physics_history(|local, previous, _, moving_root, _| {
            if moving_root {
                previous.0 = *local;
            }
        });
    }

    pub(crate) fn reset_physics_history(&mut self) {
        self.visit_physics_history(|local, previous, teleport, _, _| {
            previous.0 = *local;
            teleport.0 = false;
        });
    }

    /// Call after an external pose edit, not after setting a normal kinematic
    /// target. Snaps interpolation even if no fixed step is due this frame.
    pub fn mark_physics_teleport(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        if self.parent(entity).is_some() {
            return Ok(());
        }
        if let Ok((local, previous, teleport, body, controller)) = self.world.query_one_mut::<(
            &Transform,
            &mut PreviousTransform,
            &mut PhysicsTeleport,
            Option<&RigidBodyComponent>,
            Option<&CharacterController>,
        )>(entity)
            && is_moving(body, controller)
        {
            previous.0 = *local;
            teleport.0 = true;
        }
        Ok(())
    }

    /// Freeze untouched interpolated branches; apply edits without stepping
    /// physics. Edited moving roots are teleported on the next Sync IN.
    pub fn prepare_paused_physics(&mut self) {
        self.visit_physics_history(|local, previous, teleport, moving_root, dirty| {
            if dirty && moving_root {
                previous.0 = *local;
                teleport.0 = true;
            }
        });
        self.propagate_transforms();

        // If the user edited a visual child of an otherwise frozen body, make
        // that edited branch follow the visible parent's frozen frame.
        for index in 0..self.dirty_roots.len() {
            let entity = self.dirty_roots[index];
            let Some(parent) = self.parent(entity) else {
                continue;
            };
            let render = self
                .component::<RenderGlobalTransform>(parent)
                .expect("a live parent always has a render transform")
                .0;
            let global = self
                .component::<GlobalTransform>(parent)
                .expect("a live parent always has a global transform")
                .0;
            if render != global {
                let local = self
                    .component::<Transform>(entity)
                    .expect("a live child always has a local transform")
                    .matrix();
                self.propagate_render_branch(entity, render * local);
            }
        }
    }

    /// Update only render poses of moving physics roots and their descendants;
    /// the current authoritative global and local transforms remain unchanged.
    pub fn update_render_transforms(&mut self, alpha: f32) {
        self.restore_bone_attachments();
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for index in 0..self.roots.len() {
            let entity = self.roots[index];
            let Ok((current, previous, teleport, body, controller)) =
                self.world.query_one_mut::<(
                    &Transform,
                    &PreviousTransform,
                    &PhysicsTeleport,
                    Option<&RigidBodyComponent>,
                    Option<&CharacterController>,
                )>(entity)
            else {
                continue;
            };
            if !is_moving(body, controller) {
                continue;
            }
            let pose = if teleport.0 {
                *current
            } else {
                Transform {
                    position: previous.0.position.lerp(current.position, alpha),
                    rotation: previous.0.rotation.slerp(current.rotation, alpha),
                    scale: current.scale,
                }
            };
            self.propagate_render_branch(entity, pose.matrix());
        }
    }

    pub(super) fn propagate_render_branch(&mut self, root: Entity, root_pose: Mat4) {
        self.world
            .get::<&mut RenderGlobalTransform>(root)
            .expect("a live scene entity always has a render transform")
            .0 = root_pose;
        self.transform_stack.clear();
        if let Ok(children) = self.world.get::<&Children>(root) {
            self.transform_stack
                .extend(children.0.iter().rev().map(|&child| (child, root_pose)));
        }
        while let Some((entity, parent)) = self.transform_stack.pop() {
            let (local, render, children) = self
                .world
                .query_one_mut::<(&Transform, &mut RenderGlobalTransform, Option<&Children>)>(
                    entity,
                )
                .expect("a live subtree entity always has local and render transforms");
            let pose = parent * local.matrix();
            render.0 = pose;
            if let Some(children) = children {
                self.transform_stack
                    .extend(children.0.iter().rev().map(|&child| (child, pose)));
            }
        }
    }
}

fn is_moving(body: Option<&RigidBodyComponent>, controller: Option<&CharacterController>) -> bool {
    controller.is_some() || body.is_some_and(|body| body.kind.is_moving())
}

fn rigid_local_is_finite(local: Transform) -> bool {
    local.position.is_finite() && local.rotation.is_normalized() && local.scale.is_finite()
}

fn collider_pose_from_world(matrix: Mat4) -> Option<Transform> {
    let position = matrix.w_axis.truncate();
    let columns = [matrix.x_axis, matrix.y_axis, matrix.z_axis].map(|axis| axis.truncate());
    let mut scale = Vec3::from_array(columns.map(Vec3::length));
    if !position.is_finite() || !scale.is_finite() || scale.min_element() <= 0.0 {
        return None;
    }
    let [mut x, y, z] = [
        columns[0] / scale.x,
        columns[1] / scale.y,
        columns[2] / scale.z,
    ];
    let handedness = x.cross(y).dot(z);
    if !handedness.is_finite() || handedness.abs() <= 1e-6 {
        return None;
    }
    if handedness < 0.0 {
        x = -x;
        scale.x = -scale.x;
    }
    // A rotated child of a non-uniformly scaled parent can acquire shear.
    // Physics/debug use the same rigid approximation: column lengths for
    // world scale and a right-handed orthonormal frame for the rigid pose.
    let y = (y - x * x.dot(y)).try_normalize()?;
    let z = x.cross(y);
    let rotation = Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize();
    Some(Transform {
        position,
        rotation,
        scale,
    })
}

#[cfg(test)]
mod tests {
    use crate::{ComponentRegistry, RigidBodyKind};

    use super::*;

    fn read<T: hecs::Component + Copy>(scene: &Scene, entity: Entity) -> T {
        *scene
            .component::<T>(entity)
            .expect("the test entity has the requested component")
    }

    fn render(scene: &Scene, entity: Entity) -> Mat4 {
        read::<RenderGlobalTransform>(scene, entity).0
    }

    fn position(matrix: Mat4) -> Vec3 {
        matrix.w_axis.truncate()
    }

    fn translated(position: Vec3) -> Transform {
        Transform {
            position,
            ..Transform::default()
        }
    }

    #[test]
    fn moving_body_render_interpolation_propagates_to_visual_children_only()
    -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let dynamic = scene.spawn()?;
        let kinematic = scene.spawn()?;
        let child = scene.spawn()?;
        let fixed = scene.spawn()?;
        scene.set_rigid_body(dynamic, RigidBodyComponent::default())?;
        scene.set_rigid_body(
            kinematic,
            RigidBodyComponent {
                kind: RigidBodyKind::KinematicPositionBased,
                ..RigidBodyComponent::default()
            },
        )?;
        scene.set_rigid_body(
            fixed,
            RigidBodyComponent {
                kind: RigidBodyKind::Fixed,
                ..RigidBodyComponent::default()
            },
        )?;
        scene.set_parent(child, Some(dynamic))?;
        scene.set_transform(child, translated(Vec3::X))?;
        scene.snapshot_physics_transforms();

        let yaw = std::f32::consts::FRAC_PI_2;
        let current = Transform {
            position: Vec3::Z * 4.0,
            rotation: Quat::from_rotation_y(yaw),
            ..Transform::default()
        };
        scene.set_transform(dynamic, current)?;
        scene.set_transform(kinematic, translated(Vec3::X * 8.0))?;
        scene.set_transform(fixed, translated(Vec3::Y * 3.0))?;
        scene.propagate_transforms();
        let child_global = read::<GlobalTransform>(&scene, child);

        for alpha in [0.0, 0.5, 1.0] {
            scene.update_render_transforms(alpha);
            let expected = Mat4::from_rotation_translation(
                Quat::from_rotation_y(yaw * alpha),
                Vec3::Z * (4.0 * alpha),
            );
            assert!(render(&scene, dynamic).abs_diff_eq(expected, 1e-6));
            assert!(
                render(&scene, child).abs_diff_eq(expected * Mat4::from_translation(Vec3::X), 1e-6)
            );
            assert_eq!(position(render(&scene, kinematic)), Vec3::X * (8.0 * alpha));
            assert_eq!(position(render(&scene, fixed)), Vec3::Y * 3.0);
            assert_eq!(read::<Transform>(&scene, dynamic), current);
            assert_eq!(read::<GlobalTransform>(&scene, dynamic).0, current.matrix());
            assert_eq!(read::<GlobalTransform>(&scene, child), child_global);
        }
        Ok(())
    }

    #[test]
    fn paused_branch_edit_snaps_a_body_without_moving_other_frozen_bodies() -> Result<(), SceneError>
    {
        let mut scene = Scene::new();
        let edited = scene.spawn()?;
        let frozen = scene.spawn()?;
        let visual_child = scene.spawn()?;
        let frozen_sibling = scene.spawn()?;
        for body in [edited, frozen] {
            scene.set_rigid_body(body, RigidBodyComponent::default())?;
        }
        scene.set_parent(visual_child, Some(frozen))?;
        scene.set_parent(frozen_sibling, Some(frozen))?;
        scene.set_transform(frozen_sibling, translated(Vec3::Z))?;
        scene.snapshot_physics_transforms();
        scene.set_transform(edited, translated(Vec3::X * 10.0))?;
        scene.set_transform(frozen, translated(Vec3::X * 20.0))?;
        scene.propagate_transforms();
        scene.update_render_transforms(0.25);
        assert_eq!(position(render(&scene, edited)), Vec3::X * 2.5);
        let frozen_pose = render(&scene, frozen);
        let sibling_pose = render(&scene, frozen_sibling);

        let relocated = translated(Vec3::Y * 3.0);
        scene.set_transform(edited, relocated)?;
        scene.set_transform(visual_child, translated(Vec3::Y))?;
        scene.prepare_paused_physics();
        assert_eq!(render(&scene, edited), relocated.matrix());
        assert_eq!(read::<PreviousTransform>(&scene, edited).0, relocated);
        assert!(read::<PhysicsTeleport>(&scene, edited).0);
        assert_eq!(render(&scene, frozen), frozen_pose);
        assert_eq!(render(&scene, frozen_sibling), sibling_pose);
        assert_eq!(
            position(render(&scene, visual_child)),
            Vec3::new(5.0, 1.0, 0.0)
        );
        assert_eq!(
            position(read::<GlobalTransform>(&scene, visual_child).0),
            Vec3::new(20.0, 1.0, 0.0)
        );
        assert_eq!(
            read::<PreviousTransform>(&scene, frozen).0,
            Transform::default()
        );
        assert!(!read::<PhysicsTeleport>(&scene, frozen).0);

        scene.prepare_paused_physics();
        assert_eq!(render(&scene, frozen), frozen_pose);
        assert_eq!(render(&scene, frozen_sibling), sibling_pose);
        Ok(())
    }

    #[test]
    fn collider_pose_uses_live_world_basis_for_standalone_children() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let root = scene.spawn()?;
        let child = scene.spawn()?;
        let mirrored = scene.spawn()?;
        scene.set_parent(child, Some(root))?;
        scene.set_collider(child, ColliderComponent::default())?;
        scene.set_collider(mirrored, ColliderComponent::default())?;
        let mirrored_local = Transform {
            scale: Vec3::new(1.0, -2.0, 3.0),
            rotation: Quat::from_rotation_y(0.3),
            ..Transform::default()
        };
        scene.set_transform(mirrored, mirrored_local)?;

        scene.set_transform(child, translated(Vec3::X))?;
        let root_transform = Transform {
            position: Vec3::Y,
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::new(2.0, 3.0, 4.0),
        };
        scene.set_transform(root, root_transform)?;
        // Fixed-step collider synchronization precedes hierarchy propagation.
        let child_pose = scene
            .physics_collider_pose(child)
            .expect("the child has a valid world pose");
        assert!(
            child_pose
                .position
                .abs_diff_eq(Vec3::new(0.0, 1.0, -2.0), 1e-6)
        );
        assert!(child_pose.scale.abs_diff_eq(root_transform.scale, 1e-6));
        assert!(
            child_pose
                .rotation
                .abs_diff_eq(root_transform.rotation, 1e-6)
        );

        scene.propagate_transforms();
        let mut previewed_child = false;
        scene.visit_render_colliders(|entity, render_pose, _| {
            if entity == child {
                previewed_child = true;
                assert_eq!(
                    scene.render_collider_pose(entity, render_pose),
                    Some(child_pose)
                );
            } else if entity == mirrored {
                assert_eq!(
                    scene.render_collider_pose(entity, render_pose),
                    Some(mirrored_local)
                );
            }
        });
        assert!(previewed_child);

        // A body's descendants are no longer standalone static colliders.
        scene.set_rigid_body(root, RigidBodyComponent::default())?;
        assert!(scene.has_physics_body_ancestor(child));
        scene.visit_render_colliders(|entity, _, _| assert_eq!(entity, mirrored));
        let mut authored_child = false;
        scene.visit_physics_colliders(|entity, _, _, has_parent| {
            if entity == child {
                authored_child = true;
                assert!(has_parent);
            }
        });
        assert!(authored_child);
        Ok(())
    }

    #[test]
    fn cloned_and_removed_bodies_do_not_share_teleport_or_snapshot_state() -> Result<(), SceneError>
    {
        let mut scene = Scene::new();
        let body = scene.spawn()?;
        let registry = ComponentRegistry::new();
        let component = registry
            .get("RigidBodyComponent")
            .expect("a body is registered");
        scene.set_rigid_body(body, RigidBodyComponent::default())?;
        scene.set_collider(body, ColliderComponent::default())?;
        let authored = translated(Vec3::new(1.0, 2.0, 3.0));
        scene.set_transform(body, authored)?;
        scene.mark_physics_teleport(body)?;
        scene.propagate_transforms();
        assert!(read::<PhysicsTeleport>(&scene, body).0);

        let mut cloned = scene.clone_scene(&registry)?;
        let [clone] = cloned.roots() else {
            panic!("the cloned scene has one root")
        };
        let clone = *clone;
        assert_eq!(read::<PreviousTransform>(&cloned, clone).0, authored);
        assert!(!read::<PhysicsTeleport>(&cloned, clone).0);
        // Invalid settings do not partially overwrite the valid body/collider.
        let valid_body = read::<RigidBodyComponent>(&cloned, clone);
        assert!(
            cloned
                .set_rigid_body(
                    clone,
                    RigidBodyComponent {
                        mass: f32::NAN,
                        ..valid_body
                    }
                )
                .is_err()
        );
        assert_eq!(read::<RigidBodyComponent>(&cloned, clone), valid_body);
        assert!(
            cloned
                .set_collider(
                    clone,
                    ColliderComponent {
                        restitution: 2.0,
                        ..ColliderComponent::default()
                    }
                )
                .is_err()
        );
        assert_eq!(
            cloned.component::<ColliderComponent>(clone).as_deref(),
            Some(&ColliderComponent::default())
        );

        component.remove(&mut cloned, clone)?;
        assert!(cloned.component::<RigidBodyComponent>(clone).is_none());
        assert!(cloned.component::<PreviousTransform>(clone).is_none());
        assert!(cloned.component::<PhysicsTeleport>(clone).is_none());
        assert!(cloned.component::<ColliderComponent>(clone).is_some());
        assert!(read::<PhysicsTeleport>(&scene, body).0);
        Ok(())
    }
}
