use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetPath, AssetServer};
use engine_core::{InputState, Key, logging::LogBuffer};
use engine_game::{Simulation, SimulationTimings};
use engine_scene::{
    ComponentRegistry, DeserializeContext, Entity, MeshComponent, Scene, SceneFile,
    SerializeContext, Tag, Uuid,
};

use crate::{
    asset_browser::AssetBrowser,
    console::Console,
    inspector::{InspectorRegistry, InspectorSession},
    toolbar,
    undo::{self, EditCoalescer, EditorCommand, Placement, SubtreeSnapshot, UndoStack},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorMode {
    Edit,
    Play,
    Paused,
}

impl EditorMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Edit => "Edit",
            Self::Play => "Play",
            Self::Paused => "Paused",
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

struct PlaySession {
    simulation: Simulation,
    paused: bool,
}

pub(crate) struct EditorState {
    editor_scene: Scene,
    runtime: Option<PlaySession>,
    scene_path: Option<AssetPath>,
    dirty: bool,
    asset_cache_revision: u64,
    pub(crate) assets: AssetServer,
    pub(crate) components: ComponentRegistry,
    pub(crate) inspector: InspectorRegistry,
    pub(crate) inspector_session: InspectorSession,
    pub(crate) asset_browser: AssetBrowser,
    pub(crate) console: Console,
    pub(crate) logs: LogBuffer,
    pub(crate) selected: Option<Uuid>,
    undo: UndoStack,
    editing: Option<(Uuid, &'static str)>,
    coalescer: EditCoalescer,
}

impl EditorState {
    pub(crate) fn new(logs: LogBuffer) -> Result<Self> {
        let asset_browser = AssetBrowser::default();
        let assets = AssetServer::with_root(asset_browser.root())?;
        Ok(Self {
            editor_scene: Scene::new(),
            runtime: None,
            scene_path: None,
            dirty: false,
            asset_cache_revision: 0,
            assets,
            components: ComponentRegistry::new(),
            inspector: InspectorRegistry::default(),
            inspector_session: InspectorSession::default(),
            asset_browser,
            console: Console::default(),
            logs,
            selected: None,
            undo: UndoStack::default(),
            editing: None,
            coalescer: EditCoalescer::default(),
        })
    }

    pub(crate) fn mode(&self) -> EditorMode {
        match &self.runtime {
            None => EditorMode::Edit,
            Some(session) if session.paused => EditorMode::Paused,
            Some(_) => EditorMode::Play,
        }
    }

    pub(crate) fn scene(&self) -> &Scene {
        self.runtime
            .as_ref()
            .map_or(&self.editor_scene, |session| session.simulation.scene())
    }

    pub(crate) fn scene_mut(&mut self) -> &mut Scene {
        match &mut self.runtime {
            Some(session) => session.simulation.scene_mut(),
            None => &mut self.editor_scene,
        }
    }

    pub(crate) fn update_scene(
        &mut self,
        raw_dt: Duration,
        gameplay_input: &mut InputState<Key>,
    ) -> Result<SimulationTimings> {
        if let Some(session) = &mut self.runtime {
            if session.paused {
                session.simulation.tick_paused();
            } else if let Err(error) =
                session
                    .simulation
                    .tick_with_input(raw_dt, &self.assets, gameplay_input)
            {
                session.paused = true;
                return Err(error.into());
            }
            Ok(session.simulation.timings())
        } else {
            let start = Instant::now();
            self.editor_scene.propagate_transforms();
            Ok(SimulationTimings {
                hierarchy: start.elapsed(),
                ..Default::default()
            })
        }
    }

    pub(crate) fn play(&mut self) -> Result<()> {
        self.finish_edit()?;
        if let Some(session) = &mut self.runtime {
            session.paused = false;
        } else {
            let scene = self.editor_scene.clone_scene(&self.components)?;
            self.runtime = Some(PlaySession {
                simulation: Simulation::new(scene),
                paused: false,
            });
        }
        self.inspector_session = InspectorSession::default();
        Ok(())
    }

    pub(crate) fn pause(&mut self) -> Result<()> {
        self.finish_edit()?;
        if let Some(session) = &mut self.runtime {
            session.paused = true;
        }
        Ok(())
    }

    pub(crate) fn stop(&mut self) {
        self.runtime = None;
        self.reset_inspector();
        self.reconcile_selection();
        // Stop does not clear the scene's user assets or edit-mode history.
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn scene_path(&self) -> Option<&AssetPath> {
        self.scene_path.as_ref()
    }

    pub(crate) fn title(&self) -> String {
        let prefix = if self.dirty { "*" } else { "" };
        match &self.scene_path {
            Some(path) => format!("{prefix}{path} | Engine Editor"),
            None => format!("{prefix}Untitled | Engine Editor"),
        }
    }

    fn require_edit(&self) -> Result<()> {
        ensure!(
            self.runtime.is_none(),
            "scene files are only editable in Edit mode"
        );
        Ok(())
    }

    pub(crate) fn new_scene(&mut self) -> Result<()> {
        self.require_edit()?;
        self.assets.clear_non_builtin();
        self.install_scene(Scene::new(), None);
        Ok(())
    }

    pub(crate) fn save_scene(&mut self, address: AssetPath, target: &Path) -> Result<()> {
        self.require_edit()?;
        self.finish_edit()?;
        SceneFile::from_scene(
            &self.editor_scene,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?
        .write_atomic(target)?;
        self.scene_path = Some(address);
        self.dirty = false;
        self.asset_browser.refresh();
        Ok(())
    }

    /// Persist the unsaved Edit scene after a fatal GPU error. Play is a
    /// disposable copy; neither recovering nor reporting its path needs a GPU.
    pub(crate) fn recover_scene(&mut self, root: &Path) -> Result<Option<PathBuf>> {
        if !self.dirty && self.runtime.is_none() {
            // A drag can change the live scene before it reaches undo history.
            self.finish_edit()?;
        }
        if !self.dirty {
            return Ok(None);
        }
        let target = toolbar::recovery_path(root, self.scene_path.as_ref())?;
        SceneFile::from_scene(
            &self.editor_scene,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )
        .with_context(|| format!("serializing scene recovery copy {}", target.display()))?
        .write_atomic(&target)?;
        Ok(Some(target))
    }

    pub(crate) fn load_scene(&mut self, address: AssetPath, file: SceneFile) -> Result<()> {
        self.require_edit()?;
        // Decode assets into a fresh server. Old user assets (and their GPU
        // bindings) stay valid unless every part of the new scene validates.
        let mut incoming = AssetServer::with_root(self.assets.root())?;
        let scene = file.into_scene(
            &mut DeserializeContext::new(&mut incoming),
            &self.components,
        )?;
        self.assets = incoming;
        self.install_scene(scene, Some(address));
        Ok(())
    }

    fn install_scene(&mut self, scene: Scene, path: Option<AssetPath>) {
        self.editor_scene = scene;
        self.scene_path = path;
        self.selected = None;
        self.dirty = false;
        self.undo.clear();
        self.reset_inspector();
        // The window owns GPU resources and observes each successful reset.
        self.asset_cache_revision = self.asset_cache_revision.wrapping_add(1);
    }

    pub(crate) fn asset_cache_revision(&self) -> u64 {
        self.asset_cache_revision
    }

    fn reset_inspector(&mut self) {
        self.editing = None;
        self.coalescer.cancel();
        self.inspector_session = InspectorSession::default();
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

    pub(crate) fn select_from_viewport(&mut self, uuid: Option<Uuid>) -> Result<()> {
        if let Some(uuid) = uuid {
            self.select(uuid)
        } else {
            self.finish_edit()?;
            self.selected = None;
            Ok(())
        }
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
        if self.runtime.is_none() {
            self.undo.push(command);
            self.dirty = true;
        }
    }

    pub(crate) fn undo_or_redo(&mut self, redo: bool) -> Result<()> {
        if self.runtime.is_some() {
            return Ok(());
        }
        self.finish_edit()
            .inspect_err(|error| tracing::error!(%error, "Could not finish inspector edit"))?;
        let changed = if redo {
            self.undo
                .redo(&mut self.editor_scene, &mut self.assets, &self.components)?
        } else {
            self.undo
                .undo(&mut self.editor_scene, &mut self.assets, &self.components)?
        };
        // An undo after Save can itself create unsaved edits.
        self.dirty |= changed;
        self.reconcile_selection();
        Ok(())
    }

    pub(crate) fn serialize(&self, uuid: Uuid, name: &str) -> Result<Option<ron::Value>> {
        undo::serialize_component(self.scene(), &self.assets, &self.components, uuid, name)
    }

    pub(crate) fn deserialize(&mut self, uuid: Uuid, name: &str, value: &ron::Value) -> Result<()> {
        let scene = match &mut self.runtime {
            Some(session) => session.simulation.scene_mut(),
            None => &mut self.editor_scene,
        };
        undo::deserialize_component(scene, &mut self.assets, &self.components, uuid, name, value)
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

    pub(crate) fn import_gltf(&mut self, path: &AssetPath, parent: Option<Uuid>) -> Result<()> {
        self.finish_edit()?;
        let parent = parent.map(|parent| self.resolve(parent)).transpose()?;
        let blueprint = self.assets.load_gltf_scene(path)?;
        let blueprint = self
            .assets
            .gltf_scene(blueprint)
            .context("the loaded glTF blueprint is in the asset cache")?;
        let scene = match &mut self.runtime {
            Some(session) => session.simulation.scene_mut(),
            None => &mut self.editor_scene,
        };
        let entity = scene.instantiate_blueprint(blueprint)?;
        let uuid = scene
            .uuid(entity)
            .expect("a freshly instantiated root has a UUID");
        let prepared = (|| {
            if let Some(parent) = parent {
                scene.set_parent(entity, Some(parent))?;
            }
            SubtreeSnapshot::capture(scene, &self.assets, &self.components, uuid)
        })();
        let subtree = match prepared {
            Ok(subtree) => subtree,
            Err(error) => {
                scene.despawn_recursive(entity)?;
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
        let scene = match &mut self.runtime {
            Some(session) => session.simulation.scene_mut(),
            None => &mut self.editor_scene,
        };
        entry.insert_default(scene, entity, &self.assets)?;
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
        let scene = match &mut self.runtime {
            Some(session) => session.simulation.scene_mut(),
            None => &mut self.editor_scene,
        };
        entry.remove(scene, entity)?;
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

    use engine_assets::MaterialData;
    use engine_scene::{GlobalTransform, SerializedEntity, Transform};
    use glam::Vec3;
    use std::collections::BTreeMap;

    #[test]
    fn recovery_keeps_original_and_captures_an_unfinished_scene_edit() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("assets");
        let path: AssetPath = "scenes/Workshop.v1.RON".parse()?;
        let original = root.join("scenes/Workshop.v1.RON");
        std::fs::create_dir_all(root.join("scenes"))?;
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.create_entity(None, Some(Primitive::Cube))?;
        let uuid = state.selected.context("fixture cube is selected")?;
        state.save_scene(path.clone(), &original)?;
        let original_bytes = std::fs::read(&original)?;

        state.begin_edit(uuid, "Transform")?;
        // A text field that merely captured focus has not changed the scene.
        assert_eq!(state.recover_scene(&root)?, None);
        state.begin_edit(uuid, "Transform")?;
        let entity = state.resolve(uuid)?;
        let transform = Transform {
            position: Vec3::new(7.0, -1.0, 2.0),
            ..Transform::default()
        };
        state.scene_mut().set_transform(entity, transform)?;
        assert!(!state.is_dirty());

        let recovered = state
            .recover_scene(&root)?
            .context("dirty scene recovered")?;
        assert_eq!(
            recovered,
            root.canonicalize()?
                .join("scenes/Workshop.v1.recovered.ron")
        );
        assert_eq!(state.scene_path(), Some(&path));
        assert_eq!(std::fs::read(&original)?, original_bytes);
        let recovered = SceneFile::read(&recovered)?;
        let mut restored = EditorState::new(LogBuffer::new(8))?;
        restored.load_scene(path, recovered)?;
        let entity = restored.resolve(uuid)?;
        assert_eq!(
            *restored
                .scene()
                .component::<Transform>(entity)
                .context("recovered cube has a Transform")?,
            transform
        );
        Ok(())
    }

    #[test]
    fn untitled_recovery_creates_scenes_directory_and_excludes_play_edits() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("assets");
        let mut state = EditorState::new(LogBuffer::new(8))?;
        assert_eq!(state.recover_scene(&root)?, None);
        assert!(!root.exists());

        state.create_entity(None, None)?;
        let edited = state.selected.context("Edit entity is selected")?;
        state.play()?;
        state.create_entity(None, None)?;
        let transient = state.selected.context("Play entity is selected")?;
        assert_ne!(transient, edited);
        assert!(state.scene().entity_by_uuid(transient).is_some());

        let recovered = state
            .recover_scene(&root)?
            .context("dirty scene recovered")?;
        assert_eq!(
            recovered,
            root.canonicalize()?.join("scenes/untitled.recovered.ron")
        );
        let saved = SceneFile::read(&recovered)?;
        assert_eq!(saved.entities.len(), 1);
        assert_eq!(saved.entities[0].uuid, edited);
        Ok(())
    }

    #[test]
    fn importing_glb_is_one_undoable_subtree() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.assets =
            AssetServer::with_root(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"))?;
        let path = "models/test_assembly.glb".parse()?;
        state.create_entity(None, None)?;
        let parent = state.selected.context("parent selected")?;
        state.import_gltf(&path, Some(parent))?;
        let imported = state.selected.context("import selected the subtree root")?;
        let parent_entity = state.resolve(parent)?;
        let snapshot = SceneFile::from_scene(
            state.scene(),
            &SerializeContext {
                assets: &state.assets,
            },
            &state.components,
        )?
        .to_ron()?;
        assert!(snapshot.contains("test_assembly.glb#mesh0.0"));
        state.undo_or_redo(false)?;
        assert!(state.scene().entity_by_uuid(imported).is_none());
        assert!(state.scene().children(parent_entity).is_none());
        assert_eq!(state.scene().roots(), &[parent_entity]);
        state.undo_or_redo(true)?;
        let restored = SceneFile::from_scene(
            state.scene(),
            &SerializeContext {
                assets: &state.assets,
            },
            &state.components,
        )?
        .to_ron()?;
        assert_eq!(restored, snapshot);
        state.undo_or_redo(false)?;
        state.undo_or_redo(false)?;
        assert!(state.scene().roots().is_empty());
        Ok(())
    }

    #[test]
    fn play_pause_and_stop_isolate_edits_without_resetting_assets_or_history() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let path: AssetPath = "test/custom.glb#material".parse()?;
        let material = state
            .assets
            .add_material(path.clone(), MaterialData::default())?;
        state.create_entity(None, Some(Primitive::Cube))?;
        let root = state.selected.context("fixture root")?;
        state.create_entity(Some(root), None)?;
        let child = state.selected.context("fixture child")?;
        assert!(state.undo.can_undo());
        state.select(root)?;

        state.play()?;
        assert_eq!(state.mode(), EditorMode::Play);
        assert_eq!(state.selected, Some(root));
        state.delete_entity(child)?;
        state.undo_or_redo(false)?;
        assert!(state.scene().entity_by_uuid(child).is_none());

        state.pause()?;
        assert_eq!(state.mode(), EditorMode::Paused);
        let entity = state.resolve(root)?;
        state.begin_edit(root, "Transform")?;
        state.scene_mut().set_transform(
            entity,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        state.finish_edit()?;
        state.update_scene(std::time::Duration::ZERO, &mut InputState::default())?;
        let paused_pose = state
            .scene()
            .component::<GlobalTransform>(entity)
            .context("clone has world pose")?
            .0;
        assert_eq!(paused_pose.transform_point3(Vec3::ZERO), Vec3::X);
        assert!(state.new_scene().is_err());

        state.play()?;
        assert_eq!(state.mode(), EditorMode::Play);
        assert!(state.scene().entity_by_uuid(child).is_none());
        state.stop();
        assert_eq!(state.mode(), EditorMode::Edit);
        assert_eq!(state.selected, Some(root));
        let original = state.resolve(root)?;
        assert_eq!(
            *state
                .scene()
                .component::<Transform>(original)
                .context("original has Transform")?,
            Transform::default()
        );
        assert!(state.scene().entity_by_uuid(child).is_some());
        assert_eq!(state.assets.material_handle(&path)?, material);
        assert_eq!(state.asset_cache_revision(), 0);
        assert!(state.assets.material(material).is_some());
        // The last editor command is still creating the child, not any Play edit.
        state.undo_or_redo(false)?;
        assert!(state.scene().entity_by_uuid(child).is_none());
        assert!(state.scene().entity_by_uuid(root).is_some());
        Ok(())
    }

    #[test]
    fn successful_load_clears_user_assets_and_history_but_failed_load_changes_neither() -> Result<()>
    {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.create_entity(None, None)?;
        let original = state.selected.context("original scene is populated")?;
        let address: AssetPath = "scenes/other.ron".parse()?;
        let user_path: AssetPath = "models/model.glb#CustomMaterial".parse()?;
        let custom = state
            .assets
            .add_material(user_path.clone(), MaterialData::default())?;

        let bad_component = SceneFile {
            version: 1,
            entities: vec![SerializedEntity {
                uuid: Uuid::new_v4(),
                parent: None,
                components: BTreeMap::from([("Undefined".into(), ron::Value::Unit)]),
            }],
        };
        assert!(state.load_scene(address.clone(), bad_component).is_err());
        assert!(
            state
                .load_scene(
                    address.clone(),
                    SceneFile {
                        version: 99,
                        entities: vec![]
                    }
                )
                .is_err()
        );
        assert!(state.scene().entity_by_uuid(original).is_some());
        assert_eq!(state.selected, Some(original));
        assert!(state.is_dirty() && state.title().starts_with('*') && state.undo.can_undo());
        assert_eq!(state.assets.material_handle(&user_path)?, custom);
        assert!(state.scene_path().is_none());
        assert_eq!(state.asset_cache_revision(), 0);

        let uuid = Uuid::new_v4();
        let mesh_addresses = [
            ("mesh", "builtin://sphere".to_owned()),
            ("material", user_path.to_string()),
        ]
        .into_iter()
        .collect();
        let file = SceneFile {
            version: 1,
            entities: vec![SerializedEntity {
                uuid,
                parent: None,
                components: BTreeMap::from([("MeshComponent".into(), mesh_addresses)]),
            }],
        };
        let placeholder = state.assets.missing_material();
        state.load_scene(address.clone(), file)?;
        assert_eq!(state.scene_path(), Some(&address));
        assert_eq!(state.asset_cache_revision(), 1);
        assert_eq!(state.selected, None);
        assert!(!state.is_dirty() && !state.title().starts_with('*'));
        assert!(!state.undo.can_undo() && !state.undo.can_redo());
        assert!(state.assets.material(custom).is_none());
        assert!(state.assets.material_handle(&user_path).is_err());
        let loaded_mesh = state
            .scene()
            .component::<MeshComponent>(state.resolve(uuid)?)
            .context("loaded mesh component exists")?;
        assert_eq!(loaded_mesh.material, placeholder);
        assert_eq!(
            loaded_mesh.source_material_path.as_deref(),
            Some("models/model.glb#CustomMaterial")
        );
        assert!(state.assets.mesh(loaded_mesh.mesh).is_some());
        Ok(())
    }

    #[test]
    fn hdr_load_commits_new_assets_only_after_the_incoming_scene_validates() -> Result<()> {
        use engine_scene::EnvironmentComponent;

        let root = tempfile::tempdir()?;
        let hdr = |rgb: [u8; 3]| {
            let mut bytes = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n".to_vec();
            bytes.extend([rgb[0], rgb[1], rgb[2], 129]);
            bytes
        };
        std::fs::write(root.path().join("orange.hdr"), hdr([128, 64, 0]))?;
        std::fs::write(root.path().join("blue.hdr"), hdr([0, 64, 128]))?;
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.assets = AssetServer::with_root(root.path())?;
        state.create_entity(None, None)?;
        let original_uuid = state.selected.context("original entity")?;
        let original_entity = state.resolve(original_uuid)?;
        let orange: AssetPath = "orange.hdr".parse()?;
        let blue: AssetPath = "blue.hdr".parse()?;
        let old_handle = state.assets.load_environment_map(&orange)?;
        let missing = state.assets.procedural_sky();
        state.scene_mut().set_environment(
            original_entity,
            EnvironmentComponent::new(old_handle, 400.0),
        )?;

        let incoming_uuid = Uuid::new_v4();
        let incoming = || SerializedEntity {
            uuid: incoming_uuid,
            parent: None,
            components: BTreeMap::from([(
                "EnvironmentComponent".into(),
                [
                    ("map", ron::Value::from("blue.hdr")),
                    ("intensity", ron::Value::from(550.0_f32)),
                ]
                .into_iter()
                .collect(),
            )]),
        };
        let failure = SerializedEntity {
            uuid: Uuid::new_v4(),
            parent: None,
            components: BTreeMap::from([("NotRegistered".into(), ron::Value::Unit)]),
        };
        let address: AssetPath = "scenes/blue.ron".parse()?;
        assert!(
            state
                .load_scene(
                    address.clone(),
                    SceneFile {
                        version: 1,
                        entities: vec![incoming(), failure]
                    }
                )
                .is_err()
        );
        assert!(state.scene().entity_by_uuid(original_uuid).is_some());
        assert_eq!(state.assets.environment_map_handle(&orange)?, old_handle);
        assert!(state.assets.environment_map_handle(&blue).is_err());
        assert_eq!(state.asset_cache_revision(), 0);

        state.load_scene(
            address,
            SceneFile {
                version: 1,
                entities: vec![incoming()],
            },
        )?;
        assert!(state.scene().entity_by_uuid(original_uuid).is_none());
        assert!(state.assets.environment_map_handle(&orange).is_err());
        assert_eq!(state.assets.procedural_sky(), missing);
        assert_eq!(state.asset_cache_revision(), 1);
        let new_handle = state.assets.environment_map_handle(&blue)?;
        // A fresh server intentionally reuses slot/generation IDs. The cache
        // revision ensures the renderer never uses the old orange texture.
        assert_eq!(old_handle, new_handle);
        let entity = state.resolve(incoming_uuid)?;
        let loaded = state
            .scene()
            .component::<EnvironmentComponent>(entity)
            .context("incoming environment")?;
        assert_eq!(loaded.map, new_handle);
        assert_eq!(loaded.intensity, 550.0);
        assert_eq!(loaded.source_map_path, None);
        let map = state
            .assets
            .environment_map(new_handle)
            .context("decoded HDR")?;
        assert_eq!(map.pixels()[0], [0.0, 0.5, 1.0, 1.0]);
        Ok(())
    }

    #[test]
    fn new_discards_history_and_user_assets_and_restores_untitled() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        state.load_scene(
            "scenes/old.ron".parse()?,
            SceneFile {
                version: 1,
                entities: Vec::new(),
            },
        )?;
        state.create_entity(None, Some(Primitive::Plane))?;
        state.undo_or_redo(false)?;
        assert!(state.undo.can_redo() && state.is_dirty());
        let custom = state
            .assets
            .add_material("materials/a.glb".parse()?, MaterialData::default())?;
        let placeholder = state.assets.missing_material();
        state.new_scene()?;
        assert!(state.scene().roots().is_empty());
        assert_eq!(state.scene_path(), None);
        assert_eq!(state.selected, None);
        assert_eq!(state.title(), "Untitled | Engine Editor");
        assert_eq!(state.asset_cache_revision(), 2);
        assert!(!state.undo.can_undo() && !state.undo.can_redo());
        assert!(state.assets.material(custom).is_none());
        assert_eq!(state.assets.missing_material(), placeholder);
        Ok(())
    }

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
