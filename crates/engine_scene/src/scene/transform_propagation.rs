use glam::{Mat4, Vec3};
use hecs::PreparedQuery;

use super::Scene;
use crate::{
    Children, Entity, GlobalTransform, Parent, RenderGlobalTransform, Transform, TransformDirty,
};

type AncestryQuery = (&'static TransformDirty, Option<&'static Parent>);
type WorldPoseQuery = (
    &'static Transform,
    &'static mut GlobalTransform,
    &'static mut RenderGlobalTransform,
    &'static mut TransformDirty,
    Option<&'static Parent>,
    Option<&'static Children>,
);

/// Cache query state and per-archetype fetch storage so each frame only
/// refreshes the component columns; a fresh hecs View allocates this storage.
#[derive(Default)]
pub(super) struct TransformQueries {
    ancestry: PreparedQuery<AncestryQuery>,
    world_pose: PreparedQuery<WorldPoseQuery>,
}

// SAFETY: For these concrete built-in component queries, hecs 0.11.2 stores
// archetype indices and raw fetch pointers. No pointer is read through a
// stale borrow: hecs refreshes all fetches from the supplied world before
// producing a view, and dropping the cache drops only its metadata.
unsafe impl Send for TransformQueries {}
// SAFETY: No operation accesses the cache through a shared Scene borrow;
// preparing a view requires exclusive access to the cache and Scene.
unsafe impl Sync for TransformQueries {}

impl Scene {
    pub fn propagate_transforms(&mut self) {
        self.restore_bone_attachments();
        self.dirty_roots.clear();
        self.transform_stack.clear();

        // The bulk query scans the dirty column without random access.
        // Prepare one view for all parent/dirty lookups rather than borrowing
        // the parent and dirty components independently at every ancestor.
        {
            let mut ancestors = self.transform_queries.ancestry.query(&self.world);
            let ancestors = ancestors.view();
            self.dirty_roots.extend(
                self.world
                    .query::<(Entity, &TransformDirty)>()
                    .iter()
                    .filter_map(|(entity, dirty)| {
                        if !dirty.0 {
                            return None;
                        }
                        let (_, mut parent) = ancestors
                            .get(entity)
                            .expect("every live entity has a transform dirty flag");
                        while let Some(&Parent(ancestor)) = parent {
                            let (ancestor_dirty, ancestor_parent) = ancestors
                                .get(ancestor)
                                .expect("every live ancestor has a transform dirty flag");
                            if ancestor_dirty.0 {
                                return None;
                            }
                            parent = ancestor_parent;
                        }
                        Some(entity)
                    }),
            );
        }

        if self.dirty_roots.is_empty() {
            return;
        }
        let mut poses = self.transform_queries.world_pose.view_mut(&mut self.world);

        for root in self.dirty_roots.iter().copied() {
            let (_, _, _, _, parent, _) = poses
                .get_mut(root)
                .expect("a dirty root has all required transforms");
            let parent = parent.map(|parent| parent.0);
            let parent_world = parent.map_or(Mat4::IDENTITY, |entity| {
                let (_, global, _, _, _, _) = poses
                    .get_mut(entity)
                    .expect("a live parent has a global transform");
                global.0
            });
            self.transform_stack.push((root, parent_world));
            while let Some((entity, parent_world)) = self.transform_stack.pop() {
                let (local, global, render, dirty, _, children) = poses
                    .get_mut(entity)
                    .expect("every live entity in a subtree has all required transforms");
                let world = parent_world * local.matrix();
                global.0 = world;
                render.0 = world;
                dirty.0 = false;
                if let Some(children) = children {
                    self.transform_stack
                        .extend(children.0.iter().rev().map(|&child| (child, world)));
                }
            }
        }
    }

    /// Predict the render position after local edits made since interpolation.
    /// A clean parent can already have an interpolated pose, so it must not
    /// be replaced by its authoritative transform when a child is edited.
    pub fn render_position_after_edits(&self, entity: Entity) -> Option<Vec3> {
        let mut cursor = entity;
        let mut highest_dirty = None;
        loop {
            if self.component::<TransformDirty>(cursor)?.0 {
                highest_dirty = Some(cursor);
            }
            let Some(parent) = self.parent(cursor) else {
                break;
            };
            cursor = parent;
        }
        let Some(highest_dirty) = highest_dirty else {
            return Some(
                self.component::<RenderGlobalTransform>(entity)?
                    .0
                    .w_axis
                    .truncate(),
            );
        };
        let mut position = Vec3::ZERO;
        let mut cursor = entity;
        loop {
            position = self
                .component::<Transform>(cursor)?
                .matrix()
                .transform_point3(position);
            if cursor == highest_dirty {
                break;
            }
            cursor = self.parent(cursor)?;
        }
        match self.parent(highest_dirty) {
            Some(parent) => Some(
                self.component::<RenderGlobalTransform>(parent)?
                    .0
                    .transform_point3(position),
            ),
            None => Some(position),
        }
    }

    /// Propagate only the branches changed since interpolation. Edited physics
    /// roots have already been marked for teleport by the pose setter.
    /// Untouched roots and siblings retain their already interpolated poses.
    pub fn propagate_edits_after_interpolation(&mut self, edits: &[Entity]) {
        if edits.is_empty() {
            return;
        }
        // A late edit can change the normal hierarchy pose of an attached
        // entity. Discard its previous visual override before applying edits
        // so the later attachment pass captures the updated normal pose.
        self.restore_bone_attachments();
        self.transform_stack.clear();
        let mut poses = self.transform_queries.world_pose.view_mut(&mut self.world);
        for &entity in edits {
            let Some((_, _, _, dirty, parent, _)) = poses.get_mut(entity) else {
                continue; // A later command may have destroyed this entity.
            };
            if !dirty.0 {
                continue; // Includes duplicates and descendants already visited.
            }
            let mut root = entity;
            let mut cursor = parent.copied();
            while let Some(Parent(ancestor)) = cursor {
                let (_, _, _, dirty, parent, _) = poses
                    .get_mut(ancestor)
                    .expect("a live ancestor has a transform");
                if dirty.0 {
                    root = ancestor;
                }
                cursor = parent.copied();
            }
            let (_, _, _, _, parent, _) = poses
                .get_mut(root)
                .expect("a live dirty root has a transform");
            let parent = parent.copied();
            let parent_world = parent.map_or(Mat4::IDENTITY, |Parent(entity)| {
                let (_, global, _, _, _, _) = poses
                    .get_mut(entity)
                    .expect("a live parent has a global transform");
                global.0
            });
            self.transform_stack.push((root, parent_world));
            while let Some((entity, parent_world)) = self.transform_stack.pop() {
                let (local, _, _, _, parent, _) =
                    poses.get_mut(entity).expect("a live child has a transform");
                let local = local.matrix();
                let parent = parent.copied();
                let parent_render = parent.map_or(Mat4::IDENTITY, |Parent(entity)| {
                    let (_, _, render, _, _, _) = poses
                        .get_mut(entity)
                        .expect("a live parent has a render transform");
                    render.0
                });
                let (_, global, render, dirty, _, children) = poses
                    .get_mut(entity)
                    .expect("a live child has world and render transforms");
                let world = parent_world * local;
                global.0 = world;
                render.0 = parent_render * local;
                dirty.0 = false;
                if let Some(children) = children {
                    self.transform_stack
                        .extend(children.0.iter().rev().map(|&child| (child, world)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::parent_of;
    use super::*;
    use crate::{SceneError, Tag};
    use glam::{Quat, Vec3};

    fn require_send_sync<T: Send + Sync>() {}

    #[test]
    fn prepared_queries_preserve_scene_thread_traits() {
        require_send_sync::<Scene>();
    }

    fn transform(index: usize) -> Transform {
        let index = index as f32;
        Transform {
            position: Vec3::new(index * 0.7, 1.0, index * -0.25),
            rotation: Quat::from_rotation_z(index * 0.12),
            scale: Vec3::new(0.95, 1.02, 1.0),
        }
    }

    fn fixture() -> Result<(Scene, Vec<Entity>), SceneError> {
        let mut scene = Scene::new();
        let entities = (0..24)
            .map(|i| {
                let entity = scene.spawn()?;
                scene.set_transform(entity, transform(i))?;
                if i.is_multiple_of(3) {
                    scene.set_tag(entity, Tag(i.to_string()))?;
                }
                Ok(entity)
            })
            .collect::<Result<Vec<_>, SceneError>>()?;

        // Two deep chains plus an unrelated clean root.
        for i in (1..13).chain(14..23) {
            scene.set_parent(entities[i], Some(entities[i - 1]))?;
        }
        Ok((scene, entities))
    }

    fn equivalent(
        actual: &mut Scene,
        reference: &mut Scene,
        actual_entities: &[Entity],
        reference_entities: &[Entity],
    ) {
        actual.propagate_transforms();
        reference.propagate_reference();
        for (&a, &b) in actual_entities.iter().zip(reference_entities) {
            assert_eq!(
                actual.component::<GlobalTransform>(a).as_deref(),
                reference.component::<GlobalTransform>(b).as_deref()
            );
            assert_eq!(
                actual.component::<RenderGlobalTransform>(a).as_deref(),
                reference.component::<RenderGlobalTransform>(b).as_deref()
            );
            assert_eq!(
                actual.component::<TransformDirty>(a).as_deref(),
                reference.component::<TransformDirty>(b).as_deref()
            );
        }
    }

    #[test]
    fn prepared_views_match_legacy_after_deep_reparent_and_deletion() -> Result<(), SceneError> {
        let (mut actual, mut a) = fixture()?;
        let (mut reference, mut b) = fixture()?;
        equivalent(&mut actual, &mut reference, &a, &b);

        for (scene, entities) in [(&mut actual, &a), (&mut reference, &b)] {
            // Dirty descendant of a clean chain; the second root's override
            // proves an unrelated render transform is not overwritten.
            scene.set_transform(entities[10], transform(40))?;
            scene
                .world
                .get::<&mut RenderGlobalTransform>(entities[23])
                .expect("the independent live root has a render transform")
                .0 = Mat4::from_translation(Vec3::new(44.0, 55.0, 66.0));
        }
        equivalent(&mut actual, &mut reference, &a, &b);

        for (scene, entities) in [(&mut actual, &a), (&mut reference, &b)] {
            scene.set_parent(entities[6], Some(entities[21]))?;
            scene.set_transform(entities[13], transform(41))?;
            scene.set_transform(entities[9], transform(42))?;
            scene.set_tag(entities[8], Tag("attached".into()))?;
        }
        equivalent(&mut actual, &mut reference, &a, &b);

        for (scene, entities) in [(&mut actual, &mut a), (&mut reference, &mut b)] {
            // Deleting a subtree changes storage order, then the next spawn
            // may reuse a freed slot even though old handles are still tested.
            scene.despawn_recursive(entities[9])?;
            scene.set_parent(entities[6], Some(entities[1]))?;
            let spawned = scene.spawn()?;
            scene.set_parent(spawned, Some(entities[20]))?;
            scene.set_transform(spawned, transform(43))?;
            entities.push(spawned);
        }
        equivalent(&mut actual, &mut reference, &a, &b);
        equivalent(&mut actual, &mut reference, &a, &b);
        Ok(())
    }

    impl Scene {
        fn propagate_reference(&mut self) {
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
    }
}
