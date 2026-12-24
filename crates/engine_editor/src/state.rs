use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetPath, AssetServer};
use engine_core::{InputState, Key, logging::LogBuffer};
use engine_game::{EquipmentVisuals, Simulation, SimulationTimings};
use engine_gameplay::{ItemCatalog, ItemCatalogWatcher};
use engine_project::Project;
use engine_scene::{
    ComponentRegistry, DeserializeContext, Entity, MeshComponent, Scene, SceneFile,
    SerializeContext, Tag, Transform, Uuid,
};
use glam::{DMat4, Vec3};

use crate::{
    asset_browser::AssetBrowser,
    console::Console,
    inspector::{InspectorRegistry, InspectorSession},
    toolbar,
    undo::{self, EditCoalescer, EditorCommand, ReparentState, SubtreeSnapshot, UndoStack},
};

#[path = "prefab_state.rs"]
mod prefab;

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
    project: Option<Project>,
    editor_scene: Scene,
    runtime: Option<PlaySession>,
    audio_enabled: bool,
    scene_path: Option<AssetPath>,
    dirty: bool,
    scene_revision: u64,
    day_cycle_preview: Option<(Uuid, u16)>,
    asset_cache_revision: u64,
    pub(crate) assets: AssetServer,
    pub(crate) components: ComponentRegistry,
    pub(crate) inspector: InspectorRegistry,
    pub(crate) inspector_session: InspectorSession,
    pub(crate) items: crate::inspector::items::ItemsInspector,
    pub(crate) schedules: crate::inspector::schedule::Schedules,
    pub(crate) asset_browser: AssetBrowser,
    pub(crate) console: Console,
    pub(crate) logs: LogBuffer,
    pub(crate) selected: Option<Uuid>,
    /// The object to select once its scene is open.
    select_next: Option<(AssetPath, Uuid)>,
    pub(crate) terrain_tools: crate::terrain::TerrainTools,
    pub(crate) placement: crate::placement::PlacementTools,
    undo: UndoStack,
    /// Counts the edits, undos and redos of the scene.
    scene_edits: u64,
    editing: Option<(Uuid, &'static str)>,
    coalescer: EditCoalescer,
    prefab_document_action: Option<toolbar::Action>,
    prefab_watcher: engine_game::PrefabWatcher,
    equipment_visuals: EquipmentVisuals,
    item_catalog: ItemCatalog,
    item_watcher: ItemCatalogWatcher,
}

impl EditorState {
    pub(crate) fn open_project(project: Project, logs: LogBuffer) -> Result<Self> {
        let path = project.startup_scene_path();
        let scene = SceneFile::read(path).with_context(|| format!("reading {}", path.display()))?;
        let mut state = Self::with_root(project.assets_root(), logs)?;
        state
            .load_scene(project.startup_scene().clone(), scene)
            .with_context(|| format!("loading {}", path.display()))?;
        state.project = Some(project);
        Ok(state)
    }

    #[cfg(test)]
    pub(crate) fn new(logs: LogBuffer) -> Result<Self> {
        Self::with_root(Path::new("assets"), logs)
    }

    pub(crate) fn with_root(root: &Path, logs: LogBuffer) -> Result<Self> {
        let asset_browser = AssetBrowser::new(root.to_path_buf());
        let assets = AssetServer::with_root(root)?;
        Ok(Self {
            project: None,
            editor_scene: Scene::new(),
            runtime: None,
            audio_enabled: false,
            scene_path: None,
            dirty: false,
            scene_revision: 0,
            day_cycle_preview: None,
            asset_cache_revision: 0,
            assets,
            components: ComponentRegistry::new(),
            inspector: InspectorRegistry::default(),
            inspector_session: InspectorSession::default(),
            items: crate::inspector::items::ItemsInspector::default(),
            schedules: crate::inspector::schedule::Schedules::default(),
            asset_browser,
            console: Console::default(),
            logs,
            selected: None,
            select_next: None,
            terrain_tools: crate::terrain::TerrainTools::default(),
            placement: crate::placement::PlacementTools::default(),
            undo: UndoStack::default(),
            scene_edits: 0,
            editing: None,
            coalescer: EditCoalescer::default(),
            prefab_document_action: None,
            prefab_watcher: engine_game::PrefabWatcher::default(),
            equipment_visuals: EquipmentVisuals::default(),
            item_catalog: ItemCatalog::default(),
            item_watcher: ItemCatalogWatcher::default(),
        })
    }

    pub(crate) fn project(&self) -> Option<&Project> {
        self.project.as_ref()
    }

    pub(crate) fn equipment_slots(&self) -> &[String] {
        self.project.as_ref().map_or(&[], Project::equipment_slots)
    }

    pub(crate) fn item_catalog(&self) -> &ItemCatalog {
        &self.item_catalog
    }

    pub(crate) fn save_item_asset(&mut self) {
        let mut items = std::mem::take(&mut self.items);
        let saved = items.save(self.item_project());
        self.items = items;
        if saved {
            self.asset_browser.refresh();
        }
    }

    pub(crate) fn item_project(&self) -> crate::inspector::items::ItemProject<'_> {
        crate::inspector::items::ItemProject {
            assets: self.assets.root(),
            equipment_slots: self.equipment_slots(),
            project: self.project(),
        }
    }

    pub(crate) fn open_item(&mut self, address: Option<AssetPath>) {
        let mut items = std::mem::take(&mut self.items);
        items.open(self.item_project(), address);
        self.items = items;
    }

    pub(crate) fn save_schedules(&mut self) {
        self.schedules.save(self.assets.root());
    }

    /// Ask for the name of a file that this object gets.
    pub(crate) fn queue_new_file(&mut self, kind: crate::new_file::FileKind, owner: Uuid) {
        let file = crate::new_file::NewFile::new(kind, Path::new(""), Some(owner));
        self.queue_document(toolbar::Action::NewFile(file));
    }

    pub(crate) fn mode(&self) -> EditorMode {
        match &self.runtime {
            None => EditorMode::Edit,
            Some(session) if session.paused => EditorMode::Paused,
            Some(_) => EditorMode::Play,
        }
    }

    pub(crate) fn scene(&self) -> &Scene {
        self.simulation()
            .map_or(&self.editor_scene, Simulation::scene)
    }

    pub(crate) fn simulation(&self) -> Option<&Simulation> {
        self.runtime.as_ref().map(|session| &session.simulation)
    }

    pub(crate) fn simulation_mut(&mut self) -> Option<&mut Simulation> {
        self.runtime.as_mut().map(|session| &mut session.simulation)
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
        self.refresh_editor_prefabs();
        if let Some(session) = &mut self.runtime {
            let revision = session.simulation.scene_revision();
            let result = if session.paused {
                session.simulation.tick_paused();
                Ok(())
            } else {
                session
                    .simulation
                    .tick_project_with_input(raw_dt, &mut self.assets, gameplay_input)
            };
            if result.is_err() {
                session.paused = true;
            }
            let timings = session.simulation.timings();
            if session.simulation.presentation().quit {
                self.stop();
                return result.map(|()| timings).map_err(Into::into);
            }
            if revision != session.simulation.scene_revision() {
                self.advance_scene_revision();
                self.reset_inspector();
                self.reconcile_selection();
            }
            result?;
            Ok(timings)
        } else {
            let start = Instant::now();
            self.item_watcher
                .refresh(self.assets.root(), &mut self.item_catalog);
            self.editor_scene.propagate_transforms();
            self.editor_scene.update_animation_poses(
                &self.assets,
                raw_dt.min(engine_core::MAX_FRAME_DELTA).as_secs_f32(),
                false,
            );
            self.equipment_visuals.refresh_edit(
                &mut self.editor_scene,
                &mut self.assets,
                &self.item_catalog,
            );
            self.editor_scene.apply_bone_attachments();
            let dt = raw_dt.min(engine_core::MAX_FRAME_DELTA).as_secs_f32();
            self.editor_scene.update_particle_preview(dt);
            Ok(SimulationTimings {
                hierarchy: start.elapsed(),
                ..Default::default()
            })
        }
    }

    pub(crate) fn enable_audio(&mut self) {
        self.audio_enabled = true;
    }

    pub(crate) fn play(&mut self) -> Result<()> {
        self.finish_terrain_stroke();
        self.finish_edit()?;
        if let Some(session) = &mut self.runtime {
            session.paused = false;
        } else {
            let scene = self.editor_scene.clone_scene(&self.components)?;
            let mut simulation = match &self.project {
                Some(project) => Simulation::for_project(scene, project, self.scene_path.clone()),
                None => Simulation::new(scene),
            };
            if self.audio_enabled {
                simulation.enable_audio(self.assets.root());
            }
            self.day_cycle_preview = None;
            self.runtime = Some(PlaySession {
                simulation,
                paused: false,
            });
            self.advance_scene_revision();
        }
        self.inspector_session = InspectorSession::default();
        Ok(())
    }

    pub(crate) fn pause(&mut self) -> Result<()> {
        self.finish_edit()?;
        if let Some(session) = &mut self.runtime {
            session.paused = true;
            session.simulation.freeze_audio();
            session.simulation.presentation_mut().cancel_rebind();
        }
        Ok(())
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut session) = self.runtime.take() {
            session.simulation.stop_audio();
            self.advance_scene_revision();
        }
        self.reset_inspector();
        self.reconcile_selection();
        // Stop does not clear the scene's user assets or edit-mode history.
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty || self.terrain_tools.brushing()
    }

    pub(crate) fn scene_path(&self) -> Option<&AssetPath> {
        self.scene_path.as_ref()
    }

    pub(crate) fn title(&self) -> String {
        let prefix = if self.is_dirty() { "*" } else { "" };
        let project_name = self
            .simulation()
            .and_then(|sim| sim.presentation().game_title())
            .unwrap_or_else(|| self.project.as_ref().map_or("Engine Editor", Project::name));
        match &self.scene_path {
            Some(path) => format!("{prefix}{path} | {project_name}"),
            None => format!("{prefix}Untitled | {project_name}"),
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
        self.finish_terrain_stroke();
        self.finish_edit()?;
        let file = SceneFile::from_scene(
            &self.editor_scene,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.components,
        )?;
        let source = if crate::prefab_editor::is_prefab(&address) {
            engine_scene::PrefabAsset::try_from_scene_file(file)?.to_ron()?
        } else {
            file.to_ron()?
        };
        let mut outputs = Vec::new();
        let paths = self.stage_terrain_saves(&mut outputs)?;
        outputs.push((target.to_owned(), source.into_bytes()));
        crate::document_files::write_set(outputs)?;
        self.terrain_saves_published(paths);
        self.scene_path = Some(address);
        self.dirty = false;
        self.undo.mark_saved();
        self.asset_browser.refresh();
        Ok(())
    }

    /// Persist the unsaved Edit scene after a fatal GPU error. Play is a
    /// disposable copy; neither recovering nor reporting its path needs a GPU.
    pub(crate) fn recover_scene(&mut self, root: &Path) -> Result<Option<PathBuf>> {
        self.finish_terrain_stroke();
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
        self.select_wanted();
        Ok(())
    }

    /// Select an object of a scene, now or when that scene is opened next.
    pub(crate) fn select_in_scene(&mut self, address: AssetPath, uuid: Uuid) {
        self.select_next = Some((address, uuid));
        self.select_wanted();
    }

    fn select_wanted(&mut self) {
        if let Some((_, uuid)) = self
            .select_next
            .take_if(|(address, _)| self.scene_path.as_ref() == Some(address))
            && self.scene().entity_by_uuid(uuid).is_some()
            && let Err(error) = self.select(uuid)
        {
            tracing::error!(error = %format_args!("{error:#}"), "Could not select the object");
        }
    }

    /// The window is active again: files may have changed in another program.
    pub(crate) fn files_may_have_changed(&mut self) -> Result<()> {
        self.asset_browser.refresh();
        if self.runtime.is_some() || !self.has_returned_model() {
            return Ok(());
        }
        // The same document, with the models that load now. It is not an edit:
        // the history and the unsaved work stay.
        self.finish_edit()?;
        let scene = self.scene_document()?.into_scene(
            &mut DeserializeContext::new(&mut self.assets),
            &self.components,
        )?;
        self.editor_scene = scene;
        self.advance_scene_revision();
        self.reset_inspector();
        self.reconcile_selection();
        Ok(())
    }

    /// Is a file on disk that the scene shows a placeholder for?
    fn has_returned_model(&self) -> bool {
        let on_disk = |path: &Option<String>| {
            path.as_ref()
                .and_then(|path| path.split('#').next())
                .is_some_and(|file| self.assets.root().join(file).is_file())
        };
        let mut found = false;
        self.editor_scene.visit_indexed_render_meshes(|_, _, mesh| {
            found |= on_disk(&mesh.source_mesh_path) || on_disk(&mesh.source_material_path);
        });
        found
    }

    fn install_scene(&mut self, scene: Scene, path: Option<AssetPath>) {
        // Loading a scene replaces the AssetServer; the old model handles
        // must never be resolved through the new server's indices.
        self.asset_browser.clear_model_selection_cache();
        self.editor_scene = scene;
        self.scene_path = path;
        self.scene_edits += 1;
        self.selected = None;
        self.terrain_tools = crate::terrain::TerrainTools::default();
        self.day_cycle_preview = None;
        self.placement.group.clear();
        self.placement.range_anchor = None;
        self.dirty = false;
        self.undo.clear();
        self.prefab_watcher.reset();
        self.equipment_visuals = EquipmentVisuals::default();
        self.reset_inspector();
        self.advance_scene_revision();
        // The window owns GPU resources and observes each successful reset.
        self.asset_cache_revision = self.asset_cache_revision.wrapping_add(1);
    }

    /// The preview is editor view state, not a component or project clock edit.
    /// The active renderer uses the first directional light.
    pub(crate) fn day_cycle_preview(&self) -> Option<(Uuid, u16)> {
        self.day_cycle_preview
            .filter(|&(uuid, _)| self.can_preview_day_cycle(uuid))
    }

    pub(crate) fn can_preview_day_cycle(&self, uuid: Uuid) -> bool {
        self.mode() == EditorMode::Edit
            && self.editor_scene.first_render_directional_uuid() == Some(uuid)
            && self
                .editor_scene
                .entity_by_uuid(uuid)
                .is_some_and(|entity| self.editor_scene.day_cycle(entity).is_some())
    }

    pub(crate) fn set_day_cycle_preview(&mut self, uuid: Uuid, minute: Option<u16>) {
        if let Some(minute) = minute {
            if minute < 24 * 60 && self.can_preview_day_cycle(uuid) {
                self.day_cycle_preview = Some((uuid, minute));
            }
        } else if self
            .day_cycle_preview
            .is_some_and(|(owner, _)| owner == uuid)
        {
            self.day_cycle_preview = None;
        }
    }

    pub(crate) fn asset_cache_revision(&self) -> u64 {
        self.asset_cache_revision
    }

    pub(crate) fn scene_revision(&self) -> u64 {
        self.scene_revision
    }

    fn advance_scene_revision(&mut self) {
        // A world replacement invalidates picking/gizmo identities even if
        // both worlds still use the same asset cache and UUIDs.
        self.scene_revision = self.scene_revision.wrapping_add(1);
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
        if self.selected != Some(uuid) || self.selection_ids().count() > 1 {
            self.set_selection(vec![uuid])?;
        }
        Ok(())
    }

    pub(crate) fn select_from_viewport(&mut self, uuid: Option<Uuid>) -> Result<()> {
        if let Some(uuid) = uuid {
            self.select(uuid)
        } else if self.selected.is_some() {
            self.set_selection(Vec::new())
        } else {
            Ok(())
        }
    }

    pub(crate) fn reconcile_selection(&mut self) {
        if self.day_cycle_preview.is_some() && self.day_cycle_preview().is_none() {
            self.day_cycle_preview = None;
        }
        let mut group = std::mem::take(&mut self.placement.group);
        if group.last().copied() != self.selected {
            group.clear();
            group.extend(self.selected);
            self.placement.range_anchor = self.selected;
        }
        group.retain(|&id| self.scene().entity_by_uuid(id).is_some());
        if group.last().copied() != self.selected {
            self.selected = group.last().copied();
            self.editing = None;
            self.coalescer.cancel();
        }
        self.placement.group = group;
    }

    pub(crate) fn push(&mut self, command: EditorCommand) {
        if self.runtime.is_none() {
            self.undo.push(command);
            self.scene_edits += 1;
            self.dirty = true;
        }
    }

    pub(crate) fn scene_edits(&self) -> u64 {
        self.scene_edits
    }

    /// Whether there is something to undo and to redo.
    pub(crate) fn history_available(&self) -> (bool, bool) {
        if self.runtime.is_some() {
            return (false, false);
        }
        let (undo, redo) = self.schedules.history_available(self.scene_edits);
        (undo || self.undo.can_undo(), redo || self.undo.can_redo())
    }

    pub(crate) fn undo_or_redo(&mut self, redo: bool) -> Result<()> {
        if self.runtime.is_some() {
            return Ok(());
        }
        self.finish_terrain_stroke();
        self.finish_edit()
            .inspect_err(|error| tracing::error!(%error, "Could not finish inspector edit"))?;
        if self.schedules.history(redo, self.scene_edits) {
            return Ok(());
        }
        let terrain_path = self.undo.terrain_path(redo).cloned();
        let changed = if redo {
            self.undo
                .redo(&mut self.editor_scene, &mut self.assets, &self.components)?
        } else {
            self.undo
                .undo(&mut self.editor_scene, &mut self.assets, &self.components)?
        };
        if changed {
            // An undo after Save can itself create unsaved edits, and an undo
            // back to the saved scene leaves none.
            self.dirty = !self.undo.is_saved();
            self.scene_edits += 1;
            if let Some(path) = terrain_path {
                self.terrain_tools.changed(path);
            }
            self.advance_scene_revision();
            self.reset_inspector();
            self.asset_browser.refresh();
        }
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

    pub(crate) fn rename_entity(&mut self, uuid: Uuid, name: String) -> Result<()> {
        self.begin_edit(uuid, "Tag")?;
        let entity = self.resolve(uuid)?;
        self.scene_mut().set_tag(entity, Tag(name))?;
        self.finish_edit()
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
        self.set_selection(vec![uuid])?;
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
        self.set_selection(vec![uuid])?;
        Ok(())
    }

    pub(crate) fn delete_entity(&mut self, uuid: Uuid) -> Result<()> {
        self.finish_edit()?;
        self.require_structure_unlocked(uuid)?;
        let entity = self.resolve(uuid)?;
        if self.mode() == EditorMode::Edit && self.delete_prefab_subtrees(&[uuid])? {
            return Ok(());
        }
        let subtree = SubtreeSnapshot::capture(self.scene(), &self.assets, &self.components, uuid)?;
        self.scene_mut().despawn_recursive(entity)?;
        self.push(EditorCommand::DeleteEntity { subtree });
        self.reconcile_selection();
        Ok(())
    }

    pub(crate) fn reparent(&mut self, uuid: Uuid, parent: Option<Uuid>) -> Result<()> {
        self.finish_edit()?;
        self.require_structure_unlocked(uuid)?;
        let child = self.resolve(uuid)?;
        let parent = parent.map(|parent| self.resolve(parent)).transpose()?;
        if let Some(parent) = parent {
            ensure!(
                !crate::prefab_editor::contains_instance(self.scene(), child)
                    || !crate::prefab_editor::is_inside_instance(self.scene(), parent),
                "nested prefab instances are not supported; Unpack first"
            );
        }
        let before = ReparentState::capture(self.scene(), uuid)?;
        let world_pose = if self.scene().parent(child) != parent {
            let (world, _) = authored_world_matrix(self.scene(), child)?;
            let (parent_world, parent_singular) = parent
                .map(|entity| authored_world_matrix(self.scene(), entity))
                .transpose()?
                .unwrap_or((DMat4::IDENTITY, false));
            let inverse = if parent_singular {
                None
            } else {
                parent_world.try_inverse().filter(DMat4::is_finite)
            };
            Some((world, inverse))
        } else {
            // Reordering siblings must not round-trip their authored TRS.
            None
        };
        self.scene_mut().set_parent(child, parent)?;
        if let Some((world, inverse)) = world_pose {
            if let Some(inverse) = inverse {
                let local = reparent_local_pose(uuid, inverse * world, before.local);
                self.scene_mut().set_transform(child, local)?;
            } else {
                tracing::warn!(
                    %uuid,
                    "Hierarchy move: new parent world matrix is not invertible; keeping the local transform"
                );
            }
            if self.runtime.is_some() {
                self.scene_mut().mark_physics_teleport(child)?;
            }
        }
        let after = ReparentState::capture(self.scene(), uuid)?;
        if before.placement != after.placement {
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

    pub(crate) fn add_item_pickup(&mut self, uuid: Uuid, id: String) -> Result<()> {
        self.finish_edit()?;
        ensure!(
            self.mode() == EditorMode::Edit,
            "item pickups are authored in Edit mode"
        );
        let entity = self.resolve(uuid)?;
        ensure!(
            self.scene()
                .component::<engine_scene::ItemPickup>(entity)
                .is_none(),
            "entity already has an ItemPickup"
        );
        self.scene_mut().set_item_pickup(
            entity,
            engine_scene::ItemPickup(engine_scene::ItemStack {
                id,
                count: 1,
                state: None,
            }),
        )?;
        let component = "ItemPickup";
        let value = self
            .serialize(uuid, component)?
            .context("serializing item pickup")?;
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
        if component == "DayCycle" {
            self.set_day_cycle_preview(uuid, None);
        }
        self.push(EditorCommand::RemoveComponent {
            entity: uuid,
            component,
            value,
        });
        Ok(())
    }
}

/// Read current authoritative poses even if transforms changed earlier this
/// frame. Do not flush dirty flags or disturb interpolated Play poses just to
/// get the matrices needed by a hierarchy move.
fn authored_world_matrix(scene: &Scene, mut entity: Entity) -> Result<(DMat4, bool)> {
    let mut matrix = DMat4::IDENTITY;
    let mut singular = false;
    loop {
        let local = scene
            .component::<Transform>(entity)
            .context("a live entity has a local transform")?;
        // A zero scale at any ancestor makes the world matrix singular, even
        // if a later rotation and rounding give the product a tiny determinant.
        singular |= local.scale.cmpeq(Vec3::ZERO).any();
        matrix = local.matrix().as_dmat4() * matrix;
        match scene.parent(entity) {
            Some(parent) => entity = parent,
            None => return Ok((matrix, singular)),
        }
    }
}

fn reparent_local_pose(uuid: Uuid, matrix: DMat4, old: Transform) -> Transform {
    // Shear cannot be stored in a Transform. Approximate rotation and scale,
    // but take the translation directly from the target matrix.
    let position = matrix.w_axis.truncate().as_vec3();
    let det = matrix.determinant();
    if matrix.is_finite() && det.is_finite() && det != 0.0 && position.is_finite() {
        let (scale, rotation, _) = matrix.to_scale_rotation_translation();
        let scale = scale.as_vec3();
        let len = rotation.length_squared();
        if scale.is_finite() && len.is_finite() && len > 0.0 {
            return Transform {
                position,
                rotation: rotation.normalize().as_quat(),
                scale,
            };
        }
    }
    tracing::warn!(%uuid, "Hierarchy move: could not decompose the new local transform");
    Transform {
        position: if position.is_finite() {
            position
        } else {
            old.position
        },
        ..old
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::undo::Placement;
    use engine_assets::MaterialData;
    use engine_scene::{
        AnimationPreview, GlobalTransform, PhysicsTeleport, PreviousTransform,
        RenderGlobalTransform, RigidBodyComponent, SerializedEntity,
    };
    use glam::{Mat4, Quat};
    use std::collections::BTreeMap;
    use tracing_subscriber::prelude::*;

    fn spawn_pose(
        scene: &mut Scene,
        parent: Option<Entity>,
        pose: Transform,
    ) -> Result<(Entity, Uuid)> {
        let entity = scene.spawn()?;
        scene.set_transform(entity, pose)?;
        if parent.is_some() {
            scene.set_parent(entity, parent)?;
        }
        let uuid = scene.uuid(entity).context("fixture has a UUID")?;
        Ok((entity, uuid))
    }

    fn global(scene: &Scene, entity: Entity) -> Result<Mat4> {
        Ok(scene
            .component::<GlobalTransform>(entity)
            .context("fixture has a world transform")?
            .0)
    }

    fn local(scene: &Scene, entity: Entity) -> Result<Transform> {
        Ok(*scene
            .component::<Transform>(entity)
            .context("fixture has a local transform")?)
    }

    fn pose_bits(pose: Transform) -> ([u32; 3], [u32; 4], [u32; 3]) {
        (
            pose.position.to_array().map(f32::to_bits),
            pose.rotation.to_array().map(f32::to_bits),
            pose.scale.to_array().map(f32::to_bits),
        )
    }

    fn fixture_local() -> Transform {
        Transform {
            position: Vec3::new(-0.0, 1.7, -0.45),
            rotation: Quat::from_rotation_x(0.31),
            scale: Vec3::new(0.75, 1.25, 0.5),
        }
    }

    #[test]
    fn daylight_preview_leaves_serialized_scene_dirtiness_and_undo_unchanged() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let (sun, uuid) = spawn_pose(state.scene_mut(), None, fixture_local())?;
        let (other, other_id) = spawn_pose(state.scene_mut(), None, Transform::default())?;
        for entity in [sun, other] {
            state
                .scene_mut()
                .set_light(entity, engine_scene::LightComponent::directional())?;
            state
                .scene_mut()
                .set_day_cycle(entity, engine_scene::DayCycle::default())?;
        }
        let encode = |state: &EditorState| -> Result<String> {
            Ok(SceneFile::from_scene(
                state.scene(),
                &SerializeContext {
                    assets: &state.assets,
                },
                &state.components,
            )?
            .to_ron()?)
        };
        let authored = encode(&state)?;
        let revision = state.scene_revision();
        state.set_day_cycle_preview(other_id, Some(360));
        assert_eq!(
            state.day_cycle_preview(),
            None,
            "only the active light renders"
        );
        state.set_day_cycle_preview(uuid, Some(720));
        assert_eq!(state.day_cycle_preview(), Some((uuid, 720)));
        state.set_day_cycle_preview(uuid, Some(1_440));
        assert_eq!(state.day_cycle_preview(), Some((uuid, 720)));
        state.set_day_cycle_preview(uuid, Some(1_439));
        assert_eq!(state.day_cycle_preview(), Some((uuid, 1_439)));
        assert_eq!(state.scene_revision(), revision);
        assert_eq!(encode(&state)?, authored);
        assert!(!state.is_dirty());
        assert!(!state.undo.can_undo());

        state.set_day_cycle_preview(uuid, None);
        assert_eq!(state.day_cycle_preview(), None);
        state.set_day_cycle_preview(uuid, Some(0));
        state.play()?;
        assert_eq!(state.day_cycle_preview(), None);
        state.stop();
        assert_eq!(state.day_cycle_preview(), None);
        assert_eq!(encode(&state)?, authored);

        state.set_day_cycle_preview(uuid, Some(720));
        state
            .scene_mut()
            .set_light(sun, engine_scene::LightComponent::point())?;
        assert_eq!(
            state.day_cycle_preview(),
            None,
            "point lights cannot preview"
        );
        state.new_scene()?;
        assert_eq!(state.day_cycle_preview(), None);
        Ok(())
    }

    #[test]
    fn edit_mode_previews_the_selected_clip_without_editing_the_scene() -> Result<()> {
        let root = tempfile::tempdir()?;
        let asset_path: AssetPath = "arm.glb".parse()?;
        std::fs::write(
            root.path().join("arm.glb"),
            crate::asset_browser::skinned_arm_fixture::skinned_arm_glb(),
        )?;
        let mut state = EditorState::with_root(root.path(), LogBuffer::new(8))?;
        let model = state.assets.load_gltf_model(&asset_path)?;
        let entity = state.scene_mut().spawn()?;
        let uuid = state.scene().uuid(entity).context("fixture entity UUID")?;
        let mut animator = engine_scene::Animator::new(model, 0, 0);
        animator.clip = "bend".into();
        state.scene_mut().set_animator(entity, animator)?;
        let authored = state.serialize(uuid, "Animator")?;
        let frame = Duration::from_millis(80);
        let sample = |state: &EditorState| -> Result<Mat4> {
            let pose = state
                .scene()
                .render_skin_pose(entity)
                .context("preview skin pose")?;
            pose.palette().get(1).copied().context("preview elbow")
        };
        let mut input = InputState::default();
        state.update_scene(frame, &mut input)?;
        let first = sample(&state)?;
        state.update_scene(frame, &mut input)?;
        assert_eq!(
            sample(&state)?,
            first,
            "Edit holds at the clip's first frame"
        );

        let playing = AnimationPreview::Playing;
        state.scene_mut().set_animation_preview(entity, playing)?;
        state.update_scene(frame, &mut input)?;
        state.update_scene(frame, &mut input)?;
        assert_ne!(sample(&state)?, first);
        assert_eq!(state.mode(), EditorMode::Edit);
        assert!(!state.title().starts_with('*'));
        assert_eq!(state.serialize(uuid, "Animator")?, authored);

        // A chosen moment stays put, also when it is the first thing asked.
        let time = |state: &EditorState| state.scene().animation(entity).map(|now| now.time);
        let running = sample(&state)?;
        for preview in [AnimationPreview::Playing, AnimationPreview::Off] {
            state.scene_mut().set_animation_preview(entity, preview)?;
            state.update_scene(frame, &mut input)?;
            let held = AnimationPreview::Held(0.16);
            state.scene_mut().set_animation_preview(entity, held)?;
            for _ in 0..2 {
                state.update_scene(frame, &mut input)?;
                assert_eq!(time(&state), Some(0.16));
                assert!(sample(&state)?.abs_diff_eq(running, 1e-5));
            }
        }
        state.scene_mut().set_animation_preview(entity, playing)?;
        state.update_scene(frame, &mut input)?;
        assert!(time(&state).is_some_and(|time| (time - 0.24).abs() < 1e-5));
        let past = AnimationPreview::Held(99.0);
        state.scene_mut().set_animation_preview(entity, past)?;
        state.update_scene(frame, &mut input)?;
        assert!(time(&state).is_some_and(|time| time < 99.0));

        let off = AnimationPreview::Off;
        state.scene_mut().set_animation_preview(entity, off)?;
        state.update_scene(frame, &mut input)?;
        assert_eq!(sample(&state)?, first);
        assert_eq!(state.serialize(uuid, "Animator")?, authored);

        // The previewed clip is a choice of its own: the default one stays.
        let name =
            |state: &EditorState| state.scene().animation(entity).map(|now| now.name.clone());
        assert_eq!(name(&state).as_deref(), Some("bend"));
        state
            .scene_mut()
            .set_animation_preview_clip(entity, Some(0))?;
        for (preview, clip) in [(playing, "idle"), (off, "bend"), (playing, "idle")] {
            state.scene_mut().set_animation_preview(entity, preview)?;
            state.update_scene(frame, &mut input)?;
            assert_eq!(name(&state).as_deref(), Some(clip));
        }
        // Another clip begins from its start, and goes on playing.
        state
            .scene_mut()
            .set_animation_preview_clip(entity, Some(1))?;
        state.update_scene(frame, &mut input)?;
        assert_eq!(name(&state).as_deref(), Some("bend"));
        let start = time(&state).context("the bend clip plays")?;
        assert!(start <= frame.as_secs_f32());
        state.update_scene(frame, &mut input)?;
        assert!(time(&state).is_some_and(|time| time > start));
        assert!(!state.title().starts_with('*'));
        assert_eq!(state.serialize(uuid, "Animator")?, authored);
        Ok(())
    }

    #[test]
    fn authored_bone_attachment_offset_edit_round_trips_through_undo_redo() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let owner = state.scene_mut().spawn()?;
        let owner = state.scene().uuid(owner).context("owner UUID")?;
        let prop = state.scene_mut().spawn()?;
        let uuid = state.scene().uuid(prop).context("prop UUID")?;
        let before = engine_scene::BoneAttachment {
            owner,
            bone: "Elbow".into(),
            ..Default::default()
        };
        state
            .scene_mut()
            .set_bone_attachment(prop, before.clone())?;
        state.begin_edit(uuid, "BoneAttachment")?;
        let mut after = before.clone();
        after.offset.position = Vec3::new(0.0, 0.1, 0.2);
        state.scene_mut().set_bone_attachment(prop, after.clone())?;
        state.finish_edit()?;
        state.undo_or_redo(false)?;
        assert_eq!(
            state
                .scene()
                .component::<engine_scene::BoneAttachment>(prop)
                .as_deref(),
            Some(&before)
        );
        state.undo_or_redo(true)?;
        assert_eq!(
            state
                .scene()
                .component::<engine_scene::BoneAttachment>(prop)
                .as_deref(),
            Some(&after)
        );
        Ok(())
    }

    #[test]
    fn stop_drops_the_play_session_with_live_audio() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let project = Project::create(directory.path().join("audio"), "Audio Stop", None)?;
        let assets = project.assets_root().to_owned();
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/audio/save_demo/fountain.wav"
            ),
            assets.join("loop.wav"),
        )?;
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let emitter = state.scene_mut().spawn()?;
        state.scene_mut().set_audio_source(
            emitter,
            engine_scene::AudioSource {
                clip: "loop.wav".into(),
                looped: true,
                ..Default::default()
            },
        )?;
        state.play()?;
        state
            .simulation_mut()
            .context("play opened a Simulation")?
            .set_audio_mixer(engine_audio::AudioMixer::mock(assets));
        state.update_scene(Duration::ZERO, &mut InputState::default())?;
        assert_eq!(
            state.simulation().map(Simulation::active_audio_voices),
            Some(1)
        );
        state.stop();
        assert!(state.simulation().is_none());
        assert_eq!(state.mode(), EditorMode::Edit);
        Ok(())
    }

    #[test]
    fn project_startup_opens_the_saved_scene_and_preserves_the_root_in_play() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("Новый проект");
        let project = Project::create(&root, "Harbor", None)?;
        let relocated_assets = root.join("Игровые ресурсы");
        std::fs::rename(project.assets_root(), &relocated_assets)?;
        std::fs::write(
            root.join("project.ron"),
            r#"(version: 1, id: "harbor", name: "Harbor",
                start_scene: "Игровые ресурсы/scenes/main.ron",
                asset_root: "Игровые ресурсы",
                languages: ["ru", "en"], default_language: "en")"#,
        )?;
        let project = Project::open(&root)?;
        let file = SceneFile::read(project.startup_scene_path())?;
        let initial_address = project.startup_scene().clone();
        let relocated_assets = project.assets_root().to_owned();
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        assert_eq!(state.scene_path(), Some(&initial_address));
        assert_eq!(state.scene().entity_count(), file.entities.len());
        assert!(!state.is_dirty());
        assert_eq!(state.asset_browser.root(), relocated_assets.as_path());
        assert_eq!(state.assets.root(), relocated_assets.as_path());
        assert_eq!(state.title(), "scenes/main.ron | Harbor");
        assert!(state.simulation().is_none());
        state.play()?;
        assert_eq!(state.assets.root(), relocated_assets.as_path());
        assert_eq!(
            state.simulation().and_then(Simulation::active_scene),
            Some(&initial_address)
        );
        state.pause()?;
        assert!(state.simulation().is_some());
        state.stop();
        assert_eq!(state.scene_path(), Some(&initial_address));
        assert!(state.simulation().is_none());
        Ok(())
    }

    #[test]
    fn stop_after_a_play_transition_restores_the_authored_scene() -> Result<()> {
        use engine_gameplay::{Fact, StateValue};
        use engine_scene::ScriptComponent;

        let directory = tempfile::tempdir()?;
        let root = directory.path().join("Game State Test");
        let project = Project::create(&root, "Game State Test", None)?;
        let initial_address = project.startup_scene().clone();
        let source_path = project.startup_scene_path().to_owned();
        let source_bytes = std::fs::read(&source_path)?;
        let assets_root = project.assets_root().to_owned();
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;

        let mut interior = Scene::new();
        let arrival = interior.spawn()?;
        interior.set_tag(arrival, Tag("Arrival".into()))?;
        SceneFile::from_scene(
            &interior,
            &SerializeContext {
                assets: &state.assets,
            },
            &state.components,
        )?
        .write_atomic(&assets_root.join("scenes/interior.ron"))?;
        std::fs::create_dir_all(assets_root.join("scripts"))?;
        std::fs::write(
            assets_root.join("scripts/visit.luau"),
            r#"return { on_update = function()
                State.set("visited_interior", true)
                Game.state.inventory = { key = 1 }
                Game.change_scene("scenes/interior.ron", "Arrival")
            end }"#,
        )?;

        // This entity has never been written to the authored scene file.
        state.create_entity(None, None)?;
        let author_only = state.selected.context("the new entity is selected")?;
        let author_entity = state.resolve(author_only)?;
        state
            .scene_mut()
            .set_script(author_entity, ScriptComponent::new("scripts/visit.luau"))?;

        state.play()?;
        let play_revision = state.scene_revision();
        let asset_revision = state.asset_cache_revision();
        state.update_scene(Duration::from_millis(17), &mut InputState::default())?;
        assert_ne!(state.scene_revision(), play_revision);
        assert_eq!(state.asset_cache_revision(), asset_revision);
        let simulation = state.simulation().context("Play is active")?;
        assert_eq!(
            simulation.active_scene(),
            Some(&"scenes/interior.ron".parse()?)
        );
        assert!(
            simulation
                .visited_scenes()
                .any(|path| path == &initial_address)
        );
        assert_eq!(
            simulation.facts().get("visited_interior")?,
            Some(&Fact::Bool(true)),
        );
        let StateValue::Table(entries) = simulation.game_state_snapshot()? else {
            anyhow::bail!("Game.state should be a table");
        };
        assert!(entries.iter().any(|(key, value)| {
            matches!(key, StateValue::String(name) if name == "inventory")
                && matches!(value, StateValue::Table(_))
        }));
        assert!(state.resolve(author_only).is_err());
        assert_eq!(state.selected, None);

        state.stop();
        assert_eq!(state.mode(), EditorMode::Edit);
        assert!(state.simulation().is_none());
        assert_eq!(state.resolve(author_only)?, author_entity);
        assert!(state.is_dirty());
        assert_eq!(std::fs::read(source_path)?, source_bytes);
        Ok(())
    }

    #[test]
    fn reparent_keeps_world_pose_and_undo_redo_restore_exact_local_pose() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let old_parent = Transform {
            position: Vec3::new(2.0, -1.0, 1.0),
            rotation: Quat::from_rotation_y(0.65),
            scale: Vec3::splat(1.5),
        };
        let new_parent = Transform {
            position: Vec3::new(-3.0, 1.0, 2.0),
            rotation: Quat::from_rotation_z(-0.82),
            scale: Vec3::splat(2.5),
        };
        let old_local = fixture_local();
        let scene = state.scene_mut();
        let (old, old_uuid) = spawn_pose(scene, None, old_parent)?;
        let (new, new_uuid) = spawn_pose(scene, None, new_parent)?;
        spawn_pose(scene, Some(old), Transform::default())?;
        let (child, child_uuid) = spawn_pose(scene, Some(old), old_local)?;
        spawn_pose(scene, Some(old), Transform::default())?;
        spawn_pose(scene, Some(new), Transform::default())?;
        let expected_world = old_parent.matrix() * old_local.matrix();
        // A sibling edit can precede the drag/drop within the same UI frame.
        // Never read the still-stale GlobalTransform as the pose to preserve.
        assert_eq!(global(scene, child)?, Mat4::IDENTITY);
        let before = Placement {
            parent: Some(old_uuid),
            index: 1,
        };
        let after = Placement {
            parent: Some(new_uuid),
            index: 1,
        };

        state.reparent(child_uuid, Some(new_uuid))?;
        state.scene_mut().propagate_transforms();
        assert_eq!(Placement::capture(state.scene(), child_uuid)?, after);
        assert!(global(state.scene(), child)?.abs_diff_eq(expected_world, 1e-5));
        let moved = pose_bits(local(state.scene(), child)?);
        assert_ne!(moved, pose_bits(old_local));

        state.undo_or_redo(false)?;
        assert!(!state.undo.can_undo(), "one move is exactly one command");
        assert_eq!(Placement::capture(state.scene(), child_uuid)?, before);
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(old_local)
        );
        state.undo_or_redo(true)?;
        assert!(!state.undo.can_redo());
        assert_eq!(Placement::capture(state.scene(), child_uuid)?, after);
        assert_eq!(pose_bits(local(state.scene(), child)?), moved);
        Ok(())
    }

    #[test]
    fn reparent_under_nonuniform_scale_preserves_position_with_finite_trs() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let old_parent = Transform {
            position: Vec3::new(8.0, -2.5, 3.0),
            rotation: Quat::from_rotation_z(0.53),
            scale: Vec3::new(2.0, 0.5, 3.0),
        };
        let new_parent = Transform {
            position: Vec3::new(-6.0, 5.0, 4.0),
            rotation: Quat::from_rotation_y(0.77),
            scale: Vec3::new(0.7, 3.0, 1.5),
        };
        let scene = state.scene_mut();
        let (old, _) = spawn_pose(scene, None, old_parent)?;
        let (_, new_uuid) = spawn_pose(scene, None, new_parent)?;
        let (child, child_uuid) = spawn_pose(scene, Some(old), fixture_local())?;
        scene.propagate_transforms();
        let world = global(scene, child)?;
        let full_local = new_parent.matrix().inverse() * world;
        assert!(
            full_local
                .x_axis
                .truncate()
                .dot(full_local.y_axis.truncate())
                .abs()
                > 0.1
        );
        state.reparent(child_uuid, Some(new_uuid))?;
        state.scene_mut().propagate_transforms();
        let moved = global(state.scene(), child)?;
        assert!(local(state.scene(), child)?.matrix().is_finite());
        assert!(moved.is_finite());
        assert!(
            moved
                .w_axis
                .truncate()
                .abs_diff_eq(world.w_axis.truncate(), 1e-4)
        );
        Ok(())
    }

    #[test]
    fn reparent_to_root_keeps_world_pose() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let scene = state.scene_mut();
        let parent = Transform {
            position: Vec3::new(2.0, 1.0, 4.0),
            rotation: Quat::from_rotation_y(-0.43),
            scale: Vec3::splat(1.5),
        };
        let (parent_entity, _) = spawn_pose(scene, None, parent)?;
        let (child, child_uuid) = spawn_pose(scene, Some(parent_entity), fixture_local())?;
        let (other, _) = spawn_pose(scene, None, Transform::default())?;
        state.reparent(child_uuid, None)?;
        state.scene_mut().propagate_transforms();
        assert_eq!(state.scene().roots(), &[parent_entity, other, child]);
        assert!(
            global(state.scene(), child)?
                .abs_diff_eq(parent.matrix() * fixture_local().matrix(), 1e-5)
        );
        Ok(())
    }

    #[test]
    fn same_parent_reorder_does_not_change_local_bits() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let scene = state.scene_mut();
        let (parent, parent_uuid) = spawn_pose(
            scene,
            None,
            Transform {
                scale: Vec3::new(2.0, 0.4, 1.5),
                ..Default::default()
            },
        )?;
        let (child, child_uuid) = spawn_pose(scene, Some(parent), fixture_local())?;
        let (other, _) = spawn_pose(scene, Some(parent), Transform::default())?;
        state.reparent(child_uuid, Some(parent_uuid))?;
        assert_eq!(
            state
                .scene()
                .children(parent)
                .context("ordered children")?
                .0,
            [other, child]
        );
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(fixture_local())
        );
        state.undo_or_redo(false)?;
        assert_eq!(
            state
                .scene()
                .children(parent)
                .context("ordered children")?
                .0,
            [child, other]
        );
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(fixture_local())
        );
        Ok(())
    }

    #[test]
    fn rejected_reparent_cycle_leaves_placement_pose_and_history_intact() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let scene = state.scene_mut();
        let (root, root_uuid) = spawn_pose(scene, None, fixture_local())?;
        let (child, child_uuid) = spawn_pose(scene, Some(root), Transform::default())?;
        assert!(state.reparent(root_uuid, Some(child_uuid)).is_err());
        assert_eq!(state.scene().roots(), &[root]);
        assert_eq!(state.scene().parent(child), Some(root));
        assert_eq!(
            pose_bits(local(state.scene(), root)?),
            pose_bits(fixture_local())
        );
        assert!(!state.undo.can_undo());
        Ok(())
    }

    #[test]
    fn reparent_below_singular_parent_warns_and_keeps_local_pose() -> Result<()> {
        let logs = LogBuffer::new(8);
        let mut state = EditorState::new(logs.clone())?;
        let scene = state.scene_mut();
        let (singular_root, _) = spawn_pose(
            scene,
            None,
            Transform {
                scale: Vec3::new(1.0, 0.0, 2.0),
                rotation: Quat::from_rotation_x(0.57),
                ..Default::default()
            },
        )?;
        let (parent, parent_uuid) = spawn_pose(scene, Some(singular_root), fixture_local())?;
        let (child, child_uuid) = spawn_pose(scene, None, fixture_local())?;

        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(logs.clone()),
            || state.reparent(child_uuid, Some(parent_uuid)),
        )?;
        assert_eq!(state.scene().parent(child), Some(parent));
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(fixture_local())
        );
        let records = logs.snapshot();
        assert!(records.iter().any(|record| {
            record.level == tracing::Level::WARN
                && record
                    .message
                    .contains("new parent world matrix is not invertible")
        }));
        state.undo_or_redo(false)?;
        assert_eq!(state.scene().parent(child), None);
        state.undo_or_redo(true)?;
        assert_eq!(state.scene().parent(child), Some(parent));
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(fixture_local())
        );
        Ok(())
    }

    #[test]
    fn reparent_in_play_teleports_new_physics_root_without_touching_edit_scene() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let scene = state.scene_mut();
        let parent_pose = Transform {
            position: Vec3::new(8.0, -2.0, 3.0),
            rotation: Quat::from_rotation_y(0.55),
            ..Default::default()
        };
        let (parent, parent_uuid) = spawn_pose(scene, None, parent_pose)?;
        let (child, child_uuid) = spawn_pose(scene, Some(parent), fixture_local())?;
        scene.set_rigid_body(child, RigidBodyComponent::default())?;
        state.play()?;
        let child = state.resolve(child_uuid)?;

        state.reparent(child_uuid, None)?;
        let moved = local(state.scene(), child)?;
        assert_eq!(state.scene().parent(child), None);
        assert_eq!(
            state.scene().component::<PhysicsTeleport>(child).as_deref(),
            Some(&PhysicsTeleport(true))
        );
        assert_eq!(
            state
                .scene()
                .component::<PreviousTransform>(child)
                .as_deref(),
            Some(&PreviousTransform(moved))
        );
        state.pause()?;
        state.update_scene(Duration::ZERO, &mut InputState::default())?;
        let render = state
            .scene()
            .component::<RenderGlobalTransform>(child)
            .context("Play clone has a render pose")?
            .0;
        assert!(render.abs_diff_eq(parent_pose.matrix() * fixture_local().matrix(), 1e-5));
        state.stop();
        let child = state.resolve(child_uuid)?;
        assert_eq!(
            state.scene().parent(child),
            Some(state.resolve(parent_uuid)?)
        );
        assert_eq!(
            pose_bits(local(state.scene(), child)?),
            pose_bits(fixture_local())
        );
        assert!(!state.undo.can_undo());
        Ok(())
    }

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
    fn a_model_that_is_back_on_disk_replaces_its_placeholder() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Models", None)?;
        let model = project.assets_root().join("models/people.glb");
        std::fs::create_dir_all(project.assets_root().join("models"))?;
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let uuid = Uuid::new_v4();
        let mesh = [
            ("mesh", "models/people.glb#mesh0.0"),
            ("material", "builtin://default_material"),
        ];
        state.load_scene(
            "scenes/main.ron".parse()?,
            SceneFile {
                version: 1,
                entities: vec![SerializedEntity {
                    uuid,
                    parent: None,
                    components: BTreeMap::from([(
                        "MeshComponent".into(),
                        mesh.into_iter()
                            .map(|(field, path)| (field, ron::Value::from(path)))
                            .collect(),
                    )]),
                }],
            },
        )?;
        state.select(uuid)?;
        state.create_entity(None, Some(Primitive::Cube))?;
        let missing = |state: &EditorState| -> Result<bool> {
            Ok(state
                .scene()
                .component::<MeshComponent>(state.resolve(uuid)?)
                .context("mesh")?
                .source_mesh_path
                .is_some())
        };
        state.files_may_have_changed()?;
        assert!(missing(&state)?);

        std::fs::write(
            model,
            include_bytes!("../../../assets/models/skinned_townsfolk.glb"),
        )?;
        state.files_may_have_changed()?;
        assert!(!missing(&state)?);
        // The unsaved work and its history stay.
        assert_eq!(state.scene().roots().len(), 2);
        assert!(state.is_dirty());
        state.undo_or_redo(false)?;
        assert_eq!(state.scene().roots().len(), 1);
        assert!(!missing(&state)?);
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
    fn undo_back_to_the_saved_scene_leaves_nothing_to_save() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let project = Project::create(folder.path(), "Saved", None)?;
        let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
        let address = state.scene_path().context("the start scene")?.clone();
        let file = state.assets.root().join(address.to_string());
        state.create_entity(None, None)?;
        state.save_scene(address, &file)?;
        assert!(!state.is_dirty());
        state.undo_or_redo(false)?;
        assert!(state.is_dirty(), "the file still has the entity");
        state.undo_or_redo(true)?;
        assert!(!state.is_dirty());
        // The saved state is gone once another edit replaces it.
        state.undo_or_redo(false)?;
        state.create_entity(None, None)?;
        state.undo_or_redo(false)?;
        assert!(state.is_dirty());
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
        assert!(state.undo.can_redo() && !state.is_dirty());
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
