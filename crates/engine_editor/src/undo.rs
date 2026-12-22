//! UUID-based editor history. The scene is changed by the editor first; history
//! stores already-applied commands as portable component values, never handles.

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetPath, AssetServer};
use engine_scene::{
    ComponentEntry, ComponentRegistry, DeserializeContext, Entity, Scene, SerializeContext,
    Transform, Uuid,
};
use ron::Value;

const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub(crate) parent: Option<Uuid>,
    pub(crate) index: usize,
}

impl Placement {
    pub(crate) fn capture(scene: &Scene, uuid: Uuid) -> Result<Self> {
        let entity = entity_for(scene, uuid)?;
        let (parent, index) = if let Some(parent) = scene.parent(entity) {
            let children = scene
                .children(parent)
                .context("a parent must list its children")?;
            (
                Some(uuid_for(scene, parent)?),
                index_of(scene, &children.0, entity)?,
            )
        } else {
            (None, index_of(scene, scene.roots(), entity)?)
        };
        Ok(Self { parent, index })
    }
}

fn index_of(scene: &Scene, siblings: &[Entity], entity: Entity) -> Result<usize> {
    siblings
        .iter()
        .filter(|&&other| scene.equipment_visual_owner(other).is_none())
        .position(|&other| other == entity)
        .context("an entity must appear once in its sibling list")
}

pub(crate) fn place_entity(scene: &mut Scene, uuid: Uuid, placement: Placement) -> Result<()> {
    let entity = entity_for(scene, uuid)?;
    let parent = placement
        .parent
        .map(|id| entity_for(scene, id))
        .transpose()?;
    // History records authored sibling indices. Visible equipment geometry
    // may appear or disappear between the edit and its Undo or Redo.
    let index = {
        let children = parent.and_then(|parent| scene.children(parent));
        let siblings = match parent {
            Some(_) => children
                .as_ref()
                .map_or(&[] as &[Entity], |children| &children.0),
            None => scene.roots(),
        };
        let mut index = None;
        let mut authored_count = 0;
        let mut end = 0;
        for (raw, &sibling) in siblings
            .iter()
            .filter(|&&sibling| sibling != entity)
            .enumerate()
        {
            if scene.equipment_visual_owner(sibling).is_none() {
                if authored_count == placement.index {
                    index = Some(raw);
                    break;
                }
                authored_count += 1;
                end = raw + 1;
            }
        }
        ensure!(
            placement.index <= authored_count,
            "saved authored sibling index is out of range"
        );
        index.unwrap_or(end)
    };
    scene.set_parent_at_index(entity, parent, index)?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReparentState {
    pub(crate) placement: Placement,
    pub(crate) local: Transform,
}

impl ReparentState {
    pub(crate) fn capture(scene: &Scene, uuid: Uuid) -> Result<Self> {
        let placement = Placement::capture(scene, uuid)?;
        let local = *scene
            .component::<Transform>(entity_for(scene, uuid)?)
            .context("a live entity has a local transform")?;
        Ok(Self { placement, local })
    }

    fn apply(self, scene: &mut Scene, uuid: Uuid) -> Result<()> {
        // Resolve/validate the placement before touching the stored local pose.
        place_entity(scene, uuid, self.placement)?;
        scene.set_transform(entity_for(scene, uuid)?, self.local)?;
        Ok(())
    }
}

#[derive(Debug)]
struct NodeSnapshot {
    uuid: Uuid,
    parent: Option<Uuid>,
    components: Vec<(&'static str, Value)>,
}

#[derive(Debug)]
pub(crate) struct SubtreeSnapshot {
    placement: Placement,
    // The first record is the root; every other record follows its parent.
    nodes: Vec<NodeSnapshot>,
}

impl SubtreeSnapshot {
    pub(crate) fn capture(
        scene: &Scene,
        assets: &AssetServer,
        registry: &ComponentRegistry,
        root: Uuid,
    ) -> Result<Self> {
        let placement = Placement::capture(scene, root)?;
        let context = SerializeContext { assets };
        let mut todo = vec![(entity_for(scene, root)?, None)];
        let mut nodes = Vec::new();
        while let Some((entity, parent)) = todo.pop() {
            if scene.equipment_visual_owner(entity).is_some() {
                continue;
            }
            let uuid = uuid_for(scene, entity)?;
            let mut components = Vec::new();
            for entry in registry.entries() {
                if let Some(value) = entry.serialize_entity(scene, entity, &context)? {
                    components.push((entry.type_name(), value));
                }
            }
            nodes.push(NodeSnapshot {
                uuid,
                parent,
                components,
            });
            if let Some(children) = scene.children(entity) {
                todo.extend(children.0.iter().rev().map(|&child| (child, Some(uuid))));
            }
        }
        Ok(Self { placement, nodes })
    }

    fn root(&self) -> Uuid {
        self.nodes
            .first()
            .expect("a subtree snapshot includes its root")
            .uuid
    }

    fn remove(&self, scene: &mut Scene) -> Result<()> {
        scene.despawn_recursive(entity_for(scene, self.root())?)?;
        Ok(())
    }

    fn restore(
        &self,
        scene: &mut Scene,
        assets: &mut AssetServer,
        registry: &ComponentRegistry,
    ) -> Result<()> {
        for node in &self.nodes {
            ensure!(
                scene.entity_by_uuid(node.uuid).is_none(),
                "cannot restore an existing entity: {}",
                node.uuid
            );
        }
        if let Some(parent) = self.placement.parent {
            entity_for(scene, parent)?;
        }

        let result = (|| {
            for node in &self.nodes {
                let entity = scene.spawn_with_uuid(node.uuid)?;
                if let Some(parent) = node.parent {
                    scene.set_parent(entity, Some(entity_for(scene, parent)?))?;
                }
                for (component, value) in &node.components {
                    deserialize_component(scene, assets, registry, node.uuid, component, value)?;
                }
            }
            place_entity(scene, self.root(), self.placement)
        })();

        if result.is_err() {
            // All of these UUIDs were absent before the operation. Walk in
            // reverse so even nodes that failed to attach are removed.
            for node in self.nodes.iter().rev() {
                if let Some(entity) = scene.entity_by_uuid(node.uuid) {
                    scene.despawn_recursive(entity)?;
                }
            }
        }
        result
    }
}

pub(crate) fn serialize_component(
    scene: &Scene,
    assets: &AssetServer,
    registry: &ComponentRegistry,
    entity: Uuid,
    component: &str,
) -> Result<Option<Value>> {
    let entity = entity_for(scene, entity)?;
    Ok(entry_for(registry, component)?.serialize_entity(
        scene,
        entity,
        &SerializeContext { assets },
    )?)
}

pub(crate) fn deserialize_component(
    scene: &mut Scene,
    assets: &mut AssetServer,
    registry: &ComponentRegistry,
    entity: Uuid,
    component: &str,
    value: &Value,
) -> Result<()> {
    let entity = entity_for(scene, entity)?;
    entry_for(registry, component)?.deserialize_into(
        scene,
        entity,
        value,
        &mut DeserializeContext::new(assets),
    )?;
    Ok(())
}

fn remove_component(
    scene: &mut Scene,
    registry: &ComponentRegistry,
    entity: Uuid,
    component: &str,
) -> Result<()> {
    let entity = entity_for(scene, entity)?;
    entry_for(registry, component)?.remove(scene, entity)?;
    Ok(())
}

fn entity_for(scene: &Scene, uuid: Uuid) -> Result<Entity> {
    scene
        .entity_by_uuid(uuid)
        .with_context(|| format!("entity not found: {uuid}"))
}

fn uuid_for(scene: &Scene, entity: Entity) -> Result<Uuid> {
    scene
        .uuid(entity)
        .with_context(|| format!("missing UUID for entity {entity:?}"))
}

fn entry_for<'a>(registry: &'a ComponentRegistry, name: &str) -> Result<&'a ComponentEntry> {
    registry
        .get(name)
        .with_context(|| format!("unknown component: {name}"))
}

#[derive(Debug)]
pub(crate) enum EditorCommand {
    TerrainStroke {
        change: crate::terrain::StrokeUndo,
    },
    Document {
        change: Box<crate::prefab_editor::DocumentUndo>,
    },
    CreateEntity {
        subtree: SubtreeSnapshot,
    },
    DeleteEntity {
        subtree: SubtreeSnapshot,
    },
    ReparentEntity {
        entity: Uuid,
        before: ReparentState,
        after: ReparentState,
    },
    AddComponent {
        entity: Uuid,
        component: &'static str,
        value: Value,
    },
    RemoveComponent {
        entity: Uuid,
        component: &'static str,
        value: Value,
    },
    WaypointLinks {
        changes: Vec<crate::waypoints::LinkChange>,
    },
    PlacementTransforms {
        changes: Vec<crate::placement::TransformChange>,
    },
    ModifyComponent {
        entity: Uuid,
        component: &'static str,
        before: Value,
        after: Value,
    },
}

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

impl EditorCommand {
    fn apply(
        &self,
        direction: Direction,
        scene: &mut Scene,
        assets: &mut AssetServer,
        registry: &ComponentRegistry,
    ) -> Result<()> {
        use Direction::{Redo, Undo};
        match (self, direction) {
            (Self::TerrainStroke { change }, direction) => {
                change.apply(assets, matches!(direction, Redo))
            }
            (Self::WaypointLinks { changes }, direction) => {
                crate::waypoints::apply_links(scene, changes, matches!(direction, Redo))
            }
            (Self::PlacementTransforms { changes }, direction) => {
                crate::placement::apply_transforms(scene, changes, matches!(direction, Redo))
            }
            (Self::Document { change }, direction) => {
                change.apply(matches!(direction, Redo), scene, assets, registry)
            }
            (Self::CreateEntity { subtree }, Redo) | (Self::DeleteEntity { subtree }, Undo) => {
                subtree.restore(scene, assets, registry)
            }
            (Self::CreateEntity { subtree }, Undo) | (Self::DeleteEntity { subtree }, Redo) => {
                subtree.remove(scene)
            }
            (
                Self::ReparentEntity {
                    entity,
                    before,
                    after,
                },
                direction,
            ) => match direction {
                Undo => before,
                Redo => after,
            }
            .apply(scene, *entity),
            (
                Self::AddComponent {
                    entity,
                    component,
                    value,
                },
                Redo,
            )
            | (
                Self::RemoveComponent {
                    entity,
                    component,
                    value,
                },
                Undo,
            ) => deserialize_component(scene, assets, registry, *entity, component, value),
            (
                Self::AddComponent {
                    entity, component, ..
                },
                Undo,
            )
            | (
                Self::RemoveComponent {
                    entity, component, ..
                },
                Redo,
            ) => remove_component(scene, registry, *entity, component),
            (
                Self::ModifyComponent {
                    entity,
                    component,
                    before,
                    after,
                },
                direction,
            ) => {
                let value = match direction {
                    Undo => before,
                    Redo => after,
                };
                deserialize_component(scene, assets, registry, *entity, component, value)
            }
        }
    }
}

pub(crate) struct UndoStack {
    history: Vec<EditorCommand>,
    // The boundary between commands already applied and commands that can be redone.
    cursor: usize,
    /// The cursor that matches the file, while that state is still reachable.
    saved: Option<usize>,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self {
            history: Vec::new(),
            cursor: 0,
            saved: Some(0),
        }
    }
}

impl UndoStack {
    pub(crate) fn push(&mut self, command: EditorCommand) {
        self.history.truncate(self.cursor);
        self.saved = self.saved.filter(|&saved| saved <= self.cursor);
        if self.history.len() == HISTORY_LIMIT {
            self.history.remove(0);
            self.saved = self.saved.and_then(|saved| saved.checked_sub(1));
        }
        self.history.push(command);
        self.cursor = self.history.len();
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn mark_saved(&mut self) {
        self.saved = Some(self.cursor);
    }

    pub(crate) fn is_saved(&self) -> bool {
        self.saved == Some(self.cursor)
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.cursor < self.history.len()
    }

    pub(crate) fn terrain_path(&self, redo: bool) -> Option<&AssetPath> {
        let index = if redo {
            self.cursor
        } else {
            self.cursor.checked_sub(1)?
        };
        match self.history.get(index)? {
            EditorCommand::TerrainStroke { change } => Some(&change.path),
            _ => None,
        }
    }

    pub(crate) fn undo(
        &mut self,
        scene: &mut Scene,
        assets: &mut AssetServer,
        registry: &ComponentRegistry,
    ) -> Result<bool> {
        if !self.can_undo() {
            return Ok(false);
        }
        let index = self.cursor - 1;
        if let Err(error) = self.history[index].apply(Direction::Undo, scene, assets, registry) {
            tracing::error!(%error, "Undo failed");
            return Err(error);
        }
        self.cursor = index;
        Ok(true)
    }

    pub(crate) fn redo(
        &mut self,
        scene: &mut Scene,
        assets: &mut AssetServer,
        registry: &ComponentRegistry,
    ) -> Result<bool> {
        if !self.can_redo() {
            return Ok(false);
        }
        if let Err(error) =
            self.history[self.cursor].apply(Direction::Redo, scene, assets, registry)
        {
            tracing::error!(%error, "Redo failed");
            return Err(error);
        }
        self.cursor += 1;
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct EditCoalescer {
    edit: Option<PendingEdit>,
}

struct PendingEdit {
    entity: Uuid,
    component: &'static str,
    before: Value,
}

impl EditCoalescer {
    pub(crate) fn begin(&mut self, entity: Uuid, component: &'static str, before: Value) {
        if !self
            .edit
            .as_ref()
            .is_some_and(|edit| (edit.entity, edit.component) == (entity, component))
        {
            self.edit = Some(PendingEdit {
                entity,
                component,
                before,
            });
        }
    }

    pub(crate) fn finish(
        &mut self,
        entity: Uuid,
        component: &'static str,
        after: Value,
    ) -> Option<EditorCommand> {
        let edit = self
            .edit
            .take_if(|edit| (edit.entity, edit.component) == (entity, component))?;
        (edit.before != after).then_some(EditorCommand::ModifyComponent {
            entity,
            component,
            before: edit.before,
            after,
        })
    }

    pub(crate) fn cancel(&mut self) {
        self.edit = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::logging::LogBuffer;
    use engine_scene::{CameraComponent, LightComponent, MeshComponent, Tag, Transform};
    use glam::Vec3;
    use tracing_subscriber::prelude::*;

    fn spawn_tag(scene: &mut Scene, tag: &str) -> Result<(Entity, Uuid)> {
        let entity = scene.spawn()?;
        scene.set_tag(entity, Tag(tag.into()))?;
        Ok((entity, uuid_for(scene, entity)?))
    }

    fn child_ids(scene: &Scene, parent: Entity) -> Result<Vec<Uuid>> {
        scene
            .children(parent)
            .context("fixture parent has children")?
            .0
            .iter()
            .map(|&entity| uuid_for(scene, entity))
            .collect()
    }

    fn current(
        scene: &Scene,
        assets: &AssetServer,
        registry: &ComponentRegistry,
        entity: Uuid,
        component: &str,
    ) -> Result<Value> {
        serialize_component(scene, assets, registry, entity, component)?
            .context("fixture component exists")
    }

    #[test]
    fn undo_and_redo_restore_middle_child_with_same_uuid_and_all_components() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let mut stack = UndoStack::default();
        let parent = scene.spawn()?;
        let (left, left_id) = spawn_tag(&mut scene, "left")?;
        let (middle, middle_id) = spawn_tag(&mut scene, "middle")?;
        let (right, right_id) = spawn_tag(&mut scene, "right")?;
        for child in [left, middle, right] {
            scene.set_parent(child, Some(parent))?;
        }
        let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        scene.set_mesh(middle, MeshComponent::new(mesh, material))?;
        scene.set_camera(middle, CameraComponent::default())?;
        scene.set_light(middle, LightComponent::default())?;
        let before = current(&scene, &assets, &registry, middle_id, "Transform")?;
        let transform = Transform {
            position: Vec3::Y * 4.0,
            ..Default::default()
        };
        scene.set_transform(middle, transform)?;
        let after = current(&scene, &assets, &registry, middle_id, "Transform")?;
        stack.push(EditorCommand::ModifyComponent {
            entity: middle_id,
            component: "Transform",
            before,
            after,
        });
        let snapshot = SubtreeSnapshot::capture(&scene, &assets, &registry, middle_id)?;
        scene.despawn_recursive(middle)?;
        stack.push(EditorCommand::DeleteEntity { subtree: snapshot });
        assert_eq!(child_ids(&scene, parent)?, [left_id, right_id]);
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        let restored = entity_for(&scene, middle_id)?;
        assert_ne!(restored, middle);
        assert_eq!(child_ids(&scene, parent)?, [left_id, middle_id, right_id]);
        assert_eq!(
            scene.component::<Transform>(restored).as_deref(),
            Some(&transform)
        );
        assert_eq!(
            scene.component::<Tag>(restored).as_deref(),
            Some(&Tag("middle".into()))
        );
        assert_eq!(
            scene.component::<MeshComponent>(restored).as_deref(),
            Some(&MeshComponent::new(mesh, material))
        );
        assert_eq!(
            scene.component::<CameraComponent>(restored).as_deref(),
            Some(&CameraComponent::default())
        );
        assert_eq!(
            scene.component::<LightComponent>(restored).as_deref(),
            Some(&LightComponent::default())
        );
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert!(scene.entity_by_uuid(middle_id).is_none());
        assert_eq!(child_ids(&scene, parent)?, [left_id, right_id]);
        Ok(())
    }

    #[test]
    fn restoring_deleted_subtree_keeps_roots_and_grandchildren_ordered() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let mut stack = UndoStack::default();
        let (first_root, _) = spawn_tag(&mut scene, "first root")?;
        let (subtree, subtree_id) = spawn_tag(&mut scene, "deleted root")?;
        let (last_root, _) = spawn_tag(&mut scene, "last root")?;
        let (a, a_id) = spawn_tag(&mut scene, "a")?;
        let (b, b_id) = spawn_tag(&mut scene, "b")?;
        let (c, c_id) = spawn_tag(&mut scene, "c")?;
        let (d, d_id) = spawn_tag(&mut scene, "d")?;
        scene.set_parent(b, Some(subtree))?;
        scene.set_parent(a, Some(subtree))?;
        scene.set_parent(d, Some(a))?;
        scene.set_parent(c, Some(a))?;
        let snapshot = SubtreeSnapshot::capture(&scene, &assets, &registry, subtree_id)?;
        scene.despawn_recursive(subtree)?;
        stack.push(EditorCommand::DeleteEntity { subtree: snapshot });
        for id in [subtree_id, a_id, b_id, c_id, d_id] {
            assert!(scene.entity_by_uuid(id).is_none());
        }
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        let restored = entity_for(&scene, subtree_id)?;
        assert_eq!(scene.roots(), &[first_root, restored, last_root]);
        assert_eq!(child_ids(&scene, restored)?, [b_id, a_id]);
        assert_eq!(child_ids(&scene, entity_for(&scene, a_id)?)?, [d_id, c_id]);
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(scene.roots(), &[first_root, last_root]);
        assert!(scene.entity_by_uuid(d_id).is_none());
        Ok(())
    }

    #[test]
    fn undo_and_redo_create_and_reparent() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let (parent, parent_id) = spawn_tag(&mut scene, "parent")?;
        let (first, first_id) = spawn_tag(&mut scene, "previous sibling")?;
        scene.set_parent(first, Some(parent))?;
        let (child, child_id) = spawn_tag(&mut scene, "new child")?;
        scene.set_parent(child, Some(parent))?;
        let mut stack = UndoStack::default();
        stack.push(EditorCommand::CreateEntity {
            subtree: SubtreeSnapshot::capture(&scene, &assets, &registry, child_id)?,
        });
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(child_ids(&scene, parent)?, [first_id]);
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(child_ids(&scene, parent)?, [first_id, child_id]);

        let before = Placement::capture(&scene, child_id)?;
        assert_eq!(
            before,
            Placement {
                parent: Some(parent_id),
                index: 1
            }
        );
        let after = Placement {
            parent: None,
            index: 0,
        };
        place_entity(&mut scene, child_id, after)?;
        let local = Transform::default();
        stack.push(EditorCommand::ReparentEntity {
            entity: child_id,
            before: ReparentState {
                placement: before,
                local,
            },
            after: ReparentState {
                placement: after,
                local,
            },
        });
        assert_eq!(Placement::capture(&scene, child_id)?, after);
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(Placement::capture(&scene, child_id)?, before);
        assert_eq!(child_ids(&scene, parent)?, [first_id, child_id]);
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(Placement::capture(&scene, child_id)?, after);
        Ok(())
    }

    #[test]
    fn undo_and_redo_add_remove_and_modify_component_values() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let (entity, uuid) = spawn_tag(&mut scene, "original")?;
        let mut stack = UndoStack::default();
        let original = current(&scene, &assets, &registry, uuid, "Tag")?;
        stack.push(EditorCommand::AddComponent {
            entity: uuid,
            component: "Tag",
            value: original.clone(),
        });
        scene.set_tag(entity, Tag("modified".into()))?;
        let modified = current(&scene, &assets, &registry, uuid, "Tag")?;
        stack.push(EditorCommand::ModifyComponent {
            entity: uuid,
            component: "Tag",
            before: original.clone(),
            after: modified.clone(),
        });
        remove_component(&mut scene, &registry, uuid, "Tag")?;
        stack.push(EditorCommand::RemoveComponent {
            entity: uuid,
            component: "Tag",
            value: modified.clone(),
        });

        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(current(&scene, &assets, &registry, uuid, "Tag")?, modified);
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(current(&scene, &assets, &registry, uuid, "Tag")?, original);
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert!(scene.component::<Tag>(entity).is_none());

        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(current(&scene, &assets, &registry, uuid, "Tag")?, original);
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(current(&scene, &assets, &registry, uuid, "Tag")?, modified);
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert!(scene.component::<Tag>(entity).is_none());
        Ok(())
    }

    #[test]
    fn mesh_undo_resolves_the_saved_asset_path_again() -> Result<()> {
        use engine_assets::MeshData;
        use glam::Vec2;

        fn mesh() -> Result<MeshData> {
            Ok(MeshData::new(
                vec![Vec3::ZERO, Vec3::Z, Vec3::X],
                vec![Vec3::Y; 3],
                vec![Vec2::ZERO; 3],
                vec![Vec3::X.extend(1.0); 3],
                vec![0, 1, 2],
            )?)
        }

        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let (entity, uuid) = spawn_tag(&mut scene, "mesh instance")?;
        let path = "labelled.glb#mesh1".parse()?;
        let previous = assets.add_mesh(path, mesh()?)?;
        let material = assets.material_handle(&"builtin://default_material".parse()?)?;
        scene.set_mesh(entity, MeshComponent::new(previous, material))?;
        let value = current(&scene, &assets, &registry, uuid, "MeshComponent")?;
        remove_component(&mut scene, &registry, uuid, "MeshComponent")?;
        let mut stack = UndoStack::default();
        stack.push(EditorCommand::RemoveComponent {
            entity: uuid,
            component: "MeshComponent",
            value,
        });

        assets.clear_non_builtin();
        let replacement = assets.add_mesh("labelled.glb#mesh1".parse()?, mesh()?)?;
        assert_ne!(replacement, previous);
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(
            scene.component::<MeshComponent>(entity).as_deref(),
            Some(&MeshComponent::new(replacement, material))
        );
        Ok(())
    }

    #[test]
    fn history_limit_evicts_oldest_and_new_push_discards_redo() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let (entity, uuid) = spawn_tag(&mut scene, "0")?;
        let mut stack = UndoStack::default();
        for i in 0..=HISTORY_LIMIT {
            scene.set_tag(entity, Tag((i + 1).to_string()))?;
            stack.push(EditorCommand::ModifyComponent {
                entity: uuid,
                component: "Tag",
                before: Value::String(i.to_string()),
                after: Value::String((i + 1).to_string()),
            });
        }
        assert_eq!(stack.history.len(), HISTORY_LIMIT);
        for _ in 0..HISTORY_LIMIT {
            assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        }
        assert!(!stack.can_undo());
        assert!(!stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(
            scene.component::<Tag>(entity).as_deref(),
            Some(&Tag("1".into()))
        );
        assert!(stack.can_redo());
        scene.set_tag(entity, Tag("different branch".into()))?;
        stack.push(EditorCommand::ModifyComponent {
            entity: uuid,
            component: "Tag",
            before: Value::String("1".into()),
            after: Value::String("different branch".into()),
        });
        assert_eq!(stack.history.len(), 1);
        assert!(!stack.redo(&mut scene, &mut assets, &registry)?);
        stack.clear();
        assert!(!stack.can_undo() && !stack.can_redo());
        Ok(())
    }

    #[test]
    fn drag_coalesces_into_one_command_and_unchanged_edit_is_not_recorded() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let entity = scene.spawn()?;
        let uuid = uuid_for(&scene, entity)?;
        let mut coalescer = EditCoalescer::default();
        let mut stack = UndoStack::default();
        for frame in 0..10 {
            let before = current(&scene, &assets, &registry, uuid, "Transform")?;
            coalescer.begin(uuid, "Transform", before);
            scene.set_transform(
                entity,
                Transform {
                    position: Vec3::X * (frame as f32 + 1.0),
                    ..Default::default()
                },
            )?;
        }
        let after = current(&scene, &assets, &registry, uuid, "Transform")?;
        assert!(coalescer.finish(uuid, "Tag", Value::Unit).is_none());
        let command = coalescer
            .finish(uuid, "Transform", after.clone())
            .context("changed drag yields a command")?;
        stack.push(command);
        assert_eq!(stack.history.len(), 1);
        assert!(coalescer.finish(uuid, "Transform", after.clone()).is_none());
        coalescer.begin(uuid, "Transform", after.clone());
        assert!(coalescer.finish(uuid, "Transform", after.clone()).is_none());
        coalescer.begin(uuid, "Transform", Value::Unit);
        coalescer.cancel();
        assert!(coalescer.finish(uuid, "Transform", after).is_none());
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);
        assert_eq!(
            scene.component::<Transform>(entity).as_deref(),
            Some(&Transform::default())
        );
        assert!(stack.redo(&mut scene, &mut assets, &registry)?);
        assert_eq!(
            scene
                .component::<Transform>(entity)
                .map(|transform| transform.position),
            Some(Vec3::X * 10.0)
        );
        Ok(())
    }

    #[test]
    fn failed_redo_rolls_back_restored_subtree_and_keeps_cursor() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let (parent, _) = spawn_tag(&mut scene, "parent")?;
        let (first, _) = spawn_tag(&mut scene, "first sibling")?;
        let (root, root_id) = spawn_tag(&mut scene, "new root")?;
        let (grandchild, grandchild_id) = spawn_tag(&mut scene, "grandchild")?;
        scene.set_parent(first, Some(parent))?;
        scene.set_parent(root, Some(parent))?;
        scene.set_parent(grandchild, Some(root))?;
        let subtree = SubtreeSnapshot::capture(&scene, &assets, &registry, root_id)?;
        let mut stack = UndoStack::default();
        stack.push(EditorCommand::CreateEntity { subtree });
        assert!(stack.undo(&mut scene, &mut assets, &registry)?);

        // An unrelated mutation invalidates the saved index. Redo must leave the
        // current scene untouched and not leave a partially restored subtree.
        scene.despawn_recursive(first)?;
        assert!(stack.redo(&mut scene, &mut assets, &registry).is_err());
        assert_eq!(stack.cursor, 0);
        assert!(stack.can_redo() && !stack.can_undo());
        assert_eq!(scene.roots(), &[parent]);
        assert!(scene.children(parent).is_none());
        assert!(scene.entity_by_uuid(root_id).is_none());
        assert!(scene.entity_by_uuid(grandchild_id).is_none());
        Ok(())
    }

    #[test]
    fn failed_undo_keeps_cursor_and_logs_error() -> Result<()> {
        let (mut scene, mut assets, registry) =
            (Scene::new(), AssetServer::new()?, ComponentRegistry::new());
        let absent = Uuid::new_v4();
        let mut stack = UndoStack::default();
        stack.push(EditorCommand::ModifyComponent {
            entity: absent,
            component: "Tag",
            before: Value::Unit,
            after: Value::Unit,
        });
        let buffer = LogBuffer::new(4);
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(buffer.clone()),
            || {
                assert!(stack.undo(&mut scene, &mut assets, &registry).is_err());
            },
        );
        assert_eq!(stack.cursor, 1);
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
        let reports = buffer.snapshot();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].level, tracing::Level::ERROR);
        assert!(reports[0].message.contains("Undo failed"));
        Ok(())
    }
}
