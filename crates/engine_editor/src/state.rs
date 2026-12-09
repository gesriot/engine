use anyhow::{Context, Result};
use engine_assets::{AssetPath, AssetServer};
use engine_core::logging::LogBuffer;
use engine_scene::{ComponentRegistry, Entity, MeshComponent, Scene, Tag, Uuid};

use crate::{
    asset_browser::AssetBrowser,
    console::Console,
    inspector::{InspectorRegistry, InspectorSession},
    undo::{self, EditCoalescer, EditorCommand, Placement, SubtreeSnapshot, UndoStack},
};

#[derive(Clone, Copy)]
pub(crate) enum EditorMode {
    Edit,
}

impl EditorMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Edit => "Edit",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Primitive {
    Cube,
    Sphere,
    Plane,
}

impl Primitive {
    fn asset(self) -> (&'static str, &'static str) {
        match self {
            Self::Cube => ("Cube", "builtin://cube"),
            Self::Sphere => ("Sphere", "builtin://sphere"),
            Self::Plane => ("Plane", "builtin://plane"),
        }
    }
}

pub(crate) struct EditorState {
    scene: Scene,
    pub(crate) assets: AssetServer,
    pub(crate) components: ComponentRegistry,
    pub(crate) inspector: InspectorRegistry,
    pub(crate) inspector_session: InspectorSession,
    pub(crate) asset_browser: AssetBrowser,
    pub(crate) console: Console,
    pub(crate) logs: LogBuffer,
    pub(crate) mode: EditorMode,
    pub(crate) selected: Option<Uuid>,
    pub(crate) undo: UndoStack,
    editing: Option<(Uuid, &'static str)>,
    coalescer: EditCoalescer,
}

impl EditorState {
    pub(crate) fn new(logs: LogBuffer) -> Result<Self> {
        Ok(Self {
            scene: Scene::new(),
            assets: AssetServer::new()?,
            components: ComponentRegistry::new(),
            inspector: InspectorRegistry::default(),
            inspector_session: InspectorSession::default(),
            asset_browser: AssetBrowser::default(),
            console: Console::default(),
            logs,
            mode: EditorMode::Edit,
            selected: None,
            undo: UndoStack::default(),
            editing: None,
            coalescer: EditCoalescer::default(),
        })
    }

    pub(crate) fn scene(&self) -> &Scene {
        &self.scene
    }

    pub(crate) fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    pub(crate) fn resolve(&self, uuid: Uuid) -> Result<Entity> {
        self.scene()
            .entity_by_uuid(uuid)
            .with_context(|| format!("entity {uuid} is no longer in the scene"))
    }

    pub(crate) fn select(&mut self, uuid: Uuid) -> Result<()> {
        if self.selected != Some(uuid) {
            self.resolve(uuid)?;
            self.finish_edit()?;
            self.selected = Some(uuid);
        }
        Ok(())
    }

    pub(crate) fn reconcile_selection(&mut self) {
        if self
            .selected
            .is_some_and(|uuid| self.scene().entity_by_uuid(uuid).is_none())
        {
            self.selected = None;
            self.editing = None;
            self.coalescer.cancel();
        }
    }

    pub(crate) fn push(&mut self, command: EditorCommand) {
        self.undo.push(command);
    }

    pub(crate) fn undo_or_redo(&mut self, redo: bool) -> Result<()> {
        self.finish_edit()
            .inspect_err(|error| tracing::error!(%error, "Could not finish inspector edit"))?;
        if redo && self.undo.can_redo() {
            self.undo
                .redo(&mut self.scene, &mut self.assets, &self.components)?;
        } else if !redo && self.undo.can_undo() {
            self.undo
                .undo(&mut self.scene, &mut self.assets, &self.components)?;
        }
        self.reconcile_selection();
        Ok(())
    }

    pub(crate) fn serialize(&self, uuid: Uuid, name: &str) -> Result<Option<ron::Value>> {
        undo::serialize_component(self.scene(), &self.assets, &self.components, uuid, name)
    }

    pub(crate) fn deserialize(&mut self, uuid: Uuid, name: &str, value: &ron::Value) -> Result<()> {
        undo::deserialize_component(
            &mut self.scene,
            &mut self.assets,
            &self.components,
            uuid,
            name,
            value,
        )
    }

    pub(crate) fn begin_edit(&mut self, uuid: Uuid, component: &'static str) -> Result<()> {
        if self.editing == Some((uuid, component)) {
            return Ok(());
        }
        self.finish_edit()?;
        if let Some(before) = self.serialize(uuid, component)? {
            self.coalescer.begin(uuid, component, before);
            self.editing = Some((uuid, component));
        }
        Ok(())
    }

    pub(crate) fn editing(&self) -> Option<(Uuid, &'static str)> {
        self.editing
    }

    pub(crate) fn finish_edit(&mut self) -> Result<()> {
        if let Some((uuid, component)) = self.editing.take() {
            let after = self.serialize(uuid, component);
            match after {
                Ok(Some(after)) => {
                    if let Some(command) = self.coalescer.finish(uuid, component, after) {
                        self.push(command);
                    }
                }
                other => {
                    self.coalescer.cancel();
                    other?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn create_entity(
        &mut self,
        parent: Option<Uuid>,
        primitive: Option<Primitive>,
    ) -> Result<()> {
        self.finish_edit()?;
        let parent = parent.map(|parent| self.resolve(parent)).transpose()?;
        let (name, mesh) = if let Some(primitive) = primitive {
            let (name, path) = primitive.asset();
            let mesh = self.assets.mesh_handle(&path.parse::<AssetPath>()?)?;
            let material = self
                .assets
                .material_handle(&"builtin://default_material".parse()?)?;
            (name, Some(MeshComponent::new(mesh, material)))
        } else {
            ("Entity", None)
        };
        let uuid = Uuid::new_v4();
        let entity = self.scene_mut().spawn_with_uuid(uuid)?;
        let prepared = (|| {
            self.scene_mut().set_tag(entity, Tag(name.into()))?;
            if let Some(mesh) = mesh {
                self.scene_mut().set_mesh(entity, mesh)?;
            }
            if let Some(parent) = parent {
                self.scene_mut().set_parent(entity, Some(parent))?;
            }
            SubtreeSnapshot::capture(self.scene(), &self.assets, &self.components, uuid)
        })();
        let subtree = match prepared {
            Ok(subtree) => subtree,
            Err(error) => {
                self.scene_mut().despawn_recursive(entity)?;
                return Err(error);
            }
        };
        self.push(EditorCommand::CreateEntity { subtree });
        self.selected = Some(uuid);
        Ok(())
    }

    pub(crate) fn delete_entity(&mut self, uuid: Uuid) -> Result<()> {
        self.finish_edit()?;
        let entity = self.resolve(uuid)?;
        let subtree = SubtreeSnapshot::capture(self.scene(), &self.assets, &self.components, uuid)?;
        self.scene_mut().despawn_recursive(entity)?;
        self.push(EditorCommand::DeleteEntity { subtree });
        self.reconcile_selection();
        Ok(())
    }

    pub(crate) fn reparent(&mut self, uuid: Uuid, parent: Option<Uuid>) -> Result<()> {
        self.finish_edit()?;
        let child = self.resolve(uuid)?;
        let parent = parent.map(|parent| self.resolve(parent)).transpose()?;
        let before = Placement::capture(self.scene(), uuid)?;
        self.scene_mut().set_parent(child, parent)?;
        let after = Placement::capture(self.scene(), uuid)?;
        if before != after {
            self.push(EditorCommand::ReparentEntity {
                entity: uuid,
                before,
                after,
            });
        }
        Ok(())
    }

    pub(crate) fn add_component(&mut self, uuid: Uuid, component: &'static str) -> Result<()> {
        self.finish_edit()?;
        let entity = self.resolve(uuid)?;
        let entry = self
            .components
            .get(component)
            .context("unknown component")?;
        entry.insert_default(&mut self.scene, entity, &self.assets)?;
        let value = self
            .serialize(uuid, component)?
            .context("the inserted component must be serializable")?;
        self.push(EditorCommand::AddComponent {
            entity: uuid,
            component,
            value,
        });
        Ok(())
    }

    pub(crate) fn remove_component(&mut self, uuid: Uuid, component: &'static str) -> Result<()> {
        self.finish_edit()?;
        let Some(value) = self.serialize(uuid, component)? else {
            return Ok(());
        };
        let entity = self.resolve(uuid)?;
        let entry = self
            .components
            .get(component)
            .context("unknown component")?;
        entry.remove(&mut self.scene, entity)?;
        self.push(EditorCommand::RemoveComponent {
            entity: uuid,
            component,
            value,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_cleared_on_delete_and_restored_uuid_resolves_after_undo() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.create_entity(None, Some(Primitive::Cube))?;
        let uuid = state.selected.context("creation selects the entity")?;
        let entity = state.resolve(uuid)?;
        state.delete_entity(uuid)?;
        assert!(state.selected.is_none());
        state.undo_or_redo(false)?;
        let restored = state.resolve(uuid)?;
        assert_ne!(entity, restored);
        assert!(state.scene().component::<MeshComponent>(restored).is_some());
        state.select(uuid)?;
        state.undo_or_redo(true)?;
        assert!(state.selected.is_none());
        Ok(())
    }
}
