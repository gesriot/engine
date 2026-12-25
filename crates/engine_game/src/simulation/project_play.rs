//! Project-only lifecycle work; the ordinary fixed-step loop stays independent
//! of scene IO and does not allocate when there are no queued game commands.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use engine_assets::{AssetPath, AssetServer};
use engine_core::{InputState, Key};
use engine_gameplay::{
    BodyVelocity, Clock, ClockSnapshot, DialogueActive, DialogueMemory, Facts, FactsCatalog,
    GameSnapshot, ItemCatalog, ItemCatalogWatcher, Journal, SceneSnapshot, SlotStore, StateValue,
    new_game_equipment, new_game_inventories,
};
use engine_project::Project;
use engine_scene::{
    ComponentRegistry, DeserializeContext, Equipment, EquipmentSlots, Inventory, ItemPickup, Scene,
    SceneFile, SerializeContext, Uuid,
};
use engine_scripting::{GameCommand, ScriptContext, ScriptRuntime};
use glam::Vec3;

use super::{FIXED_SECONDS, Simulation, SimulationError, TickAssets};

pub(super) struct ProjectPlay {
    start: AssetPath,
    initial_clock: Clock,
    active: AssetPath,
    // The live scene is in ScriptContext, not duplicated in this map.
    visited: BTreeMap<AssetPath, SceneSnapshot>,
    camera: Option<Uuid>,
    pub(super) pending_spawn: Option<Uuid>,
    revision: u64,
    runtime_camera_required: bool,
    prefab_watcher: crate::PrefabWatcher,
    item_watcher: ItemCatalogWatcher,
    watch_files: bool,
}

struct PreparedScene {
    context: ScriptContext,
    scripts: Option<ScriptRuntime>,
    accumulator: f64,
    camera: Option<Uuid>,
}

impl Simulation {
    // Tests have to opt into explicit throwaway storage. Keep the system
    // saves/settings entry point available only to production hosts.
    #[cfg(not(test))]
    pub fn for_project(scene: Scene, project: &Project, active: Option<AssetPath>) -> Self {
        let slots = SlotStore::new(project.saves_dir(), project.id().to_owned());
        Self::for_project_with_settings(
            scene,
            project,
            active,
            slots,
            engine_project::PlayerSettings::load(project),
        )
    }

    #[cfg(test)]
    pub(crate) fn for_project_with_slots(
        scene: Scene,
        project: &Project,
        active: Option<AssetPath>,
        slots: SlotStore,
    ) -> Self {
        let path = slots.root().join("settings.ron");
        Self::for_project_with_settings(
            scene,
            project,
            active,
            slots,
            engine_project::PlayerSettings::load_at(project, path),
        )
    }

    fn for_project_with_settings(
        scene: Scene,
        project: &Project,
        active: Option<AssetPath>,
        slots: SlotStore,
        settings: engine_project::PlayerSettings,
    ) -> Self {
        let mut simulation = Self::new(scene);
        simulation.context_mut().actions = settings.actions().clone();
        simulation.context_mut().game.store = Some(slots);
        let catalog = FactsCatalog::read_project(project.root()).unwrap_or_else(|error| {
            tracing::error!(%error, detail = ?error, "Cannot read project facts catalog");
            FactsCatalog::default()
        });
        let context = simulation.context_mut();
        context.game.catalog = catalog;
        context.game.equipment_slots = project.equipment_slots().to_vec();
        context.game.items = ItemCatalog::read(project.assets_root()).unwrap_or_else(|error| {
            tracing::error!(%error, detail = ?error, "Cannot read project item catalog");
            ItemCatalog::default()
        });
        let config = project.clock();
        let initial_clock = Clock::from_snapshot(ClockSnapshot {
            day: config.day,
            seconds: f64::from(config.minute_of_day) * 60.0,
            scale: config.scale,
        })
        .expect("project loading validates the authored clock");
        context.game.clock = initial_clock;
        context
            .dialogue
            .configure(project.assets_root(), project.dialogue_rules());
        let (localization, _) = engine_localization::Localization::load(
            project.root(),
            project.languages(),
            project.default_language(),
        );
        simulation
            .presentation_mut()
            .localize(project.name().to_owned(), localization);
        simulation.presentation_mut().set_player_settings(settings);
        simulation.project = Some(ProjectPlay {
            start: project.startup_scene().clone(),
            initial_clock,
            active: active.unwrap_or_else(|| {
                // An unsaved Edit scene must not alias a real authored file.
                format!("__unsaved__/{}.ron", Uuid::new_v4())
                    .parse()
                    .expect("the synthetic scene address is a UUID-based relative asset path")
            }),
            visited: BTreeMap::new(),
            camera: None,
            pending_spawn: None,
            revision: 0,
            runtime_camera_required: false,
            prefab_watcher: crate::PrefabWatcher::default(),
            item_watcher: ItemCatalogWatcher::default(),
            watch_files: true,
        });
        simulation
    }

    /// A standalone game needs a usable camera before replacing its world.
    /// Editor Play can also simulate scenes with only the editor camera.
    pub fn require_runtime_camera(&mut self) {
        if let Some(project) = &mut self.project {
            project.runtime_camera_required = true;
        }
    }

    /// Look for changed project files while the game runs (the default). Each
    /// look costs several milliseconds of a frame on Windows, so hosts turn it
    /// off while the player holds the mouse: nobody can edit a file then.
    pub fn set_watch_files(&mut self, watch: bool) {
        if let Some(project) = &mut self.project {
            project.watch_files = watch;
        }
        if let Some(context) = &mut self.context {
            context.residents.set_watch_files(watch);
        }
    }

    pub fn active_scene(&self) -> Option<&AssetPath> {
        self.project.as_ref().map(|project| &project.active)
    }

    pub fn visited_scenes(&self) -> impl Iterator<Item = &AssetPath> {
        self.project
            .iter()
            .flat_map(|project| std::iter::once(&project.active).chain(project.visited.keys()))
    }

    pub fn scene_revision(&self) -> u64 {
        self.project.as_ref().map_or(0, |project| project.revision)
    }

    pub fn facts(&self) -> &Facts {
        &self.context().game.facts
    }

    /// Every fact a script can read, with its value and whether the game has
    /// already changed it from the default in `facts.ron`.
    pub fn current_facts(&self) -> impl Iterator<Item = (&str, &engine_gameplay::Fact, bool)> {
        let game = &self.context().game;
        let defaults = game
            .catalog
            .facts
            .iter()
            .filter(|(key, _)| game.facts.get(key).is_ok_and(|fact| fact.is_none()))
            .map(|(key, fact)| (key.as_str(), fact, false));
        game.facts
            .iter()
            .map(|(key, fact)| (key, fact, true))
            .chain(defaults)
    }

    pub fn game_inventory(&self, name: &str) -> Option<&Inventory> {
        self.context().game.inventories.get(name)
    }

    pub fn game_equipment(&self, name: &str) -> Option<&EquipmentSlots> {
        self.context().game.equipment.get(name)
    }

    pub fn journal(&self) -> &Journal {
        &self.context().game.journal
    }

    pub fn dialogue(&self) -> Option<&DialogueActive> {
        self.context().dialogue.active()
    }

    pub fn dialogue_memories(&self) -> &BTreeMap<Uuid, DialogueMemory> {
        self.context().dialogue.memories()
    }

    /// The authored title key, if the group still exists in the project catalog.
    pub fn journal_group_title(&self, group: &str) -> Option<&str> {
        self.context()
            .game
            .catalog
            .journal
            .get(group)
            .map(|item| item.title.as_str())
    }

    pub fn game_state_snapshot(&self) -> Result<StateValue, SimulationError> {
        match &self.scripts {
            Some(scripts) => Ok(scripts.capture_game_state()?),
            None => Ok(empty_state()),
        }
    }

    /// Used by the runtime when a slot restores a specific camera. With no
    /// restored choice, ordinary hierarchy-order selection is unchanged.
    pub fn preferred_camera(&self) -> Option<Uuid> {
        let camera = self.project.as_ref()?.camera?;
        self.scene().render_camera(camera).map(|_| camera)
    }

    pub fn tick_project_with_input(
        &mut self,
        raw_dt: Duration,
        assets: &mut AssetServer,
        input: &mut InputState<Key>,
    ) -> Result<(), SimulationError> {
        // Publish authored prefab changes before the first gameplay hook of
        // the frame, never while Luau or Rapier is borrowing the document.
        let watch = self.project.as_ref().is_some_and(|play| play.watch_files);
        if watch && let (Some(project), Some(context)) = (&mut self.project, &mut self.context) {
            if project.prefab_watcher.refresh(&mut context.scene, assets) > 0 {
                project.revision = project.revision.wrapping_add(1);
            }
            context.prefabs.refresh(assets);
            let scene = &context.scene;
            let inventories = &context.game.inventories;
            let equipment = &context.game.equipment;
            let slots = &context.game.equipment_slots;
            let visited = &project.visited;
            project
                .item_watcher
                .refresh_with(assets.root(), &mut context.game.items, |catalog| {
                    validate_named_inventories(catalog, inventories)?;
                    validate_named_equipment(catalog, equipment, slots)?;
                    validate_scene_items(catalog, scene, slots)?;
                    for (path, snapshot) in visited {
                        validate_snapshot_items(catalog, &snapshot.scene, slots)
                            .map_err(|error| format!("{path}: {error}"))?;
                    }
                    Ok::<(), String>(())
                });
        }
        if watch {
            assets.poll_terrain_changes();
            assets.poll_marker_changes();
            self.presentation_mut().refresh_catalogs();
        }
        self.tick_with_assets_and_input(raw_dt, TickAssets::Project(assets), input)?;
        let revision = self.scene_revision();
        self.finish_project_tick(assets);
        if self.scene_revision() != revision {
            self.scene_mut().update_animation_poses(assets, 0.0, true);
            self.refresh_equipment_visuals(assets);
            self.scene_mut().apply_bone_attachments();
            self.sync_audio();
        }
        Ok(())
    }

    fn finish_project_tick(&mut self, assets: &mut AssetServer) {
        if self.context().game.commands.is_empty() {
            return;
        }
        let mut commands = std::mem::take(&mut self.context_mut().game.commands);
        for command in commands.drain(..) {
            let operation = match &command {
                GameCommand::Save { .. } => "Game.save",
                GameCommand::Load { .. } => "Game.load",
                GameCommand::ChangeScene { .. } => "Game.change_scene",
                GameCommand::NewGame => "Game.new_game",
            };
            match self.apply_game_command(command, assets) {
                // Once the world changes, the remaining requests belonged to
                // scripts of the old scene and must not be replayed in the new one.
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    // This is a deferred content error, not a failed simulation.
                    // Report it to terminal and editor Console without pausing.
                    tracing::error!(operation, %error, detail = ?error, "Game request failed");
                }
            }
        }
        self.context_mut().game.commands = commands;
    }

    // The boolean signals that a successful command replaced the current world.
    pub(super) fn apply_game_command(
        &mut self,
        command: GameCommand,
        assets: &mut AssetServer,
    ) -> Result<bool, SimulationError> {
        match command {
            GameCommand::Save { slot, label } => {
                let snapshot = self.capture_game(assets)?;
                self.store()?.save(&slot, label.as_deref(), &snapshot)?;
                tracing::info!(%slot, scene = %snapshot.active_scene, "Game saved");
                Ok(false)
            }
            GameCommand::Load { slot } => {
                let snapshot = self.store()?.load(&slot)?;
                let active = snapshot.active_scene.clone();
                self.load_game(snapshot, assets)?;
                self.presentation_mut().reset_after_load();
                tracing::info!(%slot, scene = %active, "Game loaded");
                Ok(true)
            }
            GameCommand::ChangeScene { path, spawn } => {
                self.change_scene(path, &spawn, assets)?;
                Ok(true)
            }
            GameCommand::NewGame => {
                let start = self.project()?.start.clone();
                let scene = read_scene(&start, assets.root())?;
                let prepared = prepare(authored_snapshot(scene), &empty_state(), assets, false)?;
                self.check_runtime_camera(&prepared)?;
                validate_scene_items(
                    &self.context().game.items,
                    &prepared.context.scene,
                    &self.context().game.equipment_slots,
                )
                .map_err(SimulationError::InvalidSnapshot)?;
                self.stop_audio();
                self.context_mut().audio.music = None;
                self.context_mut().dialogue.new_game();
                self.context_mut().game.journal = Journal::default();
                self.context_mut().game.inventories = new_game_inventories();
                self.context_mut().game.equipment = new_game_equipment();
                self.context_mut().game.clock = self.project()?.initial_clock;
                self.install(prepared, start, Facts::default(), None);
                self.presentation_mut().reset_after_load();
                self.project_mut()?.visited.clear();
                Ok(true)
            }
        }
    }

    fn store(&self) -> Result<&SlotStore, SimulationError> {
        self.context()
            .game
            .store
            .as_ref()
            .ok_or(SimulationError::ProjectRequired)
    }

    fn project(&self) -> Result<&ProjectPlay, SimulationError> {
        self.project
            .as_ref()
            .ok_or(SimulationError::ProjectRequired)
    }

    fn project_mut(&mut self) -> Result<&mut ProjectPlay, SimulationError> {
        self.project
            .as_mut()
            .ok_or(SimulationError::ProjectRequired)
    }

    fn capture_game(&self, assets: &AssetServer) -> Result<GameSnapshot, SimulationError> {
        let project = self.project()?;
        validate_named_inventories(&self.context().game.items, &self.context().game.inventories)
            .map_err(SimulationError::InvalidSnapshot)?;
        validate_named_equipment(
            &self.context().game.items,
            &self.context().game.equipment,
            &self.context().game.equipment_slots,
        )
        .map_err(SimulationError::InvalidSnapshot)?;
        validate_scene_items(
            &self.context().game.items,
            self.scene(),
            &self.context().game.equipment_slots,
        )
        .map_err(SimulationError::InvalidSnapshot)?;
        let mut scenes = project
            .visited
            .iter()
            .map(|(path, scene)| (path.to_string(), scene.clone()))
            .collect::<BTreeMap<_, _>>();
        let active_scene = project.active.to_string();
        scenes.insert(active_scene.clone(), self.capture_scene(assets)?);
        Ok(GameSnapshot {
            active_scene,
            scenes,
            facts: self.facts().clone(),
            game_state: self.game_state_snapshot()?,
            inventories: self.context().game.inventories.clone(),
            equipment: self.context().game.equipment.clone(),
            music: self.current_music().map(ToString::to_string),
            dialogue: self.context().dialogue.snapshot(),
            journal: self.journal().clone(),
            clock: Some(self.clock().snapshot()),
        })
    }

    fn capture_scene(&self, assets: &AssetServer) -> Result<SceneSnapshot, SimulationError> {
        let scene = self.scene();
        let mut file = SceneFile::from_scene_flattened(
            scene,
            &SerializeContext { assets },
            &ComponentRegistry::new(),
        )?;
        engine_scripting::materialize_flattened_prefab_defaults(scene, &mut file, assets.root())?;
        let scripts = match &self.scripts {
            Some(scripts) => scripts.capture_script_states(scene)?,
            None => BTreeMap::new(),
        };
        let mut velocities = BTreeMap::new();
        scene.visit_physics_bodies(|entity, _, _, _| {
            if let Some(uuid) = scene.uuid(entity)
                && let Some((linear, angular)) = self.physics().dynamic_velocity(entity)
            {
                velocities.insert(
                    uuid,
                    BodyVelocity {
                        linear: linear.to_array(),
                        angular: angular.to_array(),
                    },
                );
            }
        });
        let mut characters = BTreeMap::new();
        scene.visit_character_controllers(|entity, _, _| {
            if let Some(uuid) = scene.uuid(entity)
                && let Some(motion) = self.physics().character_motion(entity)
            {
                characters.insert(uuid, motion);
            }
        });
        Ok(SceneSnapshot {
            scene: file,
            scripts,
            velocities,
            characters,
            residents: self.context().residents.snapshot(scene),
            camera: self
                .preferred_camera()
                .or_else(|| scene.first_render_camera_uuid()),
            accumulator_seconds: self.accumulator,
        })
    }

    fn change_scene(
        &mut self,
        target: AssetPath,
        spawn: &str,
        assets: &mut AssetServer,
    ) -> Result<(), SimulationError> {
        scene_path(&target)?;
        let previous = self.project()?.active.clone();
        let old = self.capture_scene(assets)?;
        let next = if target == previous {
            old.clone()
        } else if let Some(snapshot) = self.project()?.visited.get(&target) {
            snapshot.clone()
        } else {
            authored_snapshot(read_scene(&target, assets.root())?)
        };
        let game_state = self.game_state_snapshot()?;
        let prepared = prepare(next, &game_state, assets, true)?;
        self.check_runtime_camera(&prepared)?;
        validate_scene_items(
            &self.context().game.items,
            &prepared.context.scene,
            &self.context().game.equipment_slots,
        )
        .map_err(SimulationError::InvalidSnapshot)?;
        let arrival = prepared
            .context
            .scene
            .find_unique_by_name(spawn)
            .ok_or_else(|| SimulationError::SpawnPoint {
                scene: target.clone(),
                spawn: spawn.to_owned(),
            })?;
        // Do not publish any change until the replacement and the point are valid.
        let facts = std::mem::take(&mut self.context_mut().game.facts);
        if previous != target {
            let project = self.project_mut()?;
            project.visited.remove(&target);
            project.visited.insert(previous, old);
        }
        self.leave_audio_scene();
        self.install(prepared, target, facts, Some(arrival));
        Ok(())
    }

    fn load_game(
        &mut self,
        snapshot: GameSnapshot,
        assets: &mut AssetServer,
    ) -> Result<(), SimulationError> {
        validate_named_inventories(&self.context().game.items, &snapshot.inventories)
            .map_err(SimulationError::InvalidSnapshot)?;
        validate_named_equipment(
            &self.context().game.items,
            &snapshot.equipment,
            &self.context().game.equipment_slots,
        )
        .map_err(SimulationError::InvalidSnapshot)?;
        let initial_clock = self.project()?.initial_clock;
        let clock = snapshot
            .clock
            .map(engine_gameplay::Clock::from_snapshot)
            .transpose()
            .map_err(|error| SimulationError::InvalidSnapshot(error.to_string()))?
            .unwrap_or(initial_clock);
        let active = parse_scene_path(&snapshot.active_scene)?;
        let music = snapshot
            .music
            .as_deref()
            .map(|value| {
                let path = value.parse::<AssetPath>()?;
                if !path.is_audio_file() {
                    return Err(SimulationError::InvalidSnapshot(format!(
                        "not an audio track: {value}"
                    )));
                }
                Ok(path)
            })
            .transpose()?;
        let mut visible = None;
        let mut visited = BTreeMap::new();
        // A bad inactive scene is still a bad slot. Validate every inhabitant
        // before swapping the live context, but run no inactive scripts/ticks.
        for (path, scene) in snapshot.scenes {
            let address = parse_scene_path(&path)?;
            let prepared = prepare(scene.clone(), &snapshot.game_state, assets, true)?;
            validate_scene_items(
                &self.context().game.items,
                &prepared.context.scene,
                &self.context().game.equipment_slots,
            )
            .map_err(|error| SimulationError::InvalidSnapshot(format!("{address}: {error}")))?;
            if address == active {
                if visible.replace(prepared).is_some() {
                    return Err(SimulationError::InvalidSnapshot(format!(
                        "duplicate scene {address}"
                    )));
                }
            } else if visited.insert(address, scene).is_some() {
                return Err(SimulationError::InvalidSnapshot(format!(
                    "duplicate scene {path}"
                )));
            }
        }
        let prepared = visible.ok_or_else(|| {
            SimulationError::InvalidSnapshot(format!(
                "active scene {active} is missing from the slot"
            ))
        })?;
        self.check_runtime_camera(&prepared)?;
        self.project_mut()?.visited = visited;
        self.stop_audio();
        self.context_mut().audio.music = music;
        self.context_mut().audio.music_fade_seconds = 0.0;
        self.install(prepared, active, snapshot.facts, None);
        let context = self.context_mut();
        context.scene.update_animation_poses(assets, 0.0, true);
        context.scene.apply_bone_attachments();
        context.game.clock = clock;
        context.game.journal = snapshot.journal;
        context.game.inventories = snapshot.inventories;
        context.game.equipment = snapshot.equipment;
        context.dialogue.set_assets(assets.root());
        context.dialogue.restore(
            snapshot.dialogue,
            &context.game.catalog,
            &context.scene,
            &context.game.items,
        );
        Ok(())
    }

    fn check_runtime_camera(&self, prepared: &PreparedScene) -> Result<(), SimulationError> {
        if self.project()?.runtime_camera_required
            && prepared.context.scene.first_render_camera().is_none()
        {
            return Err(SimulationError::InvalidSnapshot(
                "runtime scene has no CameraComponent".into(),
            ));
        }
        Ok(())
    }

    fn install(
        &mut self,
        mut prepared: PreparedScene,
        active: AssetPath,
        facts: Facts,
        spawn: Option<Uuid>,
    ) {
        prepared.context.inherit_input_settings(self.context_mut());
        prepared
            .context
            .navigation
            .inherit(&mut self.context_mut().navigation);
        prepared.context.prefabs = std::mem::take(&mut self.context_mut().prefabs);
        prepared.context.audio = std::mem::take(&mut self.context_mut().audio);
        prepared.context.presentation = std::mem::take(&mut self.context_mut().presentation);
        prepared.context.presentation.clear_ui();
        prepared.context.presentation.cancel_rebind();
        prepared.context.game.store = self.context_mut().game.store.take();
        prepared.context.game.catalog = std::mem::take(&mut self.context_mut().game.catalog);
        prepared.context.game.items = std::mem::take(&mut self.context_mut().game.items);
        prepared.context.game.inventories =
            std::mem::take(&mut self.context_mut().game.inventories);
        prepared.context.game.equipment = std::mem::take(&mut self.context_mut().game.equipment);
        prepared.context.game.equipment_slots =
            std::mem::take(&mut self.context_mut().game.equipment_slots);
        self.equipment_visuals.reset();
        prepared.context.game.journal = std::mem::take(&mut self.context_mut().game.journal);
        prepared.context.game.clock = self.context().game.clock;
        prepared.context.dialogue = std::mem::take(&mut self.context_mut().dialogue);
        prepared.context.dialogue.leave_scene();
        prepared.context.game.facts = facts;
        self.context = Some(prepared.context);
        self.scripts = prepared.scripts;
        self.accumulator = prepared.accumulator;
        let project = self
            .project
            .as_mut()
            .expect("only project commands install replacement scenes");
        project.active = active;
        project.camera = prepared.camera;
        project.pending_spawn = spawn;
        project.prefab_watcher.reset();
        project.revision = project.revision.wrapping_add(1);
    }
}

fn validate_named_inventories(
    catalog: &ItemCatalog,
    inventories: &BTreeMap<String, Inventory>,
) -> Result<(), String> {
    for (name, inventory) in inventories {
        catalog
            .validate_inventory(inventory)
            .map_err(|error| format!("inventory {name:?}: {error}"))?;
    }
    Ok(())
}

fn validate_named_equipment(
    catalog: &ItemCatalog,
    equipment: &BTreeMap<String, EquipmentSlots>,
    slots: &[String],
) -> Result<(), String> {
    for (name, worn) in equipment {
        catalog
            .validate_equipment(worn, slots)
            .map_err(|error| format!("equipment {name:?}: {error}"))?;
    }
    Ok(())
}

fn validate_scene_items(
    catalog: &ItemCatalog,
    scene: &Scene,
    slots: &[String],
) -> Result<(), String> {
    let mut result = Ok(());
    scene.visit_inventories(|entity, inventory| {
        if result.is_ok() {
            result = catalog
                .validate_inventory(inventory)
                .map_err(|error| format!("entity {entity:?}: {error}"));
        }
    });
    scene.visit_item_pickups(|entity, pickup| {
        if result.is_ok() {
            result = catalog
                .validate_stack(&pickup.0)
                .map_err(|error| format!("entity {entity:?}: {error}"));
        }
    });
    scene.visit_equipment(|entity, equipment| {
        if result.is_ok() {
            result = catalog
                .validate_equipment(&equipment.slots, slots)
                .map_err(|error| format!("entity {entity:?}: {error}"));
        }
    });
    result
}

fn validate_snapshot_items(
    catalog: &ItemCatalog,
    file: &SceneFile,
    slots: &[String],
) -> Result<(), String> {
    // Visited snapshots have already flattened prefabs, so the authored
    // components are available without expanding a scene or loading assets.
    for record in &file.entities {
        if let Some(value) = record.components.get("Inventory") {
            let inventory: Inventory = value
                .clone()
                .into_rust()
                .map_err(|error| format!("entity {} inventory: {error}", record.uuid))?;
            catalog
                .validate_inventory(&inventory)
                .map_err(|error| format!("entity {}: {error}", record.uuid))?;
        }
        if let Some(value) = record.components.get("Equipment") {
            let equipment: Equipment = value
                .clone()
                .into_rust()
                .map_err(|error| format!("entity {} equipment: {error}", record.uuid))?;
            catalog
                .validate_equipment(&equipment.slots, slots)
                .map_err(|error| format!("entity {}: {error}", record.uuid))?;
        }
        if let Some(value) = record.components.get("ItemPickup") {
            let pickup: ItemPickup = value
                .clone()
                .into_rust()
                .map_err(|error| format!("entity {} item pickup: {error}", record.uuid))?;
            catalog
                .validate_stack(&pickup.0)
                .map_err(|error| format!("entity {}: {error}", record.uuid))?;
        }
    }
    Ok(())
}

// Freshly authored scenes are not the same as resumed ones: no cached
// per-script values, motion, camera override, or fractional fixed step.
fn authored_snapshot(scene: SceneFile) -> SceneSnapshot {
    SceneSnapshot {
        scene,
        scripts: BTreeMap::new(),
        velocities: BTreeMap::new(),
        characters: BTreeMap::new(),
        residents: BTreeMap::new(),
        camera: None,
        accumulator_seconds: 0.0,
    }
}

fn prepare(
    snapshot: SceneSnapshot,
    game_state: &StateValue,
    assets: &mut AssetServer,
    restore_residents: bool,
) -> Result<PreparedScene, SimulationError> {
    if !snapshot.accumulator_seconds.is_finite()
        || !(0.0..FIXED_SECONDS).contains(&snapshot.accumulator_seconds)
    {
        return Err(SimulationError::InvalidSnapshot(
            "invalid fixed-step remainder".into(),
        ));
    }
    let scene = snapshot.scene.into_scene(
        &mut DeserializeContext::new(assets),
        &ComponentRegistry::new(),
    )?;
    if let Some(camera) = snapshot.camera.or_else(|| scene.first_render_camera_uuid()) {
        let (pose, lens) = scene.render_camera(camera).ok_or_else(|| {
            SimulationError::InvalidSnapshot(format!("missing saved camera {camera}"))
        })?;
        let axes = [pose.0.x_axis, pose.0.y_axis, pose.0.z_axis]
            .map(|axis| axis.truncate().try_normalize());
        let valid_pose = pose.0.is_finite()
            && match axes {
                [Some(x), Some(y), Some(z)] => x.dot(y.cross(z)).abs() > 1e-6,
                _ => false,
            };
        if !valid_pose
            || !lens.ev100.is_finite()
            || !(lens.vertical_fov > 0.0 && lens.vertical_fov < std::f32::consts::PI)
            || !lens.far.is_finite()
            || !(lens.near > 0.0 && lens.near < lens.far)
        {
            return Err(SimulationError::InvalidSnapshot(format!(
                "invalid pose or lens of camera {camera}"
            )));
        }
    }
    let mut context = ScriptContext::new(scene);
    context.refresh_terrain_assets(assets);
    context.physics.sync_in(&mut context.scene, assets)?;
    for (uuid, body) in snapshot.velocities {
        if !context.scene.entity_by_uuid(uuid).is_some_and(|entity| {
            context.physics.restore_dynamic_velocity(
                entity,
                Vec3::from_array(body.linear),
                Vec3::from_array(body.angular),
            )
        }) {
            return Err(SimulationError::InvalidSnapshot(format!(
                "invalid saved motion for body {uuid}"
            )));
        }
    }
    for (uuid, motion) in snapshot.characters {
        if !context
            .scene
            .entity_by_uuid(uuid)
            .is_some_and(|entity| context.physics.restore_character_motion(entity, motion))
        {
            return Err(SimulationError::InvalidSnapshot(format!(
                "invalid saved motion for character {uuid}"
            )));
        }
    }
    if restore_residents {
        for &uuid in snapshot.residents.keys() {
            if context
                .scene
                .entity_by_uuid(uuid)
                .and_then(|entity| context.scene.component::<engine_scene::Resident>(entity))
                .is_none()
            {
                return Err(SimulationError::InvalidSnapshot(format!(
                    "no resident on {uuid}"
                )));
            }
        }
        context.residents.restore(snapshot.residents);
    }
    let mut scripts = ScriptRuntime::new(assets.root())?;
    scripts.restore_game_state(game_state)?;
    scripts.restore_script_states(&context.scene, &snapshot.scripts)?;
    Ok(PreparedScene {
        context,
        scripts: Some(scripts),
        accumulator: snapshot.accumulator_seconds,
        camera: snapshot.camera,
    })
}

fn empty_state() -> StateValue {
    StateValue::Table(Vec::new())
}

fn parse_scene_path(path: &str) -> Result<AssetPath, SimulationError> {
    let address = path.parse::<AssetPath>()?;
    scene_path(&address)?;
    Ok(address)
}

fn scene_path(address: &AssetPath) -> Result<PathBuf, SimulationError> {
    let text = address.to_string();
    let path = PathBuf::from(&text);
    if address.is_builtin()
        || text.contains('#')
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ron"))
    {
        return Err(SimulationError::BadScenePath(text));
    }
    Ok(path)
}

fn read_scene(address: &AssetPath, root: &Path) -> Result<SceneFile, SimulationError> {
    let canonical_root = fs::canonicalize(root).map_err(|source| SimulationError::SceneAccess {
        path: root.to_owned(),
        source,
    })?;
    let path = canonical_root.join(scene_path(address)?);
    let resolved = fs::canonicalize(&path).map_err(|source| SimulationError::SceneAccess {
        path: path.clone(),
        source,
    })?;
    if !resolved.starts_with(canonical_root) {
        return Err(SimulationError::BadScenePath(address.to_string()));
    }
    Ok(SceneFile::read(&resolved)?)
}

#[cfg(test)]
mod tests;
