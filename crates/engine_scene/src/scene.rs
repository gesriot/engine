mod physics;

use std::{
    any::TypeId,
    collections::{HashMap, hash_map::Entry},
};

use glam::{Mat4, Vec3};
use hecs::{Component, Ref, World};

use crate::{
    CameraComponent, Children, ComponentRegistry, Entity, EnvironmentComponent, GlobalTransform,
    LightComponent, MeshComponent, Parent, RenderGlobalTransform, SceneError, ScriptComponent, Tag,
    Transform, TransformDirty, Uuid,
};

#[derive(Default)]
pub struct Scene {
    world: World,
    by_uuid: HashMap<Uuid, Entity>,
    roots: Vec<Entity>,
    dirty_roots: Vec<Entity>,
    transform_stack: Vec<(Entity, Mat4)>,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(&mut self) -> Result<Entity, SceneError> {
        self.spawn_with_uuid(Uuid::new_v4())
    }

    pub fn spawn_with_uuid(&mut self, uuid: Uuid) -> Result<Entity, SceneError> {
        let Entry::Vacant(entry) = self.by_uuid.entry(uuid) else {
            return Err(SceneError::DuplicateUuid(uuid));
        };
        let entity = self.world.spawn((
            uuid,
            Transform::default(),
            GlobalTransform(Mat4::IDENTITY),
            RenderGlobalTransform(Mat4::IDENTITY),
            TransformDirty(true),
        ));
        entry.insert(entity);
        self.roots.push(entity);
        Ok(entity)
    }

    pub fn entity_count(&self) -> usize {
        self.world.len() as usize
    }

    pub fn entity_by_uuid(&self, uuid: Uuid) -> Option<Entity> {
        self.by_uuid.get(&uuid).copied()
    }

    pub fn uuid(&self, entity: Entity) -> Option<Uuid> {
        self.component::<Uuid>(entity).map(|uuid| *uuid)
    }

    /// Find a live entity with this exact tag. Duplicate names resolve by
    /// UUID, independently of hecs archetype order.
    pub fn find_by_name(&self, name: &str) -> Option<Uuid> {
        self.world
            .query::<(&Uuid, &Tag)>()
            .iter()
            .filter_map(|(&uuid, tag)| (tag.0 == name).then_some(uuid))
            .min()
    }

    /// Read the authoritative world position, never the interpolated render
    /// pose. Before propagation, any dirty ancestor invalidates the cache.
    pub fn world_position_now(&self, entity: Entity) -> Option<Vec3> {
        let mut cursor = entity;
        loop {
            if self.component::<TransformDirty>(cursor)?.0 {
                return self
                    .world_matrix_from_locals(entity)
                    .map(|world| world.w_axis.truncate());
            }
            match self.parent(cursor) {
                Some(parent) => cursor = parent,
                None => break,
            }
        }
        Some(
            self.component::<GlobalTransform>(entity)?
                .0
                .w_axis
                .truncate(),
        )
    }

    fn world_matrix_from_locals(&self, entity: Entity) -> Option<Mat4> {
        let mut matrix = self.component::<Transform>(entity)?.matrix();
        let mut cursor = entity;
        while let Some(parent) = self.parent(cursor) {
            matrix = self.component::<Transform>(parent)?.matrix() * matrix;
            cursor = parent;
        }
        Some(matrix)
    }

    /// Components can be read without exposing mutable ECS access, so callers
    /// cannot change UUIDs or bypass the hierarchy and dirty-flag invariants.
    pub fn component<T: Component>(&self, entity: Entity) -> Option<Ref<'_, T>> {
        self.world.get::<&T>(entity).ok()
    }

    pub fn set_transform(
        &mut self,
        entity: Entity,
        transform: Transform,
    ) -> Result<(), SceneError> {
        self.set_component(entity, transform)
    }

    pub fn set_tag(&mut self, entity: Entity, tag: Tag) -> Result<(), SceneError> {
        self.set_component(entity, tag)
    }

    pub fn set_camera(
        &mut self,
        entity: Entity,
        camera: CameraComponent,
    ) -> Result<(), SceneError> {
        self.set_component(entity, camera)
    }

    pub fn set_light(&mut self, entity: Entity, light: LightComponent) -> Result<(), SceneError> {
        self.set_component(entity, light)
    }

    pub fn set_environment(
        &mut self,
        entity: Entity,
        environment: EnvironmentComponent,
    ) -> Result<(), SceneError> {
        EnvironmentComponent::validate_intensity(environment.intensity)?;
        self.set_component(entity, environment)
    }

    pub fn set_mesh(&mut self, entity: Entity, mesh: MeshComponent) -> Result<(), SceneError> {
        self.set_component(entity, mesh)
    }

    pub fn set_script(
        &mut self,
        entity: Entity,
        script: ScriptComponent,
    ) -> Result<(), SceneError> {
        self.set_component(entity, script)
    }

    pub fn roots(&self) -> &[Entity] {
        &self.roots
    }

    pub fn children(&self, entity: Entity) -> Option<Ref<'_, Children>> {
        self.component(entity)
    }

    pub fn parent(&self, entity: Entity) -> Option<Entity> {
        parent_of(&self.world, entity)
    }

    /// Append a child to the new parent's children, or to the ordered roots.
    pub fn set_parent(&mut self, child: Entity, parent: Option<Entity>) -> Result<(), SceneError> {
        self.reparent(child, parent, None)
    }

    /// Interpret `index` after taking the child out of its previous sibling list.
    pub fn set_parent_at_index(
        &mut self,
        child: Entity,
        parent: Option<Entity>,
        index: usize,
    ) -> Result<(), SceneError> {
        self.reparent(child, parent, Some(index))
    }

    pub fn remove_parent(&mut self, child: Entity) -> Result<(), SceneError> {
        self.set_parent(child, None)
    }

    fn reparent(
        &mut self,
        child: Entity,
        parent: Option<Entity>,
        index: Option<usize>,
    ) -> Result<(), SceneError> {
        self.check_entity(child)?;
        if let Some(parent) = parent {
            self.check_entity(parent)?;
            if parent == child {
                return Err(SceneError::SelfParent(child));
            }
            let mut ancestor = self.parent(parent);
            while let Some(entity) = ancestor {
                if entity == child {
                    return Err(SceneError::ParentCycle { child, parent });
                }
                ancestor = self.parent(entity);
            }
        }

        let old_parent = self.parent(child);
        let destination_len = match parent {
            None => self.roots.len(),
            Some(parent) => self.children(parent).map_or(0, |children| children.0.len()),
        };
        let len = destination_len - usize::from(old_parent == parent);
        let index = index.unwrap_or(len);
        if index > len {
            return Err(SceneError::SiblingIndex { index, len });
        }

        self.detach_from_siblings(child, old_parent);
        match parent {
            None => self.roots.insert(index, child),
            Some(parent) => {
                if self.children(parent).is_some() {
                    self.world
                        .get::<&mut Children>(parent)
                        .expect("the destination parent has a nonempty child list")
                        .0
                        .insert(index, child);
                } else {
                    self.world
                        .insert_one(parent, Children(vec![child]))
                        .expect("the validated destination parent is alive");
                }
                self.world
                    .insert_one(child, Parent(parent))
                    .expect("the validated child is alive");
            }
        }
        self.mark_dirty(child);
        Ok(())
    }

    fn detach_from_siblings(&mut self, child: Entity, parent: Option<Entity>) {
        if let Some(parent) = parent {
            let empty = {
                let mut children = self
                    .world
                    .get::<&mut Children>(parent)
                    .expect("a child's parent has a nonempty child list");
                remove_sibling(&mut children.0, child);
                children.0.is_empty()
            };
            if empty {
                self.world
                    .remove_one::<Children>(parent)
                    .expect("only the now-empty child list is removed");
            }
            self.world
                .remove_one::<Parent>(child)
                .expect("a child with a parent has a Parent component");
        } else {
            remove_sibling(&mut self.roots, child);
        }
    }

    pub fn despawn_recursive(&mut self, entity: Entity) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        self.detach_from_siblings(entity, self.parent(entity));
        let mut stack = vec![entity];
        while let Some(current) = stack.pop() {
            if let Some(children) = self.children(current) {
                stack.extend_from_slice(&children.0);
            }
            let uuid = self
                .uuid(current)
                .expect("each live scene entity has a UUID");
            self.world
                .despawn(current)
                .expect("the detached subtree contains only live entities");
            self.by_uuid.remove(&uuid);
        }
        Ok(())
    }

    pub fn propagate_transforms(&mut self) {
        self.dirty_roots.clear();
        self.transform_stack.clear();

        // Read flags once to find disjoint dirty branches. This pass never
        // takes mutable component borrows or changes any archetype.
        let world = &self.world;
        self.dirty_roots.extend(
            world
                .query::<(Entity, &TransformDirty)>()
                .iter()
                .filter_map(|(entity, dirty)| {
                    if !dirty.0 {
                        return None;
                    }
                    let mut ancestor = parent_of(world, entity);
                    while let Some(parent) = ancestor {
                        if world
                            .get::<&TransformDirty>(parent)
                            .expect("every live parent has a transform dirty flag")
                            .0
                        {
                            return None;
                        }
                        ancestor = parent_of(world, parent);
                    }
                    Some(entity)
                }),
        );

        for root in self.dirty_roots.iter().copied() {
            let parent_global = parent_of(&self.world, root).map_or(Mat4::IDENTITY, |parent| {
                self.world
                    .get::<&GlobalTransform>(parent)
                    .expect("a live parent has a global transform")
                    .0
            });
            self.transform_stack.push((root, parent_global));
            while let Some((entity, parent_global)) = self.transform_stack.pop() {
                let (local, global, render, dirty) = self
                    .world
                    .query_one_mut::<(
                        &Transform,
                        &mut GlobalTransform,
                        &mut RenderGlobalTransform,
                        &mut TransformDirty,
                    )>(entity)
                    .expect("every entity in a live subtree has all required transforms");
                global.0 = parent_global * local.matrix();
                render.0 = global.0;
                dirty.0 = false;
                let world_matrix = global.0;
                if let Ok(children) = self.world.get::<&Children>(entity) {
                    self.transform_stack
                        .extend(children.0.iter().rev().map(|&child| (child, world_matrix)));
                }
            }
        }
    }

    /// Visit renderable meshes without exposing mutable ECS storage. Rendering
    /// uses the render pose (which may differ from the simulation's global pose).
    pub fn visit_render_meshes(
        &self,
        mut visit: impl FnMut(RenderGlobalTransform, &MeshComponent),
    ) {
        self.visit_indexed_render_meshes(|_, pose, mesh| visit(*pose, mesh));
    }

    /// Visit each renderable mesh with its owning entity and interpolated pose.
    /// Entity iteration follows ECS storage order, not hierarchy order.
    pub fn visit_indexed_render_meshes(
        &self,
        mut visit: impl FnMut(Entity, &RenderGlobalTransform, &MeshComponent),
    ) {
        for (entity, pose, mesh) in self
            .world
            .query::<(Entity, &RenderGlobalTransform, &MeshComponent)>()
            .iter()
        {
            visit(entity, pose, mesh);
        }
    }

    /// First authored camera in ordered depth-first pre-order. The caller
    /// validates the lens and pose; an invalid first camera is not skipped.
    pub fn first_render_camera(
        &self,
        scratch: &mut Vec<Entity>,
    ) -> Option<(RenderGlobalTransform, CameraComponent)> {
        self.find_in_hierarchy(scratch, |entity| {
            let camera = self.component::<CameraComponent>(entity)?;
            let pose = self
                .component::<RenderGlobalTransform>(entity)
                .expect("every scene entity with a camera has a render pose");
            Some((*pose, *camera))
        })
    }

    /// Lights are visited depth-first from the ordered roots, so the first
    /// directional light is chosen independently of ECS archetype order.
    pub fn visit_render_lights(
        &self,
        stack: &mut Vec<Entity>,
        mut visit: impl FnMut(RenderGlobalTransform, &LightComponent),
    ) {
        self.visit_in_hierarchy(stack, |entity| {
            if let Some(light) = self.component::<LightComponent>(entity) {
                let pose = self
                    .component::<RenderGlobalTransform>(entity)
                    .expect("every scene entity with a light has a render pose");
                visit(*pose, &light);
            }
        });
    }

    /// Environments use world directions, and are visited in hierarchy order.
    pub fn visit_render_environments(
        &self,
        stack: &mut Vec<Entity>,
        mut visit: impl FnMut(&EnvironmentComponent),
    ) {
        self.visit_in_hierarchy(stack, |entity| {
            if let Some(environment) = self.component::<EnvironmentComponent>(entity) {
                visit(&environment);
            }
        });
    }

    pub fn has_scripts(&self) -> bool {
        self.world
            .query::<&ScriptComponent>()
            .iter()
            .next()
            .is_some()
    }

    /// Visit scripts in the scene's ordered hierarchy, parent before child.
    /// The caller owns and can reuse the traversal scratch on every tick.
    pub fn visit_scripts(
        &self,
        scratch: &mut Vec<Entity>,
        mut visit: impl FnMut(Uuid, &ScriptComponent),
    ) {
        self.visit_in_hierarchy(scratch, |entity| {
            if let Some(script) = self.component::<ScriptComponent>(entity) {
                let uuid = self
                    .uuid(entity)
                    .expect("every live scene entity has a UUID");
                visit(uuid, &script);
            }
        });
    }

    fn visit_in_hierarchy(&self, stack: &mut Vec<Entity>, mut visit: impl FnMut(Entity)) {
        let _ = self.find_in_hierarchy::<()>(stack, |entity| {
            visit(entity);
            None
        });
    }

    fn find_in_hierarchy<T>(
        &self,
        stack: &mut Vec<Entity>,
        mut find: impl FnMut(Entity) -> Option<T>,
    ) -> Option<T> {
        stack.clear();
        stack.extend(self.roots.iter().rev().copied());
        while let Some(entity) = stack.pop() {
            if let Some(found) = find(entity) {
                stack.clear();
                return Some(found);
            }
            if let Some(children) = self.children(entity) {
                stack.extend(children.0.iter().rev().copied());
            }
        }
        None
    }

    /// Clone registered components and hierarchy, but not derived world poses.
    pub fn clone_scene(&self, registry: &ComponentRegistry) -> Result<Self, SceneError> {
        let mut cloned = Self::new();
        let mut entities = HashMap::with_capacity(self.by_uuid.len());
        for (original, &uuid) in self.world.query::<(Entity, &Uuid)>().iter() {
            let new = cloned.spawn_with_uuid(uuid)?;
            entities.insert(original, new);
            for entry in registry.entries() {
                entry.clone_entity_component(self, original, &mut cloned, new)?;
            }
        }

        // This graph was validated by this Scene when each edge was set.
        // Copy the ordered lists directly; the new world uses only new IDs.
        cloned.roots = self.roots.iter().map(|root| entities[root]).collect();
        for (original, children) in self.world.query::<(Entity, &Children)>().iter() {
            let parent = entities[&original];
            let children: Vec<_> = children.0.iter().map(|child| entities[child]).collect();
            for &child in &children {
                cloned
                    .world
                    .insert_one(child, Parent(parent))
                    .expect("each cloned child was spawned in the first pass");
            }
            cloned
                .world
                .insert_one(parent, Children(children))
                .expect("each cloned parent was spawned in the first pass");
        }
        for &root in &cloned.roots {
            cloned.mark_dirty(root);
        }
        Ok(cloned)
    }

    pub(crate) fn check_entity(&self, entity: Entity) -> Result<(), SceneError> {
        if !self.world.contains(entity) {
            return Err(SceneError::NoSuchEntity(entity));
        }
        Ok(())
    }

    // Only the ordinary components are passed here, by typed setters and by
    // the registered entry functions. Structural/derived components are private to Scene.
    pub(crate) fn set_component<T: Component>(
        &mut self,
        entity: Entity,
        value: T,
    ) -> Result<(), SceneError> {
        self.world
            .insert_one(entity, value)
            .map_err(|_| SceneError::NoSuchEntity(entity))?;
        if TypeId::of::<T>() == TypeId::of::<Transform>() {
            self.mark_dirty(entity);
        }
        Ok(())
    }

    pub(crate) fn remove_component<T: Component>(
        &mut self,
        entity: Entity,
    ) -> Result<(), SceneError> {
        self.check_entity(entity)?;
        if TypeId::of::<T>() == TypeId::of::<Transform>() {
            return Err(SceneError::RequiredComponent("Transform"));
        }
        if self.component::<T>(entity).is_some() {
            self.world
                .remove_one::<T>(entity)
                .expect("the checked component exists on this live entity");
        }
        Ok(())
    }

    fn mark_dirty(&self, entity: Entity) {
        self.world
            .get::<&mut TransformDirty>(entity)
            .expect("every live scene entity has a transform dirty flag")
            .0 = true;
    }
}

fn parent_of(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<&Parent>(entity).ok().map(|parent| parent.0)
}

fn remove_sibling(list: &mut Vec<Entity>, child: Entity) {
    let index = list
        .iter()
        .position(|&sibling| sibling == child)
        .expect("the child appears in exactly one sibling list");
    list.remove(index);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LightKind;
    use engine_assets::AssetServer;
    use glam::{Quat, Vec3};

    fn children_of(scene: &Scene, parent: Entity) -> Vec<Entity> {
        scene
            .children(parent)
            .map(|children| children.0.clone())
            .unwrap_or_default()
    }

    fn read<T: Component + Clone>(scene: &Scene, entity: Entity) -> T {
        (*scene
            .component::<T>(entity)
            .expect("the fixture entity has the requested component"))
        .clone()
    }

    fn assert_transforms(scene: &Scene, entity: Entity, expected: Mat4) {
        assert!(
            read::<GlobalTransform>(scene, entity)
                .0
                .abs_diff_eq(expected, 1e-5)
        );
        assert_eq!(
            read::<GlobalTransform>(scene, entity).0,
            read::<RenderGlobalTransform>(scene, entity).0,
        );
        assert!(!read::<TransformDirty>(scene, entity).0);
    }

    #[test]
    fn render_lights_follow_hierarchy_and_use_the_render_pose() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let root = scene.spawn()?;
        let another_root = scene.spawn()?;
        let child = scene.spawn()?;
        scene.set_parent(child, Some(root))?;
        let light = LightComponent::default();
        for (entity, intensity) in [(another_root, 3.0), (child, 2.0), (root, 1.0)] {
            scene.set_light(entity, LightComponent { intensity, ..light })?;
        }
        let pose = Mat4::from_translation(glam::Vec3::Z);
        scene
            .world
            .get::<&mut RenderGlobalTransform>(child)
            .expect("the fixture child has a render pose")
            .0 = pose;
        let mut traversal = Vec::new();
        let mut visits = Vec::new();
        scene.visit_render_lights(&mut traversal, |pose, light| {
            visits.push((pose.0, light.intensity))
        });
        assert_eq!(
            visits,
            [(Mat4::IDENTITY, 1.0), (pose, 2.0), (Mat4::IDENTITY, 3.0)]
        );
        assert!(traversal.is_empty());
        Ok(())
    }

    #[test]
    fn render_environments_follow_root_and_child_order() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let first = scene.spawn()?;
        let last = scene.spawn()?;
        let child = scene.spawn()?;
        scene.set_parent(child, Some(first))?;
        let assets = AssetServer::new()?;
        let map = assets.procedural_sky();
        for (entity, intensity) in [(last, 3.0), (child, 2.0), (first, 1.0)] {
            scene.set_environment(entity, EnvironmentComponent::new(map, intensity))?;
        }
        let mut stack = Vec::new();
        let mut visits = Vec::new();
        scene.visit_render_environments(&mut stack, |environment| {
            visits.push(environment.intensity)
        });
        assert_eq!(visits, [1.0, 2.0, 3.0]);
        assert!(stack.is_empty());
        Ok(())
    }

    #[test]
    fn spawn_has_required_components_and_duplicate_uuids_do_not_change_scene()
    -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let uuid = Uuid::new_v4();
        let entity = scene.spawn_with_uuid(uuid)?;
        assert_eq!(scene.entity_by_uuid(uuid), Some(entity));
        assert_eq!(scene.uuid(entity), Some(uuid));
        assert_eq!(scene.roots(), &[entity]);
        assert_eq!(read::<Transform>(&scene, entity), Transform::default());
        assert_eq!(read::<GlobalTransform>(&scene, entity).0, Mat4::IDENTITY);
        assert_eq!(
            read::<RenderGlobalTransform>(&scene, entity).0,
            Mat4::IDENTITY
        );
        assert!(read::<TransformDirty>(&scene, entity).0);
        assert!(
            matches!(scene.spawn_with_uuid(uuid), Err(SceneError::DuplicateUuid(v)) if v == uuid)
        );
        assert_eq!(scene.entity_by_uuid(uuid), Some(entity));
        assert_eq!(scene.roots(), &[entity]);
        Ok(())
    }

    #[test]
    fn roots_and_children_keep_exact_insertion_order() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let a = scene.spawn()?;
        let parent = scene.spawn()?;
        let b = scene.spawn()?;
        let c = scene.spawn()?;
        let middle = scene.spawn()?;
        scene.set_parent(b, Some(parent))?;
        scene.set_parent(c, Some(parent))?;
        scene.set_parent_at_index(middle, Some(parent), 1)?;
        assert_eq!(children_of(&scene, parent), [b, middle, c]);
        assert_eq!(scene.roots(), &[a, parent]);
        scene.propagate_transforms();
        scene.set_parent_at_index(b, Some(parent), 2)?;
        assert_eq!(children_of(&scene, parent), [middle, c, b]);
        assert!(read::<TransformDirty>(&scene, b).0);
        assert!(!read::<TransformDirty>(&scene, c).0);
        scene.set_parent_at_index(a, Some(parent), 1)?;
        assert_eq!(children_of(&scene, parent), [middle, a, c, b]);
        assert_eq!(scene.roots(), &[parent]);
        scene.set_parent_at_index(c, None, 0)?;
        scene.remove_parent(b)?;
        scene.set_parent_at_index(a, None, 1)?;
        assert_eq!(scene.roots(), &[c, a, parent, b]);
        scene.remove_parent(middle)?;
        assert_eq!(scene.roots(), &[c, a, parent, b, middle]);
        assert!(scene.children(parent).is_none());
        assert!(scene.parent(middle).is_none());
        scene.set_parent_at_index(c, None, 4)?;
        assert_eq!(scene.roots(), &[a, parent, b, middle, c]);
        Ok(())
    }

    #[test]
    fn invalid_index_cycle_self_parent_and_missing_parent_leave_the_scene_unchanged()
    -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let a = scene.spawn()?;
        let b = scene.spawn()?;
        let c = scene.spawn()?;
        let other = scene.spawn()?;
        let absent = scene.spawn()?;
        scene.despawn_recursive(absent)?;
        scene.set_parent(b, Some(a))?;
        scene.set_parent(c, Some(b))?;
        scene.propagate_transforms();

        assert!(matches!(
            scene.set_parent_at_index(b, Some(a), 1),
            Err(SceneError::SiblingIndex { index: 1, len: 0 })
        ));
        assert!(matches!(
            scene.set_parent_at_index(c, None, 3),
            Err(SceneError::SiblingIndex { index: 3, len: 2 })
        ));
        assert!(matches!(
            scene.set_parent(a, Some(c)),
            Err(SceneError::ParentCycle { .. })
        ));
        assert!(matches!(scene.set_parent(c, Some(c)), Err(SceneError::SelfParent(v)) if v == c));
        assert!(
            matches!(scene.set_parent(c, Some(absent)), Err(SceneError::NoSuchEntity(v)) if v == absent)
        );
        assert_eq!(scene.roots(), &[a, other]);
        assert_eq!(scene.parent(b), Some(a));
        assert_eq!(scene.parent(c), Some(b));
        assert_eq!(children_of(&scene, a), [b]);
        assert_eq!(children_of(&scene, b), [c]);
        for entity in [a, b, c, other] {
            assert!(!read::<TransformDirty>(&scene, entity).0);
        }
        Ok(())
    }

    #[test]
    fn despawn_unlinks_the_subtree_and_forgets_its_uuids() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let root = scene.spawn()?;
        let branch = scene.spawn()?;
        let leaf = scene.spawn()?;
        let other_root = scene.spawn()?;
        let branch_id = scene.uuid(branch).expect("the live branch has a UUID");
        let leaf_id = scene.uuid(leaf).expect("the live leaf has a UUID");
        scene.set_parent(branch, Some(root))?;
        scene.set_parent(leaf, Some(branch))?;
        scene.despawn_recursive(branch)?;
        assert!(scene.children(root).is_none());
        for (id, entity) in [(branch_id, branch), (leaf_id, leaf)] {
            assert!(scene.entity_by_uuid(id).is_none());
            assert!(scene.uuid(entity).is_none());
        }
        assert_eq!(scene.roots(), &[root, other_root]);
        scene.despawn_recursive(root)?;
        assert_eq!(scene.roots(), &[other_root]);
        assert!(matches!(
            scene.despawn_recursive(root),
            Err(SceneError::NoSuchEntity(_))
        ));
        let replacement = scene.spawn_with_uuid(leaf_id)?;
        assert_eq!(scene.entity_by_uuid(leaf_id), Some(replacement));
        assert_ne!(leaf, replacement);
        Ok(())
    }

    #[test]
    fn propagates_translation_rotation_scale_and_syncs_render_pose() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let a = scene.spawn()?;
        let b = scene.spawn()?;
        let c = scene.spawn()?;
        scene.set_parent(b, Some(a))?;
        scene.set_parent(c, Some(b))?;
        let root_pos = Vec3::new(1.0, 2.0, 3.0);
        scene.set_transform(
            a,
            Transform {
                position: root_pos,
                ..Transform::default()
            },
        )?;
        let rot = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        scene.set_transform(
            b,
            Transform {
                rotation: rot,
                ..Transform::default()
            },
        )?;
        let scale = Vec3::new(2.0, 3.0, 4.0);
        scene.set_transform(
            c,
            Transform {
                position: Vec3::X,
                scale,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        let world_b = Mat4::from_rotation_translation(rot, root_pos);
        let world_c = Mat4::from_scale_rotation_translation(scale, rot, root_pos + Vec3::Y);
        assert_transforms(&scene, a, Mat4::from_translation(root_pos));
        assert_transforms(&scene, b, world_b);
        assert_transforms(&scene, c, world_c);
        assert!(
            read::<GlobalTransform>(&scene, c)
                .0
                .transform_point3(Vec3::Y)
                .abs_diff_eq(root_pos + Vec3::Y - 3.0 * Vec3::X, 1e-5)
        );
        // A second pass must use the already-computed parent pose for a dirty grandchild.
        scene.set_transform(
            c,
            Transform {
                position: Vec3::Y,
                ..Transform::default()
            },
        )?;
        assert!(!read::<TransformDirty>(&scene, b).0);
        scene.propagate_transforms();
        assert_transforms(&scene, b, world_b);
        assert_transforms(
            &scene,
            c,
            Mat4::from_rotation_translation(rot, root_pos - Vec3::X),
        );
        // Reparenting changes world pose without changing the child's local transform.
        scene.remove_parent(c)?;
        scene.propagate_transforms();
        assert_transforms(&scene, c, Mat4::from_translation(Vec3::Y));
        Ok(())
    }

    #[test]
    fn propagation_does_not_revisit_a_clean_subtree() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let parent = scene.spawn()?;
        let clean = scene.spawn()?;
        let dirty = scene.spawn()?;
        scene.set_parent(clean, Some(parent))?;
        scene.set_parent(dirty, Some(parent))?;
        scene.propagate_transforms();
        let marker = Mat4::from_translation(Vec3::splat(999.0));
        scene
            .world
            .get::<&mut GlobalTransform>(clean)
            .expect("the clean fixture has a global transform")
            .0 = marker;
        scene.set_transform(
            dirty,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        assert_eq!(read::<GlobalTransform>(&scene, clean).0, marker);
        assert_eq!(
            read::<RenderGlobalTransform>(&scene, clean).0,
            Mat4::IDENTITY
        );
        assert_transforms(&scene, dirty, Mat4::from_translation(Vec3::X));
        // A now-dirty ancestor visits both children, including the one not individually dirty.
        scene.set_transform(
            parent,
            Transform {
                position: Vec3::Z,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        assert_transforms(&scene, clean, Mat4::from_translation(Vec3::Z));
        assert_transforms(&scene, dirty, Mat4::from_translation(Vec3::X + Vec3::Z));
        Ok(())
    }

    #[test]
    fn clone_preserves_uuids_authored_components_hierarchy_and_world_poses()
    -> Result<(), SceneError> {
        let assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let removed = scene.spawn()?;
        scene.despawn_recursive(removed)?;
        let root = scene.spawn()?;
        let first = scene.spawn()?;
        let second = scene.spawn()?;
        let another_root = scene.spawn()?;
        scene.set_parent(first, Some(root))?;
        scene.set_parent_at_index(second, Some(root), 0)?;
        scene.set_parent_at_index(another_root, None, 0)?;
        scene.set_tag(root, Tag("Root".into()))?;
        scene.set_camera(
            root,
            CameraComponent {
                near: 0.5,
                ..CameraComponent::default()
            },
        )?;
        scene.set_camera(second, CameraComponent::default())?;
        scene.set_light(
            root,
            LightComponent {
                kind: LightKind::Point { range: 5.0 },
                color: Vec3::new(0.5, 0.3, 0.2),
                intensity: 42.0,
            },
        )?;
        scene.set_mesh(
            root,
            MeshComponent {
                source_mesh_path: Some("old/asset.glb#part".into()),
                ..MeshComponent::new(assets.missing_mesh(), assets.missing_material())
            },
        )?;
        scene.set_transform(
            root,
            Transform {
                position: Vec3::Z,
                ..Transform::default()
            },
        )?;
        scene.set_transform(
            second,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        let mut cloned = scene.clone_scene(&registry)?;
        let clone_of = |clone: &Scene, original| {
            let uuid = scene.uuid(original).expect("the source entity has a UUID");
            let copy = clone
                .entity_by_uuid(uuid)
                .expect("each source UUID maps to a cloned entity");
            assert_eq!(clone.uuid(copy), Some(uuid));
            copy
        };
        let r = clone_of(&cloned, root);
        let a = clone_of(&cloned, first);
        let b = clone_of(&cloned, second);
        let other = clone_of(&cloned, another_root);
        assert_eq!(cloned.roots(), &[other, r]);
        assert_eq!(children_of(&cloned, r), [b, a]);
        assert_eq!(cloned.parent(a), Some(r));
        assert_eq!(cloned.parent(b), Some(r));
        assert_eq!(cloned.parent(other), None);
        assert!(read::<TransformDirty>(&cloned, r).0);
        assert_eq!(read::<GlobalTransform>(&cloned, r).0, Mat4::IDENTITY);
        let context = crate::SerializeContext { assets: &assets };
        cloned.propagate_transforms();
        for (src, dst) in [(root, r), (second, b), (first, a), (another_root, other)] {
            for entry in registry.entries() {
                assert_eq!(
                    entry.serialize_entity(&scene, src, &context)?,
                    entry.serialize_entity(&cloned, dst, &context)?
                );
            }
            assert_transforms(&cloned, dst, read::<GlobalTransform>(&scene, src).0);
        }
        assert_eq!(
            read::<MeshComponent>(&scene, root),
            read::<MeshComponent>(&cloned, r)
        );
        Ok(())
    }
    #[test]
    fn scripts_visit_parents_before_children_and_stable_siblings() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        assert!(!scene.has_scripts());
        let child = scene.spawn_with_uuid(Uuid::from_u128(1))?;
        let sibling = scene.spawn_with_uuid(Uuid::from_u128(2))?;
        let other_root = scene.spawn_with_uuid(Uuid::from_u128(3))?;
        let parent = scene.spawn_with_uuid(Uuid::from_u128(4))?;
        scene.set_parent(child, Some(parent))?;
        scene.set_parent_at_index(sibling, Some(parent), 0)?;
        scene.set_parent_at_index(parent, None, 0)?;
        for (entity, path) in [
            (parent, "scripts/parent.luau"),
            (child, "scripts/child.luau"),
            (sibling, "../authored-but-invalid.luau"),
            (other_root, "scripts/other.luau"),
        ] {
            scene.set_script(entity, ScriptComponent { path: path.into() })?;
        }
        assert!(scene.has_scripts());
        let mut scratch = vec![child]; // Must not leak entries from a prior visit.
        let mut seen = Vec::new();
        scene.visit_scripts(&mut scratch, |uuid, script| {
            seen.push((uuid, script.path.clone()))
        });
        assert_eq!(
            seen,
            [
                (Uuid::from_u128(4), "scripts/parent.luau".into()),
                (Uuid::from_u128(2), "../authored-but-invalid.luau".into()),
                (Uuid::from_u128(1), "scripts/child.luau".into()),
                (Uuid::from_u128(3), "scripts/other.luau".into()),
            ]
        );
        assert!(scratch.is_empty());
        scene.despawn_recursive(parent)?;
        scene.despawn_recursive(other_root)?;
        assert!(!scene.has_scripts());
        Ok(())
    }

    #[test]
    fn name_lookup_is_exact_and_only_sees_live_tagged_entities() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let later_uuid = Uuid::from_u128(9);
        let earlier_uuid = Uuid::from_u128(2);
        let older_entity = scene.spawn_with_uuid(later_uuid)?;
        let newer_entity = scene.spawn_with_uuid(earlier_uuid)?;
        scene.set_tag(older_entity, Tag("Bullet".into()))?;
        assert_eq!(scene.find_by_name("bullet"), None);
        assert_eq!(scene.find_by_name("Bullet"), Some(later_uuid));
        scene.set_tag(newer_entity, Tag("Bullet".into()))?;
        assert_eq!(scene.find_by_name("Bullet"), Some(earlier_uuid));
        scene.despawn_recursive(newer_entity)?;
        assert_eq!(scene.find_by_name("Bullet"), Some(later_uuid));
        scene.despawn_recursive(older_entity)?;
        assert_eq!(scene.find_by_name("Bullet"), None);
        Ok(())
    }

    #[test]
    fn world_position_reads_dirty_ancestors_and_never_the_interpolated_pose()
    -> Result<(), SceneError> {
        use crate::RigidBodyComponent;
        use glam::Quat;

        let mut scene = Scene::new();
        let root = scene.spawn()?;
        let parent = scene.spawn()?;
        let child = scene.spawn()?;
        scene.set_parent(parent, Some(root))?;
        scene.set_parent(child, Some(parent))?;
        scene.set_transform(
            parent,
            Transform {
                position: Vec3::Y * 2.0,
                ..Transform::default()
            },
        )?;
        scene.set_transform(
            child,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        scene.set_rigid_body(root, RigidBodyComponent::default())?;
        scene.propagate_transforms();
        scene.snapshot_physics_transforms();
        assert_eq!(
            scene.world_position_now(child),
            Some(Vec3::new(1.0, 2.0, 0.0))
        );
        let root_pose = Transform {
            position: Vec3::new(3.0, 4.0, 5.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::new(2.0, 3.0, 4.0),
        };
        scene.set_transform(root, root_pose)?;
        assert_eq!(
            scene
                .component::<GlobalTransform>(child)
                .expect("a live child has a cached global pose")
                .0
                .w_axis
                .truncate(),
            Vec3::new(1.0, 2.0, 0.0)
        );
        let expected = Vec3::new(3.0, 10.0, 3.0);
        assert!(
            scene
                .world_position_now(child)
                .is_some_and(|p| p.abs_diff_eq(expected, 1e-6))
        );

        scene.propagate_transforms();
        scene.update_render_transforms(0.0);
        let visible = scene
            .component::<RenderGlobalTransform>(child)
            .expect("a live child has a render pose")
            .0
            .w_axis
            .truncate();
        assert!(!visible.abs_diff_eq(expected, 1e-6));
        assert!(
            scene
                .world_position_now(child)
                .is_some_and(|p| p.abs_diff_eq(expected, 1e-6))
        );

        scene.set_transform(
            child,
            Transform {
                position: Vec3::Z,
                ..Transform::default()
            },
        )?;
        assert!(
            scene
                .world_position_now(child)
                .is_some_and(|p| p.abs_diff_eq(Vec3::new(7.0, 10.0, 5.0), 1e-6))
        );
        scene.despawn_recursive(root)?;
        assert!(scene.world_position_now(child).is_none());
        Ok(())
    }
    #[test]
    fn first_camera_reads_interpolated_pose_in_hierarchy_preorder() -> Result<(), SceneError> {
        use crate::RigidBodyComponent;

        let mut scene = Scene::new();
        let later_root = scene.spawn()?;
        let sibling = scene.spawn()?;
        let first_camera = scene.spawn()?;
        let first_branch = scene.spawn()?;
        let root = scene.spawn()?;
        let mut scratch = vec![later_root];
        assert!(scene.first_render_camera(&mut scratch).is_none());
        assert!(scratch.is_empty());
        scene.set_parent_at_index(root, None, 0)?;
        scene.set_parent(sibling, Some(root))?;
        scene.set_parent_at_index(first_branch, Some(root), 0)?;
        scene.set_parent(first_camera, Some(first_branch))?;
        scene.set_camera(later_root, CameraComponent::default())?;
        scene.set_camera(sibling, CameraComponent::default())?;
        let lens = CameraComponent {
            ev100: 8.0,
            ..CameraComponent::default()
        };
        scene.set_camera(first_camera, lens)?;
        scene.set_transform(
            first_branch,
            Transform {
                position: Vec3::Y,
                ..Transform::default()
            },
        )?;
        scene.set_transform(
            first_camera,
            Transform {
                position: Vec3::Z,
                ..Transform::default()
            },
        )?;
        scene.set_rigid_body(root, RigidBodyComponent::default())?;
        scene.propagate_transforms();
        scene.snapshot_physics_transforms();
        scene.set_transform(
            root,
            Transform {
                position: Vec3::X * 8.0,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        scene.update_render_transforms(0.25);

        let (render, found) = scene
            .first_render_camera(&mut scratch)
            .expect("the earliest camera is nested in the first root");
        assert_eq!(found, lens);
        assert_eq!(render.0.w_axis.truncate(), Vec3::new(2.0, 1.0, 1.0));
        assert_eq!(
            scene.world_position_now(first_camera),
            Some(Vec3::new(8.0, 1.0, 1.0))
        );
        assert!(scratch.is_empty());

        // A camera on the root itself wins over its descendants, even if its
        // parameters are invalid; scene traversal does not validate the lens.
        let invalid_lens = CameraComponent { near: 0.0, ..lens };
        scene.set_camera(root, invalid_lens)?;
        let (render, found) = scene
            .first_render_camera(&mut scratch)
            .expect("the root camera precedes all its descendants");
        assert_eq!(found, invalid_lens);
        assert_eq!(render.0.w_axis.truncate(), Vec3::X * 2.0);
        Ok(())
    }

    #[test]
    fn indexed_render_meshes_expose_the_owning_entity_and_same_pose() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        assert_eq!(scene.entity_count(), 0);
        let entity = scene.spawn()?;
        let parent = scene.spawn()?;
        let unrelated = scene.spawn()?;
        scene.set_parent(entity, Some(parent))?;
        let assets = AssetServer::new()?;
        let mesh = MeshComponent::new(assets.missing_mesh(), assets.missing_material());
        scene.set_mesh(entity, mesh.clone())?;
        scene.set_transform(
            parent,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::Z,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        assert_eq!(scene.entity_count(), 3);
        let expected_pose = RenderGlobalTransform(Mat4::from_translation(Vec3::X + Vec3::Z));
        let mut indexed = Vec::new();
        scene.visit_indexed_render_meshes(|entity, pose, mesh| {
            indexed.push((entity, *pose, mesh.clone()))
        });
        assert_eq!(indexed, [(entity, expected_pose, mesh.clone())]);
        let mut unindexed = Vec::new();
        scene.visit_render_meshes(|pose, mesh| unindexed.push((pose, mesh.clone())));
        assert_eq!(unindexed, [(expected_pose, mesh)]);

        scene.despawn_recursive(unrelated)?;
        assert_eq!(scene.entity_count(), 2);
        scene.despawn_recursive(parent)?;
        assert_eq!(scene.entity_count(), 0);
        Ok(())
    }
}
