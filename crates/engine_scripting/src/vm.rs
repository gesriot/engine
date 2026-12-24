use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    path::Path,
    rc::Rc,
};

use engine_assets::{AssetError, AssetPath};
use engine_gameplay::{ScriptState, StateValue};
use engine_physics::CollisionEvent;
use engine_scene::{AnimationEvent, Entity, Scene, ScriptComponent, ScriptPropValue, Tag, Uuid};
use mlua::{Function, Lua, Table, Value};

use crate::{
    api::{EntityHandle, ScriptContext, install_api},
    budget::ExecutionBudget,
    dialogue::{DialogueEvent, PendingCheck},
    game::install_game_api,
    loader::ModuleLoader,
    message::Message,
    props::{ScriptPropSchema, ScriptSelf, make_writers, parse_schema, sidecar_path},
    source::parse_script_path,
    state_value::{capture_value, restore_value},
};

#[derive(Debug, thiserror::Error)]
pub enum ScriptingError {
    #[error(transparent)]
    Lua(#[from] mlua::Error),
    #[error("could not resolve the scripting asset root")]
    SourceRoot(#[source] std::io::Error),
    #[error(transparent)]
    SourceRead(#[from] std::io::Error),
    #[error(transparent)]
    AssetPath(#[from] AssetError),
    #[error("script path must name a relative .luau file, with no sub-asset label")]
    NotScriptPath,
    #[error("could not read script property schema {path}")]
    PropsRead {
        path: AssetPath,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid script property schema {path}")]
    PropsParse {
        path: AssetPath,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("script property {name:?} has an invalid name or default in {path}")]
    InvalidProp { path: AssetPath, name: String },
    #[error("cannot save {owner} at {key}: {problem}")]
    State {
        owner: String,
        key: String,
        problem: String,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum ScriptPhase {
    /// Drain file notifications, reconcile attached scripts, and run start/reload hooks.
    Begin,
    /// Notify active scripts of a successful transition before their first update.
    SceneEnter(Uuid),
    Arrivals,
    EquipmentChanges,
    /// Deliver what scripts sent to each other before this boundary.
    Messages,
    Interact(crate::InteractionTarget),
    Update(f32),
    Fixed(f32),
    Collisions,
    /// Markers and clip ends passed by the poses of this frame.
    AnimationEvents,
    /// Run after this frame's render poses have been interpolated.
    LateUpdate(f32),
    Ui,
    /// Resolve one buffered dialogue command, then deliver its Lua events.
    Dialogue,
}

#[derive(Clone, Copy)]
enum Hook<'a> {
    Start,
    SceneEnter(Uuid),
    Interact(Uuid),
    Update(f32),
    Fixed(f32),
    LateUpdate(f32),
    Ui,
    Enter(Uuid),
    Exit(Uuid),
    Reload,
    DialogueEvent(&'a DialogueEvent),
    Arrive(&'a crate::resident::Arrival),
    EquipmentChanged(&'a crate::equipment::EquipmentChange),
    AnimationEvent(&'a AnimationEvent),
    Message(&'a Message),
}

struct Hooks {
    start: Option<Function>,
    scene_enter: Option<Function>,
    interact: Option<Function>,
    update: Option<Function>,
    fixed: Option<Function>,
    late_update: Option<Function>,
    ui: Option<Function>,
    enter: Option<Function>,
    exit: Option<Function>,
    reload: Option<Function>,
    dialogue_event: Option<Function>,
    arrive: Option<Function>,
    equipment_changed: Option<Function>,
    animation_event: Option<Function>,
    message: Option<Function>,
}

impl Hooks {
    fn from_table(table: Table) -> mlua::Result<Self> {
        Ok(Self {
            start: table.raw_get("on_start")?,
            scene_enter: table.raw_get("on_scene_enter")?,
            interact: table.raw_get("on_interact")?,
            update: table.raw_get("on_update")?,
            fixed: table.raw_get("on_fixed_update")?,
            late_update: table.raw_get("on_late_update")?,
            ui: table.raw_get("on_ui")?,
            enter: table.raw_get("on_collision_enter")?,
            exit: table.raw_get("on_collision_exit")?,
            reload: table.raw_get("on_reload")?,
            dialogue_event: table.raw_get("on_dialogue_event")?,
            arrive: table.raw_get("on_arrive")?,
            equipment_changed: table.raw_get("on_equipment_changed")?,
            animation_event: table.raw_get("on_animation_event")?,
            message: table.raw_get("on_message")?,
        })
    }

    fn function(&self, hook: Hook<'_>) -> Option<&Function> {
        match hook {
            Hook::Start => self.start.as_ref(),
            Hook::SceneEnter(_) => self.scene_enter.as_ref(),
            Hook::Interact(_) => self.interact.as_ref(),
            Hook::Update(_) => self.update.as_ref(),
            Hook::Fixed(_) => self.fixed.as_ref(),
            Hook::LateUpdate(_) => self.late_update.as_ref(),
            Hook::Ui => self.ui.as_ref(),
            Hook::Enter(_) => self.enter.as_ref(),
            Hook::Exit(_) => self.exit.as_ref(),
            Hook::Reload => self.reload.as_ref(),
            Hook::DialogueEvent(_) => self.dialogue_event.as_ref(),
            Hook::Arrive(_) => self.arrive.as_ref(),
            Hook::EquipmentChanged(_) => self.equipment_changed.as_ref(),
            Hook::AnimationEvent(_) => self.animation_event.as_ref(),
            Hook::Message(_) => self.message.as_ref(),
        }
    }
}

#[derive(Default)]
struct Module {
    last_seen: Option<u64>,
    /// The `ScriptRuntime::files_version` it was last compared with.
    files_version: u64,
    source_revision: Option<u64>,
    version: u64,
    hooks: Option<Result<Hooks, ScriptingError>>,
    props_path: Option<AssetPath>,
    props_fingerprint: Option<u64>,
    schema: ScriptPropSchema,
}

impl Module {
    fn refresh(&mut self, lua: &Lua, loader: &Rc<ModuleLoader>, path: &AssetPath) {
        let props_path = self.props_path.get_or_insert_with(|| sidecar_path(path));
        let source = loader.read_sidecar(props_path);
        if self.props_fingerprint.replace(source.fingerprint) != Some(source.fingerprint) {
            match parse_schema(props_path, source.bytes) {
                Ok(schema) => {
                    self.schema = schema;
                    self.version = self.version.wrapping_add(1);
                }
                Err(error) => {
                    // Editors may publish several writes. Retain the last
                    // valid schema, deduplicated by the source fingerprint.
                    tracing::warn!(%error, detail = ?error, "Ignoring invalid script property schema");
                }
            }
        }
        let revision = loader.revision(path);
        if self.source_revision == Some(revision) {
            return;
        }
        self.source_revision = Some(revision);
        self.version = self.version.wrapping_add(1);
        let result = loader.load(lua, path);
        self.hooks = Some(
            result
                .and_then(|value| match value {
                    Value::Table(table) => Hooks::from_table(table),
                    _ => Err(mlua::Error::runtime(
                        "an attached script must return a table",
                    )),
                })
                .map_err(ScriptingError::from),
        );
    }
}

struct Instance {
    raw_path: String,
    path: Option<AssetPath>,
    self_table: Option<ScriptSelf>,
    props: BTreeMap<String, ScriptPropValue>,
    props_dirty: bool,
    seen: bool,
    version: u64,
    started: bool,
    faulted: bool,
}

impl Instance {
    fn new(
        lua: &Lua,
        uuid: Uuid,
        script: &ScriptComponent,
        reject_props: &Function,
        write_self: &Function,
    ) -> Self {
        let mut instance = Self {
            raw_path: script.path.clone(),
            path: None,
            self_table: None,
            props: script.props.clone(),
            props_dirty: true,
            seen: true,
            version: 0,
            started: false,
            faulted: false,
        };
        match parse_script_path(&script.path) {
            Ok(path) => instance.path = Some(path),
            Err(error) => {
                instance.fault(uuid, &error);
                return instance;
            }
        }
        match ScriptSelf::new(lua, uuid, reject_props, write_self) {
            Ok(table) => instance.self_table = Some(table),
            Err(error) => instance.fault(uuid, &error),
        }
        instance
    }

    fn fault(&mut self, uuid: Uuid, error: &dyn std::fmt::Display) {
        if !self.faulted {
            tracing::error!(script = %uuid, path = %self.raw_path, %error, "Luau script faulted");
            self.faulted = true;
        }
    }
}

#[derive(Clone, Copy)]
struct Collision {
    a: Uuid,
    b: Uuid,
    enter: bool,
}

pub struct ScriptRuntime {
    lua: Lua,
    game_state: Table,
    reject_props: Function,
    write_self: Function,
    budget: Rc<ExecutionBudget>,
    loader: Rc<ModuleLoader>,
    requested_reload: HashSet<AssetPath>,
    modules: HashMap<AssetPath, Module>,
    instances: HashMap<Uuid, Instance>,
    active: Vec<Uuid>,
    begin_epoch: u64,
    /// Grows when files may have changed. A script that appears meanwhile is
    /// not a reason to read them all: a game shoots arrows in a fight.
    files_version: u64,
    hierarchy_stack: Vec<Entity>,
    collisions: Vec<Collision>,
}

impl ScriptRuntime {
    pub fn new(assets_root: &Path) -> Result<Self, ScriptingError> {
        let lua = Lua::new();
        install_api(&lua)?;
        let game_state = install_game_api(&lua)?;
        crate::dialogue::install(&lua)?;
        crate::journal::install(&lua)?;
        crate::localization_api::install(&lua)?;
        crate::settings_api::install(&lua)?;
        let (reject_props, write_self) = make_writers(&lua)?;
        lua.set_app_data::<Option<ScriptContext>>(None);
        // Remove Luau's generic loaders. Each script environment receives its
        // own require bound to ModuleLoader, which reads through Sources.
        for name in [
            "require",
            "load",
            "loadstring",
            "loadfile",
            "dofile",
            "package",
            "io",
            "debug",
            "os",
        ] {
            lua.globals().raw_set(name, Value::Nil)?;
        }
        lua.sandbox(true)?;
        // The API is read-only; its one explicitly writable table is game data.
        game_state.set_readonly(false);

        let budget = Rc::new(ExecutionBudget::new());
        budget.install_interrupt(&lua);
        let loader = ModuleLoader::new(assets_root, Rc::clone(&budget))
            .map_err(ScriptingError::SourceRoot)?;
        Ok(Self {
            lua,
            game_state,
            reject_props,
            write_self,
            budget,
            loader: Rc::new(loader),
            requested_reload: HashSet::new(),
            modules: HashMap::new(),
            instances: HashMap::new(),
            active: Vec::new(),
            begin_epoch: 0,
            files_version: 0,
            hierarchy_stack: Vec::new(),
            collisions: Vec::new(),
        })
    }

    /// Request a content check during the next Begin, including dependencies.
    /// Unchanged sources are not re-evaluated, even for a faulted instance.
    pub fn request_reload(&mut self, path: &AssetPath) {
        self.requested_reload.insert(path.clone());
    }

    pub fn has_ui(&self) -> bool {
        self.active.iter().any(|uuid| {
            self.instances
                .get(uuid)
                .filter(|i| !i.faulted)
                .and_then(|i| self.modules.get(i.path.as_ref()?))
                .and_then(|m| m.hooks.as_ref()?.as_ref().ok())
                .is_some_and(|hooks| hooks.ui.is_some())
        })
    }

    pub fn is_faulted(&self, uuid: Uuid) -> bool {
        self.instances
            .get(&uuid)
            .is_some_and(|instance| instance.faulted)
    }

    /// Capture the contents of the shared, mutable game table.
    pub fn capture_game_state(&self) -> Result<StateValue, ScriptingError> {
        capture_value(
            &self.lua,
            Value::Table(self.game_state.clone()),
            "Game.state",
            "state",
        )
    }

    /// Capture surviving instances after the scene command buffer was flushed.
    pub fn capture_script_states(
        &self,
        scene: &Scene,
    ) -> Result<BTreeMap<Uuid, ScriptState>, ScriptingError> {
        let mut states = BTreeMap::new();
        for &uuid in &self.active {
            let instance = &self.instances[&uuid];
            let Some(table) = &instance.self_table else {
                continue;
            };
            let Some(entity) = scene.entity_by_uuid(uuid) else {
                continue;
            };
            if !scene
                .component::<ScriptComponent>(entity)
                .is_some_and(|script| script.path == instance.raw_path)
            {
                continue;
            }
            let owner = match scene.component::<Tag>(entity) {
                Some(tag) => format!("entity {:?} ({uuid})", tag.0),
                None => format!("entity {uuid}"),
            };
            let state = capture_value(
                &self.lua,
                table.values.raw_get("state")?,
                &owner,
                "self.state",
            )?;
            states.insert(
                uuid,
                ScriptState {
                    started: instance.started,
                    state,
                },
            );
        }
        Ok(states)
    }

    /// Replace game data without changing the outer table's identity.
    pub fn restore_game_state(&self, state: &StateValue) -> Result<(), ScriptingError> {
        let restored = match restore_value(&self.lua, state)? {
            Value::Table(table) => Some(table),
            Value::Nil => None,
            _ => return Err(mlua::Error::runtime("saved Game.state must be a table").into()),
        };
        self.game_state.set_readonly(false);
        self.game_state.set_metatable(None)?;
        self.game_state.clear()?;
        if let Some(restored) = restored {
            for pair in restored.pairs::<Value, Value>() {
                let (key, value) = pair?;
                self.game_state.raw_set(key, value)?;
            }
        }
        Ok(())
    }

    /// Initialize fresh per-scene instances and restore saved data without
    /// calling Luau. Their first Begin loads modules and starts only instances
    /// whose snapshots were not already started.
    pub fn restore_script_states(
        &mut self,
        scene: &Scene,
        states: &BTreeMap<Uuid, ScriptState>,
    ) -> Result<(), ScriptingError> {
        // Convert all state before modifying any existing VM instances.
        let restored = states
            .iter()
            .map(|(&uuid, saved)| {
                if scene
                    .entity_by_uuid(uuid)
                    .and_then(|entity| scene.component::<ScriptComponent>(entity))
                    .is_none_or(|script| parse_script_path(&script.path).is_err())
                {
                    return Err(mlua::Error::runtime(format!(
                        "saved script state has no valid script on entity {uuid}",
                    )));
                }
                Ok((uuid, saved.started, restore_value(&self.lua, &saved.state)?))
            })
            .collect::<mlua::Result<Vec<_>>>()?;
        self.instances.clear();
        self.reconcile(scene);
        for (uuid, started, value) in restored {
            if let Some(instance) = self.instances.get_mut(&uuid)
                && let Some(table) = &instance.self_table
            {
                table.values.raw_set("state", value)?;
                instance.started = started;
            }
        }
        Ok(())
    }

    /// Move the existing context into the VM only for the given phase. This is
    /// the sole bridge for installed Rust API functions; no scoped callbacks or
    /// per-hook scene clones are used. The caller flushes the returned context
    /// before starting the next phase.
    pub fn run_phase(&mut self, mut context: ScriptContext, phase: ScriptPhase) -> ScriptContext {
        context.ui_hook = matches!(phase, ScriptPhase::Ui);
        if matches!(phase, ScriptPhase::Begin) {
            self.reconcile(&context.scene);
        }
        if matches!(phase, ScriptPhase::LateUpdate(_)) {
            context.begin_late_update();
        }
        if matches!(phase, ScriptPhase::Ui) {
            self.lua
                .set_app_data(crate::ui::UiFrame::new(std::mem::take(
                    &mut context.presentation.events,
                )));
        }
        let previous = self
            .lua
            .app_data_mut::<Option<ScriptContext>>()
            .expect("the runtime installs its context slot once")
            .replace(context);
        debug_assert!(
            previous.is_none(),
            "phases have exclusive, non-overlapping context ownership"
        );
        match phase {
            ScriptPhase::Begin => self.start_and_reload(),
            ScriptPhase::SceneEnter(spawn) => self.update_all(Hook::SceneEnter(spawn)),
            ScriptPhase::Interact(selected) => dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                selected.target,
                Hook::Interact(selected.actor),
            ),
            ScriptPhase::Update(dt) => self.update_all(Hook::Update(dt)),
            ScriptPhase::Fixed(dt) => self.update_all(Hook::Fixed(dt)),
            ScriptPhase::Collisions => self.dispatch_collisions(),
            ScriptPhase::AnimationEvents => self.dispatch_animation_events(),
            ScriptPhase::LateUpdate(dt) => self.update_all(Hook::LateUpdate(dt)),
            ScriptPhase::Ui => self.update_all(Hook::Ui),
            ScriptPhase::Dialogue => self.dispatch_dialogue(),
            ScriptPhase::Arrivals => self.dispatch_arrivals(),
            ScriptPhase::EquipmentChanges => self.dispatch_equipment_changes(),
            ScriptPhase::Messages => self.dispatch_messages(),
        }
        let mut context = self
            .lua
            .app_data_mut::<Option<ScriptContext>>()
            .expect("the runtime installs its context slot once")
            .take()
            .expect("the script phase inserted its context before dispatch");
        if matches!(phase, ScriptPhase::Ui) {
            context.presentation.model = self
                .lua
                .remove_app_data::<crate::ui::UiFrame>()
                .expect("UI phases install a frame")
                .finish();
        }
        context
    }

    fn reconcile(&mut self, scene: &Scene) {
        self.active.clear();
        scene.visit_scripts(&mut self.hierarchy_stack, |uuid, script| {
            match self.instances.entry(uuid) {
                Entry::Occupied(mut entry) => {
                    let instance = entry.get_mut();
                    if instance.raw_path != script.path {
                        *instance = Instance::new(
                            &self.lua,
                            uuid,
                            script,
                            &self.reject_props,
                            &self.write_self,
                        );
                    } else if instance.props != script.props {
                        instance.props.clone_from(&script.props);
                        instance.props_dirty = true;
                    }
                    instance.seen = true;
                }
                Entry::Vacant(entry) => {
                    entry.insert(Instance::new(
                        &self.lua,
                        uuid,
                        script,
                        &self.reject_props,
                        &self.write_self,
                    ));
                }
            }
            self.active.push(uuid);
        });
        self.instances
            .retain(|_, instance| std::mem::take(&mut instance.seen));
    }

    fn start_and_reload(&mut self) {
        if self.loader.poll_changes() || !self.requested_reload.is_empty() {
            self.loader.invalidate_changed();
            self.files_version += 1;
        }
        let epoch = self.begin_epoch;
        self.begin_epoch = epoch.wrapping_add(1);
        // Modules are evaluated in first-instance hierarchy order, and only
        // once when several active entities share the same source.
        for uuid in &self.active {
            let instance = self
                .instances
                .get(uuid)
                .expect("the reconciled order contains only live instances");
            let Some(path) = &instance.path else { continue };
            let module = if let Some(module) = self.modules.get_mut(path) {
                module
            } else {
                self.modules.entry(path.clone()).or_default()
            };
            if module.last_seen == Some(epoch) {
                continue;
            }
            module.last_seen = Some(epoch);
            // A script without instances catches up when it gets one again.
            if module.hooks.is_none() || module.files_version != self.files_version {
                module.files_version = self.files_version;
                module.refresh(&self.lua, &self.loader, path);
            }
        }
        self.requested_reload.clear();

        for &uuid in &self.active {
            let instance = self
                .instances
                .get_mut(&uuid)
                .expect("the reconciled order contains only live instances");
            let Some(path) = &instance.path else { continue };
            let module = self
                .modules
                .get(path)
                .expect("reconciliation marked every valid source active");
            let Some(table) = &instance.self_table else {
                continue;
            };
            if instance.version == module.version && !instance.props_dirty {
                continue;
            }
            let reload = instance.version != 0;
            instance.version = module.version;
            instance.props_dirty = false;
            instance.faulted = false;
            let refreshed_props = {
                let slot = self
                    .lua
                    .app_data_ref::<Option<ScriptContext>>()
                    .expect("the runtime installs its context slot once");
                let scene = &slot
                    .as_ref()
                    .expect("the Begin phase owns the active scene")
                    .scene;
                table.update_props(
                    &self.lua,
                    scene,
                    uuid,
                    &instance.raw_path,
                    &module.schema,
                    &instance.props,
                )
            };
            if let Err(error) = refreshed_props {
                instance.fault(uuid, &error);
                continue;
            }
            let result = module
                .hooks
                .as_ref()
                .expect("a module is evaluated before dispatching lifecycle hooks");
            let hooks = match result {
                Ok(hooks) => hooks,
                Err(error) => {
                    instance.fault(uuid, error);
                    continue;
                }
            };
            if !instance.started {
                instance.started = true;
                invoke(&self.lua, &self.budget, instance, uuid, hooks, Hook::Start);
            }
            if reload && !instance.faulted {
                invoke(&self.lua, &self.budget, instance, uuid, hooks, Hook::Reload);
            }
        }
    }

    fn update_all(&mut self, hook: Hook<'_>) {
        for &uuid in &self.active {
            dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                uuid,
                hook,
            );
        }
    }

    fn dispatch_arrivals(&mut self) {
        use crate::api::with_context;
        let mut arrivals = with_context(&self.lua, |ctx| Ok(ctx.residents.take_arrivals()))
            .expect("arrival dispatch owns the phase context");
        for event in arrivals.drain(..) {
            dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                event.uuid,
                Hook::Arrive(&event),
            );
        }
        with_context(&self.lua, |ctx| {
            ctx.residents.return_arrivals(arrivals);
            Ok(())
        })
        .expect("arrival dispatch owns the phase context");
    }

    fn dispatch_equipment_changes(&mut self) {
        use crate::api::with_context;
        let mut changes = with_context(&self.lua, |ctx| {
            Ok(std::mem::take(&mut ctx.game.equipment_changes))
        })
        .expect("equipment dispatch owns the phase context");
        for event in changes.drain(..) {
            dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                event.owner,
                Hook::EquipmentChanged(&event),
            );
        }
        // Requests made by a handler are delivered next frame, never nested.
        with_context(&self.lua, |ctx| {
            if ctx.game.equipment_changes.is_empty() {
                ctx.game.equipment_changes = changes;
            }
            Ok(())
        })
        .expect("equipment dispatch owns the phase context");
    }

    fn dispatch_messages(&mut self) {
        use crate::api::with_context;
        let mut messages = with_context(&self.lua, |ctx| Ok(std::mem::take(&mut ctx.messages)))
            .expect("message dispatch owns the phase context");
        messages.retain(|message| {
            // The script of an entity spawned this frame starts in the next
            // one, and so does its mail.
            let waits = !self.instances.contains_key(&message.to)
                && with_context(&self.lua, |ctx| {
                    let receiver = ctx.scene.entity_by_uuid(message.to);
                    Ok(receiver.is_some_and(|entity| {
                        ctx.scene.component::<ScriptComponent>(entity).is_some()
                    }))
                })
                .expect("message dispatch owns the phase context");
            if !waits {
                dispatch(
                    &self.lua,
                    &self.budget,
                    &self.modules,
                    &mut self.instances,
                    message.to,
                    Hook::Message(message),
                );
            }
            waits
        });
        // Replies wait for the next boundary, so two scripts cannot lock a
        // frame by answering each other.
        with_context(&self.lua, |ctx| {
            messages.append(&mut ctx.messages);
            ctx.messages = messages;
            Ok(())
        })
        .expect("message dispatch owns the phase context");
    }

    fn dispatch_animation_events(&mut self) {
        use crate::api::with_context;
        let mut events = with_context(&self.lua, |ctx| {
            Ok(std::mem::take(ctx.scene.animation_events_mut()))
        })
        .expect("animation dispatch owns the phase context");
        for event in events.drain(..) {
            dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                event.entity,
                Hook::AnimationEvent(&event),
            );
        }
        with_context(&self.lua, |ctx| {
            *ctx.scene.animation_events_mut() = events;
            Ok(())
        })
        .expect("animation dispatch owns the phase context");
    }

    fn dispatch_dialogue(&mut self) {
        use crate::api::with_context;

        let travel = with_context(&self.lua, |ctx| {
            Ok(ctx.dialogue.prepare(&mut ctx.game, &ctx.scene))
        })
        .expect("dialogue dispatch owns the phase context");
        if let Some(mut travel) = travel {
            loop {
                let check = with_context(&self.lua, |ctx| {
                    Ok(ctx.dialogue.advance(&mut ctx.game, &ctx.scene, &mut travel))
                })
                .expect("dialogue dispatch owns the phase context");
                let Some(check) = check else { break };
                let passed = self.dialogue_check(&check);
                travel.checked(check, passed);
            }
        }
        let mut events = with_context(&self.lua, |ctx| {
            Ok(std::mem::take(&mut ctx.dialogue.events))
        })
        .expect("dialogue phase owns the event queue");
        for event in events.drain(..) {
            dispatch(
                &self.lua,
                &self.budget,
                &self.modules,
                &mut self.instances,
                event.speaker,
                Hook::DialogueEvent(&event),
            );
        }
        with_context(&self.lua, |ctx| {
            ctx.dialogue.events = events;
            Ok(())
        })
        .expect("dialogue phase owns the event queue");
    }

    fn dialogue_check(&self, pending: &PendingCheck) -> bool {
        use crate::api::{read_context, with_context};

        let rules = read_context(&self.lua, |ctx| Ok(ctx.dialogue.rules.clone()))
            .expect("a dialogue rule is invoked in its own phase");
        let Some(rules) = rules else { return false };
        let result = self.loader.load(&self.lua, &rules).and_then(|module| {
            let Value::Table(module) = module else {
                return Err(mlua::Error::runtime(
                    "dialogue rules module must return a table",
                ));
            };
            let check: Function = module.raw_get("check")?;
            let speaker = self.lua.create_userdata(EntityHandle(pending.speaker))?;
            let value = self.budget.run_hook(|| {
                check.call::<Value>((pending.name.as_str(), pending.difficulty, speaker))
            })?;
            match value {
                Value::Boolean(value) => Ok(value),
                _ => Err(mlua::Error::runtime(
                    "dialogue_rules.check must return a boolean",
                )),
            }
        });
        match result {
            Ok(passed) => passed,
            Err(error) => {
                let first = with_context(&self.lua, |ctx| {
                    Ok(ctx
                        .dialogue
                        .rule_errors
                        .insert((rules.clone(), pending.name.clone())))
                })
                .expect("a failed check still owns its phase context");
                if first {
                    tracing::error!(module = %rules, check = %pending.name, %error, "Dialogue rules check failed");
                }
                false
            }
        }
    }

    fn dispatch_collisions(&mut self) {
        self.collisions.clear();
        {
            let slot = self
                .lua
                .app_data_ref::<Option<ScriptContext>>()
                .expect("the runtime installs its context slot once");
            let context = slot.as_ref().expect("the collision phase owns its context");
            for (event, a, b) in context.physics.event_identities() {
                self.collisions.push(Collision {
                    a,
                    b,
                    enter: matches!(event, CollisionEvent::CollisionStart { .. }),
                });
            }
        }
        for collision in &self.collisions {
            for (uuid, other) in [(collision.a, collision.b), (collision.b, collision.a)] {
                let hook = if collision.enter {
                    Hook::Enter(other)
                } else {
                    Hook::Exit(other)
                };
                dispatch(
                    &self.lua,
                    &self.budget,
                    &self.modules,
                    &mut self.instances,
                    uuid,
                    hook,
                );
            }
        }
    }
}

fn dispatch(
    lua: &Lua,
    budget: &ExecutionBudget,
    modules: &HashMap<AssetPath, Module>,
    instances: &mut HashMap<Uuid, Instance>,
    uuid: Uuid,
    hook: Hook<'_>,
) {
    let Some(instance) = instances.get_mut(&uuid) else {
        return;
    };
    if instance.faulted {
        return;
    }
    let Some(hooks) = instance
        .path
        .as_ref()
        .and_then(|path| modules.get(path))
        .and_then(|module| module.hooks.as_ref()?.as_ref().ok())
    else {
        return;
    };
    invoke(lua, budget, instance, uuid, hooks, hook);
}

fn invoke(
    lua: &Lua,
    budget: &ExecutionBudget,
    instance: &mut Instance,
    uuid: Uuid,
    hooks: &Hooks,
    hook: Hook<'_>,
) {
    let (Some(function), Some(table)) = (hooks.function(hook), instance.self_table.as_ref()) else {
        return;
    };
    {
        let mut slot = lua
            .app_data_mut::<Option<ScriptContext>>()
            .expect("the runtime installs its context slot once");
        let context = slot
            .as_mut()
            .expect("hooks may run only with a phase context");
        if context.scene.entity_by_uuid(uuid).is_none() {
            return;
        }
        context.current_script = Some(uuid);
        context.fixed_hook = matches!(hook, Hook::Fixed(_));
    }
    let result = match hook {
        Hook::Start | Hook::Reload => budget.run_hook(|| function.call::<()>(table.public.clone())),
        Hook::Ui => crate::ui::UiHandle::begin(lua, uuid).and_then(|ui| {
            let result = budget.run_hook(|| function.call::<()>((table.public.clone(), ui)));
            crate::ui::UiHandle::end(lua, result.is_ok());
            result
        }),
        Hook::Update(dt) | Hook::Fixed(dt) | Hook::LateUpdate(dt) => {
            budget.run_hook(|| function.call::<()>((table.public.clone(), dt)))
        }
        Hook::DialogueEvent(event) => (|| {
            let info = lua.create_table_with_capacity(0, 3)?;
            info.raw_set("path", event.path.as_str())?;
            info.raw_set("node", event.node.as_str())?;
            info.raw_set("speaker", lua.create_userdata(EntityHandle(event.speaker))?)?;
            budget
                .run_hook(|| function.call::<()>((table.public.clone(), event.name.as_str(), info)))
        })(),
        Hook::EquipmentChanged(event) => budget.run_hook(|| {
            function.call::<()>((
                table.public.clone(),
                event.slot.as_str(),
                event.id.as_deref(),
            ))
        }),
        Hook::AnimationEvent(event) => budget
            .run_hook(|| function.call::<()>((table.public.clone(), &*event.clip, event.marker()))),
        Hook::Message(message) => (|| {
            let data = restore_value(lua, &message.data)?;
            let sender = message
                .sender
                .map(|uuid| lua.create_userdata(EntityHandle(uuid)))
                .transpose()?;
            budget.run_hook(|| {
                function.call::<()>((table.public.clone(), message.name.as_str(), data, sender))
            })
        })(),
        Hook::Arrive(event) => budget.run_hook(|| {
            function.call::<()>((
                table.public.clone(),
                event.point.as_str(),
                event.activity.as_deref(),
            ))
        }),
        Hook::Enter(other)
        | Hook::Exit(other)
        | Hook::SceneEnter(other)
        | Hook::Interact(other) => lua.create_userdata(EntityHandle(other)).and_then(|other| {
            budget.run_hook(|| function.call::<()>((table.public.clone(), other)))
        }),
    };
    {
        let mut slot = lua
            .app_data_mut::<Option<ScriptContext>>()
            .expect("the runtime installs its context slot once");
        let context = slot
            .as_mut()
            .expect("the phase still owns its context after a hook");
        context.current_script = None;
        context.fixed_hook = false;
    }
    if let Err(error) = result {
        instance.fault(uuid, &error);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    use engine_scene::{Scene, ScriptComponent};

    use super::*;

    #[test]
    fn module_runs_once_and_reload_preserves_distinct_instance_tables() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let scripts = temporary.path().join("scripts");
        fs::create_dir(&scripts)?;
        let file = scripts.join("shared.luau");
        let source = r#"
            assert(type(require) == "function")
            assert(loadstring == nil and os == nil and io == nil and debug == nil and package == nil)
            local changed = pcall(function() Scene.spawn_empty = nil end)
            assert(not changed, "engine globals are read-only")
            local counter = 0
            return { on_start = function(self)
                counter += 1
                self.state.sequence = counter
            end }
        "#;
        fs::write(&file, source)?;
        let source_path = "scripts/shared.luau";
        let mut scene = Scene::new();
        let a = scene.spawn()?;
        let b = scene.spawn()?;
        for entity in [a, b] {
            scene.set_script(entity, ScriptComponent::new(source_path))?;
        }
        let a = scene
            .uuid(a)
            .expect("the first scripted entity is still alive");
        let b = scene
            .uuid(b)
            .expect("the second scripted entity is still alive");
        let mut runtime = ScriptRuntime::new(temporary.path())?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        let path: AssetPath = source_path.parse()?;
        assert_eq!(runtime.modules.len(), 1);
        assert!(!runtime.is_faulted(a) && !runtime.is_faulted(b));
        let state = |runtime: &ScriptRuntime, uuid| -> mlua::Result<Table> {
            runtime.instances[&uuid]
                .self_table
                .as_ref()
                .expect("successful instance owns its self table")
                .values
                .raw_get("state")
        };
        let a_state = state(&runtime, a)?;
        let b_state = state(&runtime, b)?;
        assert_ne!(a_state.to_pointer(), b_state.to_pointer());
        assert_eq!(a_state.raw_get::<i32>("sequence")?, 1);
        assert_eq!(b_state.raw_get::<i32>("sequence")?, 2);
        let original = runtime.modules[&path].version;
        runtime.request_reload(&path);
        let context = runtime.run_phase(context, ScriptPhase::Begin);
        assert_eq!(runtime.modules[&path].version, original);
        fs::write(
            &file,
            r#"
            return { on_reload = function(self)
                self.state.sequence += 10
            end }
        "#,
        )?;
        runtime.request_reload(&path);
        let _context = runtime.run_phase(context, ScriptPhase::Begin);
        assert_eq!(runtime.modules[&path].version, original + 1);
        assert_eq!(state(&runtime, a)?.to_pointer(), a_state.to_pointer());
        assert_eq!(state(&runtime, b)?.to_pointer(), b_state.to_pointer());
        assert_eq!(a_state.raw_get::<i32>("sequence")?, 11);
        assert_eq!(b_state.raw_get::<i32>("sequence")?, 12);
        Ok(())
    }

    #[test]
    fn scene_enter_receives_spawn_and_state_round_trips_before_hooks() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        write(
            temporary.path(),
            "entry.luau",
            r#"
            local game = Game.state
            return {
                on_start = function(self)
                    State.add("starts", 1)
                    self.state.saved_entity = self.entity
                    game.items = { [true] = "Меч", [2] = "shield" }
                end,
                on_scene_enter = function(self, spawn)
                    assert(spawn:is_valid())
                    State.set("entered", true)
                    game.spawn = spawn
                end,
                on_update = function(self)
                    assert(State.get("entered"))
                    assert(self.state.saved_entity == self.entity)
                    assert(game.items[true] == "Меч" and game.items[2] == "shield")
                    assert(game.spawn:is_valid())
                    State.set("updated", true)
                end,
            }
        "#,
        )?;
        let mut scene = Scene::new();
        let spawn = scene.spawn()?;
        let spawn = scene
            .uuid(spawn)
            .ok_or_else(|| anyhow::anyhow!("missing spawn UUID"))?;
        let script = attach_script(&mut scene, "entry.luau")?;
        let mut runtime = ScriptRuntime::new(temporary.path())?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(context.game.facts.get("entered")?.is_none());
        let context = runtime.run_phase(context, ScriptPhase::SceneEnter(spawn));
        assert!(!runtime.is_faulted(script));
        let states = runtime.capture_script_states(&context.scene)?;
        let game = runtime.capture_game_state()?;
        assert!(states[&script].started);

        let mut restored = ScriptRuntime::new(temporary.path())?;
        let table_identity = restored.game_state.to_pointer();
        restored.restore_game_state(&game)?;
        restored.restore_script_states(&context.scene, &states)?;
        assert_eq!(restored.game_state.to_pointer(), table_identity);
        assert_eq!(restored.capture_game_state()?, game);
        assert_eq!(restored.capture_script_states(&context.scene)?, states);

        let duplicate = StateValue::Table(vec![
            (StateValue::String("key".into()), StateValue::Bool(true)),
            (StateValue::String("key".into()), StateValue::Bool(false)),
        ]);
        assert!(restored.restore_game_state(&duplicate).is_err());
        assert_eq!(restored.capture_game_state()?, game);
        let context = restored.run_phase(context, ScriptPhase::Begin);
        let context = restored.run_phase(context, ScriptPhase::Update(0.01));
        assert!(!restored.is_faulted(script));
        assert_eq!(
            context.game.facts.get("starts")?,
            Some(&engine_gameplay::Fact::Number(1.0))
        );
        assert_eq!(
            context.game.facts.get("updated")?,
            Some(&engine_gameplay::Fact::Bool(true))
        );
        Ok(())
    }

    #[test]
    fn save_rejects_nonportable_state_with_owner_and_key_path() -> anyhow::Result<()> {
        struct UnknownUserdata;
        impl mlua::UserData for UnknownUserdata {}

        let temporary = tempfile::tempdir()?;
        write(
            temporary.path(),
            "bad.luau",
            r#"
            return { on_start = function(self)
                self.state.inventory = { callbacks = { function() end } }
            end }
        "#,
        )?;
        let mut scene = Scene::new();
        let script = attach_script(&mut scene, "bad.luau")?;
        let entity = scene
            .entity_by_uuid(script)
            .ok_or_else(|| anyhow::anyhow!("missing scripted entity"))?;
        scene.set_tag(entity, Tag("Merchant".into()))?;
        let mut runtime = ScriptRuntime::new(temporary.path())?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        let error = runtime
            .capture_script_states(&context.scene)
            .expect_err("functions are not portable script state")
            .to_string();
        assert!(error.contains("Merchant") && error.contains(&script.to_string()));
        assert!(
            error.contains(r#"self.state["inventory"]["callbacks"][1]"#),
            "{error}"
        );

        runtime
            .game_state
            .raw_set("unexpected", runtime.lua.create_userdata(UnknownUserdata)?)?;
        let error = runtime
            .capture_game_state()
            .expect_err("unsupported userdata must not be silently omitted")
            .to_string();
        assert!(
            error.contains("Game.state") && error.contains(r#"["unexpected"]"#),
            "{error}"
        );
        runtime.game_state.clear()?;
        runtime.game_state.raw_set("cycle", &runtime.game_state)?;
        let error = runtime
            .capture_game_state()
            .expect_err("cyclic tables cannot be saved")
            .to_string();
        assert!(
            error.contains("cyclic table") && error.contains(r#"["cycle"]"#),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn module_evaluation_obeys_budget_and_does_not_poison_the_vm() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        fs::write(
            temporary.path().join("hang.luau"),
            b"advance_clock(); for i = 1, 10 do local _ = i end; error('module ran past deadline')",
        )?;
        fs::write(temporary.path().join("fine.luau"), b"return {}")?;
        let runtime = ScriptRuntime::new(temporary.path())?;
        let budget = Rc::clone(&runtime.budget);
        let globals = runtime.lua.globals();
        globals.set_readonly(false);
        globals.set(
            "advance_clock",
            runtime.lua.create_function(move |_, ()| {
                budget.advance(Duration::from_secs(2));
                Ok(())
            })?,
        )?;
        globals.set_readonly(true);
        let mut module = Module::default();
        module.refresh(&runtime.lua, &runtime.loader, &"hang.luau".parse()?);
        let failure = module.hooks.expect("refresh records the outcome");
        assert!(
            failure
                .err()
                .is_some_and(|error| error.to_string().contains("2 s time budget")),
            "module top-level execution must be interrupted"
        );
        runtime.budget.check()?;
        let mut fine = Module::default();
        fine.refresh(&runtime.lua, &runtime.loader, &"fine.luau".parse()?);
        fine.hooks.expect("refresh records the outcome")?;
        Ok(())
    }

    #[test]
    fn require_inside_hook_uses_its_module_budget_and_then_restores_the_hook() -> anyhow::Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(root, "data/cache.luau", "advance_clock(300); return 42")?;
        write(
            root,
            "scripts/actor.luau",
            r#"
                return { on_update = function(self)
                    advance_clock(75)
                    self.state.value = require("data/cache")
                    advance_clock(20)
                    self.state.completed = true
                end }
            "#,
        )?;
        let mut scene = Scene::new();
        let actor = attach_script(&mut scene, "scripts/actor.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let budget = Rc::clone(&runtime.budget);
        let globals = runtime.lua.globals();
        globals.set_readonly(false);
        globals.set(
            "advance_clock",
            runtime.lua.create_function(move |_, millis: u64| {
                budget.advance(Duration::from_millis(millis));
                Ok(())
            })?,
        )?;
        globals.set_readonly(true);
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        let _context = runtime.run_phase(context, ScriptPhase::Update(1.0 / 60.0));
        assert!(!runtime.is_faulted(actor));
        let table = state(&runtime, actor)?;
        assert_eq!(table.get::<u32>("value")?, 42);
        assert!(table.get::<bool>("completed")?);
        Ok(())
    }

    #[test]
    fn notification_recovers_a_recreated_file_even_with_identical_bytes() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let scripts = temporary.path().join("scripts");
        fs::create_dir(&scripts)?;
        let file = scripts.join("reload.luau");
        let source = r#"
            return {
                on_start = function(self) self.state.count = 1 end,
                on_reload = function(self) self.state.count += 1 end,
            }
        "#;
        fs::write(&file, source)?;
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        scene.set_script(entity, ScriptComponent::new("scripts/reload.luau"))?;
        let uuid = scene
            .uuid(entity)
            .expect("the scripted entity is still alive");
        let mut runtime = ScriptRuntime::new(temporary.path())?;
        let mut context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(uuid));

        let wait_for_fault_state = |runtime: &mut ScriptRuntime, mut context, faulted| {
            let timeout = Instant::now() + Duration::from_secs(3);
            while runtime.is_faulted(uuid) != faulted {
                assert!(
                    Instant::now() < timeout,
                    "file watcher did not deliver the source change"
                );
                std::thread::sleep(Duration::from_millis(10));
                context = runtime.run_phase(context, ScriptPhase::Begin);
            }
            context
        };
        fs::remove_file(&file)?;
        context = wait_for_fault_state(&mut runtime, context, true);
        fs::write(file, source)?;
        let _context = wait_for_fault_state(&mut runtime, context, false);
        let state: Table = runtime.instances[&uuid]
            .self_table
            .as_ref()
            .expect("reload retains the original instance table")
            .values
            .raw_get("state")?;
        assert_eq!(state.raw_get::<i32>("count")?, 2);
        Ok(())
    }
    fn attach_script(scene: &mut Scene, path: &str) -> anyhow::Result<Uuid> {
        let entity = scene.spawn()?;
        scene.set_script(entity, ScriptComponent::new(path))?;
        Ok(scene
            .uuid(entity)
            .expect("a live scripted entity has a UUID"))
    }

    fn state(runtime: &ScriptRuntime, uuid: Uuid) -> mlua::Result<Table> {
        runtime.instances[&uuid]
            .self_table
            .as_ref()
            .expect("a valid script path gets an instance table")
            .values
            .raw_get("state")
    }

    fn fault(runtime: &ScriptRuntime, path: &str) -> anyhow::Result<String> {
        let path = parse_script_path(path)?;
        let error = runtime.modules[&path]
            .hooks
            .as_ref()
            .expect("active scripts are evaluated")
            .as_ref()
            .err()
            .expect("the requested test script failed at initialization");
        Ok(error.to_string())
    }

    fn write(root: &Path, path: &str, bytes: &str) -> std::io::Result<()> {
        let path = root.join(path);
        fs::create_dir_all(
            path.parent()
                .expect("a file below the fixture root has a parent"),
        )?;
        fs::write(path, bytes)
    }

    #[test]
    fn a_new_instance_reads_no_files_and_still_gets_their_changes() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = "scripts/arrow.luau";
        let arrow = |name: &str| {
            format!(
                "return {{ on_start = function(self) self.state.name = \"{name}\" .. self.props.size end }}"
            )
        };
        write(root.path(), path, &arrow("old"))?;
        write(
            root.path(),
            "scripts/arrow.props.ron",
            r#"{"size": Number(1.0)}"#,
        )?;
        write(root.path(), "scripts/archer.luau", "return {}")?;
        let mut scene = Scene::new();
        attach_script(&mut scene, "scripts/archer.luau")?;
        let mut runtime = ScriptRuntime::new(root.path())?;
        let shoot = |runtime: &mut ScriptRuntime, mut scene: Scene| {
            let uuid = attach_script(&mut scene, path)?;
            let mut context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
            let name = state(runtime, uuid)?.raw_get::<String>("name")?;
            let entity = context.scene.entity_by_uuid(uuid);
            context
                .scene
                .despawn_recursive(entity.expect("the arrow is there"))?;
            let context = runtime.run_phase(context, ScriptPhase::Begin);
            anyhow::Ok((name, context.scene))
        };
        // The watcher may still tell about the files written above.
        let timeout = Instant::now() + Duration::from_secs(3);
        loop {
            let reads = runtime.loader.reads();
            let (name, next) = shoot(&mut runtime, scene)?;
            assert_eq!(name, "old1");
            scene = next;
            if runtime.loader.reads() == reads {
                break;
            }
            assert!(
                Instant::now() < timeout,
                "every arrow reads the files again"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // Both files change while no arrow is there.
        write(root.path(), path, &arrow("new"))?;
        write(
            root.path(),
            "scripts/arrow.props.ron",
            r#"{"size": Number(2.0)}"#,
        )?;
        runtime.request_reload(&path.parse()?);
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        let (name, _) = shoot(&mut runtime, context.scene)?;
        assert_eq!(name, "new2");
        Ok(())
    }

    #[test]
    fn prop_defaults_and_overrides_resolve_after_loading_a_scene() -> anyhow::Result<()> {
        use engine_assets::AssetServer;
        use engine_core::logging::LogBuffer;
        use engine_scene::{ComponentRegistry, DeserializeContext, SceneFile, SerializeContext};
        use tracing_subscriber::prelude::*;

        let root = tempfile::tempdir()?;
        let mut scene = Scene::new();
        let actor = scene.spawn()?;
        let target = scene.spawn()?;
        let target_id = scene.uuid(target).expect("the created target is alive");
        let actor_id = scene.uuid(actor).expect("the created actor is alive");
        scene.set_tag(target, Tag("authored target".into()))?;
        let path = "scripts/props.luau";
        write(
            root.path(),
            path,
            r#"
            return { on_start = function(self)
                local props = self.props
                assert(props.speed == 7 and props.name == "default")
                assert(props.talkative == false)
                assert(props.asset == "builtin://cube")
                assert(props.default_target:is_valid() and props.target:is_valid())
                assert(props.no_target == nil and props.obsolete == nil)
                self.state.ready = true
            end }
            "#,
        )?;
        write(
            root.path(),
            "scripts/props.props.ron",
            &format!(
                r#"{{
                    "speed": Number(2.0), "name": String("default"),
                    "talkative": Bool(true), "asset": Asset("builtin://cube"),
                    "target": Entity(None), "default_target": Entity(Some("{target_id}")),
                    "no_target": Entity(None)
                }}"#,
            ),
        )?;
        let mut script = ScriptComponent::new(path);
        script.props.extend([
            ("speed".into(), ScriptPropValue::Number(7.0)),
            ("talkative".into(), ScriptPropValue::Bool(false)),
            ("target".into(), ScriptPropValue::Entity(Some(target_id))),
            ("no_target".into(), ScriptPropValue::Entity(None)),
            // Legacy data remains on disk but does not override the current types.
            ("name".into(), ScriptPropValue::Number(123.0)),
            ("asset".into(), ScriptPropValue::Asset("../outside".into())),
            (
                "obsolete".into(),
                ScriptPropValue::String("don't lose me".into()),
            ),
        ]);
        scene.set_script(actor, script.clone())?;
        let mut assets = AssetServer::with_root(root.path())?;
        let registry = ComponentRegistry::new();
        let saved =
            SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?;
        let saved = ron::to_string(&saved)?;
        let restored = ron::from_str::<SceneFile>(&saved)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let restored_actor = restored
            .entity_by_uuid(actor_id)
            .expect("scene preserves UUIDs");
        assert_eq!(
            restored
                .component::<ScriptComponent>(restored_actor)
                .as_deref(),
            Some(&script)
        );
        let mut runtime = ScriptRuntime::new(root.path())?;
        let log = LogBuffer::new(32);
        let subscriber = tracing_subscriber::registry().with(log.clone());
        tracing::subscriber::with_default(subscriber, || {
            let context = runtime.run_phase(ScriptContext::new(restored), ScriptPhase::Begin);
            let _context = runtime.run_phase(context, ScriptPhase::Begin);
        });
        assert!(!runtime.is_faulted(actor_id));
        assert!(state(&runtime, actor_id)?.raw_get::<bool>("ready")?);
        let entries = log.snapshot();
        for name in ["name", "asset", "obsolete"] {
            let key = format!("key={name}");
            assert_eq!(
                entries
                    .iter()
                    .filter(|entry| entry.level == tracing::Level::WARN
                        && entry.message.contains(&actor_id.to_string())
                        && entry.message.contains(&key))
                    .count(),
                1,
                "the stale override is warned once: {entries:?}",
            );
        }
        Ok(())
    }

    #[test]
    fn prefab_entity_defaults_resolve_live_and_survive_unpacking() -> anyhow::Result<()> {
        use engine_assets::AssetServer;
        use engine_scene::{
            ComponentRegistry, DeserializeContext, PrefabAsset, PrefabInstance, SceneFile,
            SerializeContext, Transform, prefab_node_uuid,
        };
        use glam::Vec3;

        let root = tempfile::tempdir()?;
        let mut assets = AssetServer::with_root(root.path())?;
        let registry = ComponentRegistry::new();
        let path = "scripts/owner.luau";
        let mut template = Scene::new();
        let owner = template.spawn()?;
        let target = template.spawn()?;
        let source = template.uuid(target).expect("instanced target is alive");
        template.set_parent(target, Some(owner))?;
        template.set_transform(
            target,
            Transform {
                position: Vec3::X * 3.0,
                ..Default::default()
            },
        )?;
        template.set_script(owner, ScriptComponent::new(path))?;
        let prefab = PrefabAsset::from_subtree(
            &template,
            owner,
            &SerializeContext { assets: &assets },
            &registry,
        )?;
        let external = Uuid::new_v4();
        write(
            root.path(),
            "scripts/owner.props.ron",
            &format!(
                r#"{{"target": Entity(Some("{source}")), "external": Entity(Some("{external}"))}}"#
            ),
        )?;
        write(
            root.path(),
            path,
            r#"
            return {on_start = function(self)
                assert(self.props.target:is_valid() and self.props.external:is_valid())
                self.state.local_x = self.props.target:get_position()
                self.state.external_x = self.props.external:get_position()
            end}
            "#,
        )?;
        let mut world = Scene::new();
        let existing = world.spawn_with_uuid(external)?;
        world.set_transform(
            existing,
            Transform {
                position: Vec3::X * 17.0,
                ..Default::default()
            },
        )?;
        let instance_uuid = Uuid::new_v4();
        let projected = world.instantiate_prefab(
            &prefab,
            PrefabInstance::new(
                instance_uuid,
                "prefabs/test.prefab.ron".parse()?,
                prefab.root_transform()?,
            ),
            None,
            &mut DeserializeContext::new(&mut assets),
            &registry,
        )?;
        let live_owner = world.uuid(projected).expect("instance root is present");
        let live_target = prefab_node_uuid(instance_uuid, source);
        let script = world
            .component::<ScriptComponent>(projected)
            .map(|script| (*script).clone())
            .expect("projected component exists");
        assert!(script.props.is_empty());
        let mut runtime = ScriptRuntime::new(root.path())?;
        let context = runtime.run_phase(ScriptContext::new(world), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(live_owner));
        let props = state(&runtime, live_owner)?;
        assert_eq!(props.raw_get::<i32>("local_x")?, 3);
        assert_eq!(props.raw_get::<i32>("external_x")?, 17);

        let mut world = context.scene;
        let mut snapshot = SceneFile::from_scene_flattened(
            &world,
            &SerializeContext { assets: &assets },
            &registry,
        )?;
        crate::materialize_flattened_prefab_defaults(&world, &mut snapshot, root.path())?;
        assert!(
            world
                .component::<ScriptComponent>(projected)
                .expect("the live script is unchanged")
                .props
                .is_empty()
        );
        let restored = snapshot.into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        assert!(
            restored
                .prefab_node(
                    restored
                        .entity_by_uuid(live_owner)
                        .expect("the flattened snapshot preserves live UUIDs")
                )
                .is_none()
        );
        let mut restored_runtime = ScriptRuntime::new(root.path())?;
        let _restored_context =
            restored_runtime.run_phase(ScriptContext::new(restored), ScriptPhase::Begin);
        assert!(!restored_runtime.is_faulted(live_owner));
        assert_eq!(
            state(&restored_runtime, live_owner)?.raw_get::<i32>("local_x")?,
            3
        );

        let materialized =
            crate::materialize_prefab_entity_defaults(&world, live_owner, &script, root.path())?
                .expect("only the template-local reference needs materializing");
        assert_eq!(materialized.props.len(), 1);
        assert_eq!(
            materialized.props.get("target"),
            Some(&ScriptPropValue::Entity(Some(live_target)))
        );
        assert!(world.unpack_prefab(live_owner));
        world.set_script(projected, materialized)?;

        let mut runtime = ScriptRuntime::new(root.path())?;
        let _context = runtime.run_phase(ScriptContext::new(world), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(live_owner));
        let props = state(&runtime, live_owner)?;
        assert_eq!(props.raw_get::<i32>("local_x")?, 3);
        assert_eq!(props.raw_get::<i32>("external_x")?, 17);
        Ok(())
    }

    #[test]
    fn props_cannot_be_written_or_replaced_from_luau() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = "scripts/guard.luau";
        write(
            root.path(),
            path,
            r#"
            return {
                on_start = function(self)
                    local ok, err = pcall(function() self.props.speed = 99 end)
                    assert(not ok and string.find(tostring(err), "self.props is read-only", 1, true))
                    ok, err = pcall(function() self.props = {} end)
                    assert(not ok and string.find(tostring(err), "self.props is read-only", 1, true))
                    assert(not pcall(function() rawset(self.props, "speed", 1) end))
                    assert(not pcall(function() rawset(self, "props", {}) end))
                    assert(getmetatable(self.props) == false and getmetatable(self) == false)
                    assert(self.props.speed == 2)
                    self.state = { test = true }
                    assert(self.state.test)
                end,
                on_update = function(self)
                    self.props.speed = 4
                end,
            }
            "#,
        )?;
        write(
            root.path(),
            "scripts/guard.props.ron",
            r#"{"speed": Number(2.0)}"#,
        )?;
        let mut scene = Scene::new();
        let actor = attach_script(&mut scene, path)?;
        let mut runtime = ScriptRuntime::new(root.path())?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(actor));
        assert!(state(&runtime, actor)?.raw_get::<bool>("test")?);
        let _context = runtime.run_phase(context, ScriptPhase::Update(0.1));
        assert!(runtime.is_faulted(actor));
        Ok(())
    }

    #[test]
    fn sidecar_edits_use_the_watcher_and_reload_all_instances_without_restart() -> anyhow::Result<()>
    {
        let root = tempfile::tempdir()?;
        let path = "scripts/guard.luau";
        let sidecar = "scripts/guard.props.ron";
        write(
            root.path(),
            path,
            r#"
            local executes = (Game.state.executes or 0) + 1
            return {
                on_start = function(self)
                    assert(self.props.speed == nil)
                    self.state = { started = true, reloads = 0, cached = self.props }
                    Game.state.executes = executes
                end,
                on_reload = function(self)
                    assert(self.state.started and self.state.cached == self.props)
                    self.state.value = self.props.speed
                    self.state.reloads += 1
                end,
            }
            "#,
        )?;
        let mut scene = Scene::new();
        let a = attach_script(&mut scene, path)?;
        let b = attach_script(&mut scene, path)?;
        let mut runtime = ScriptRuntime::new(root.path())?;
        let mut context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(a) && !runtime.is_faulted(b));
        let state_a = state(&runtime, a)?;
        let state_b = state(&runtime, b)?;
        for (reloads, contents, expected) in [
            (1, Some(r#"{"speed": Number(3.0)}"#), Some(3)),
            (2, Some(r#"{"speed": Number(8.0)}"#), Some(8)),
            (3, None, None),
        ] {
            if let Some(contents) = contents {
                write(root.path(), sidecar, contents)?;
            } else {
                fs::remove_file(root.path().join(sidecar))?;
            }
            let timeout = Instant::now() + Duration::from_secs(3);
            while state_a.raw_get::<i32>("reloads")? < reloads && Instant::now() < timeout {
                std::thread::sleep(Duration::from_millis(10));
                context = runtime.run_phase(context, ScriptPhase::Begin);
            }
            for state in [&state_a, &state_b] {
                assert_eq!(state.raw_get::<i32>("reloads")?, reloads);
                assert_eq!(state.raw_get::<Option<i32>>("value")?, expected);
            }
            assert!(!runtime.is_faulted(a) && !runtime.is_faulted(b));
        }
        assert_eq!(runtime.game_state.raw_get::<i32>("executes")?, 1);
        Ok(())
    }

    #[test]
    fn require_shares_one_module_execution_across_distinct_scripts() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(
            root,
            "data/items.luau",
            r#"
            local next_item = 0
            return { take = function()
                next_item += 1
                return next_item
            end }
        "#,
        )?;
        for (path, require) in [
            ("scripts/a.luau", r#"require("data/items")"#),
            ("scripts/b.luau", r#"require("data/items.luau")"#),
        ] {
            write(
                root,
                path,
                &format!(
                    r#"
                local shared = {require}
                return {{ on_start = function(self)
                    self.state.item = shared.take()
                end }}
            "#
                ),
            )?;
        }
        let mut scene = Scene::new();
        let a = attach_script(&mut scene, "scripts/a.luau")?;
        let b = attach_script(&mut scene, "scripts/b.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let _context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(a) && !runtime.is_faulted(b));
        assert_eq!(state(&runtime, a)?.get::<u32>("item")?, 1);
        assert_eq!(state(&runtime, b)?.get::<u32>("item")?, 2);
        Ok(())
    }

    #[test]
    fn require_cycle_faults_with_the_complete_path_chain() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(
            root,
            "scripts/actor.luau",
            r#"require("data/a"); return {}"#,
        )?;
        write(root, "data/a.luau", r#"return require("data/b")"#)?;
        write(root, "data/b.luau", r#"return require("data/a")"#)?;
        let mut scene = Scene::new();
        let actor = attach_script(&mut scene, "scripts/actor.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let _context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(runtime.is_faulted(actor));
        let error = fault(&runtime, "scripts/actor.luau")?;
        assert!(
            error.contains("data/a.luau -> data/b.luau -> data/a.luau"),
            "{error}"
        );
        assert!(error.contains("scripts/actor.luau"), "{error}");
        Ok(())
    }

    #[test]
    fn missing_and_broken_module_name_the_importing_script_and_fault_it() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(
            root,
            "scripts/missing.luau",
            r#"require("data/missing"); return {}"#,
        )?;
        write(
            root,
            "scripts/broken.luau",
            r#"require("data/broken"); return {}"#,
        )?;
        write(root, "data/broken.luau", r#"error("invalid inventory")"#)?;
        let mut scene = Scene::new();
        let missing = attach_script(&mut scene, "scripts/missing.luau")?;
        let broken = attach_script(&mut scene, "scripts/broken.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(runtime.is_faulted(missing) && runtime.is_faulted(broken));
        let error = fault(&runtime, "scripts/missing.luau")?;
        assert!(
            error.contains("scripts/missing.luau") && error.contains("data/missing.luau"),
            "{error}"
        );
        let error = fault(&runtime, "scripts/broken.luau")?;
        assert!(
            error.contains("scripts/broken.luau")
                && error.contains("data/broken.luau")
                && error.contains("invalid inventory"),
            "{error}"
        );

        write(root, "data/missing.luau", "return 13")?;
        let path = "data/missing.luau".parse()?;
        runtime.request_reload(&path);
        let _context = runtime.run_phase(context, ScriptPhase::Begin);
        assert!(!runtime.is_faulted(missing) && runtime.is_faulted(broken));
        Ok(())
    }

    #[test]
    fn require_rejects_lexical_paths_outside_the_project() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(
            root,
            "scripts/traversal.luau",
            r#"require("../other/data"); return {}"#,
        )?;
        write(
            root,
            "scripts/absolute.luau",
            r#"require("/private/data"); return {}"#,
        )?;
        write(
            root,
            "scripts/windows.luau",
            r#"require("C:/Users/data"); return {}"#,
        )?;
        let mut scene = Scene::new();
        let paths = [
            "scripts/traversal.luau",
            "scripts/absolute.luau",
            "scripts/windows.luau",
        ];
        let ids = paths.map(|path| attach_script(&mut scene, path));
        let mut runtime = ScriptRuntime::new(root)?;
        let _context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        for (path, uuid) in paths.into_iter().zip(ids) {
            assert!(runtime.is_faulted(uuid?));
            assert!(fault(&runtime, path)?.contains("invalid require"));
        }
        Ok(())
    }

    #[test]
    fn reload_tracks_require_inside_deferred_exported_functions() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(
            root,
            "data/lookup.luau",
            r#"return function() return require("data/values") end"#,
        )?;
        write(
            root,
            "scripts/actor.luau",
            r#"
                local lookup = require("data/lookup")
                return {
                    on_start = function(self) self.state.starts = 1 end,
                    on_update = function(self) self.state.value = lookup() end,
                    on_reload = function(self)
                        self.state.reloaded = lookup()
                    end,
                }
            "#,
        )?;
        let mut scene = Scene::new();
        let actor = attach_script(&mut scene, "scripts/actor.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(!runtime.is_faulted(actor));
        let context = runtime.run_phase(context, ScriptPhase::Update(0.1));
        assert!(runtime.is_faulted(actor));
        write(root, "data/values.luau", "return 42")?;
        runtime.request_reload(&"data/values.luau".parse()?);
        let _context = runtime.run_phase(context, ScriptPhase::Begin);
        assert!(!runtime.is_faulted(actor));
        let table = state(&runtime, actor)?;
        assert_eq!(table.get::<u32>("starts")?, 1);
        assert_eq!(table.get::<u32>("reloaded")?, 42);
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn require_cannot_follow_a_symlink_out_of_the_asset_root() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("assets");
        write(temporary.path(), "outside.luau", "return {}")?;
        write(
            &root,
            "scripts/actor.luau",
            r#"require("escape"); return {}"#,
        )?;
        std::os::unix::fs::symlink("../outside.luau", root.join("escape.luau"))?;
        let mut scene = Scene::new();
        let actor = attach_script(&mut scene, "scripts/actor.luau")?;
        let mut runtime = ScriptRuntime::new(&root)?;
        let _context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        assert!(runtime.is_faulted(actor));
        let error = fault(&runtime, "scripts/actor.luau")?;
        assert!(
            error.contains("escape.luau") && error.contains("outside the assets root"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn editing_a_shared_transitive_module_reloads_dependents_and_keeps_instance_state()
    -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        write(root, "data/items.luau", "return 3")?;
        write(
            root,
            "scripts/lib/items.luau",
            r#"return require("data/items")"#,
        )?;
        let source = r#"
            local high = require("scripts/lib/items")
            return {
                on_start = function(self)
                    self.state.total = high
                    self.state.starts = 1
                    self.state.reloads = 0
                end,
                on_reload = function(self)
                    self.state.total += high
                    self.state.reloads += 1
                end,
            }
        "#;
        for path in ["scripts/a.luau", "scripts/b.luau"] {
            write(root, path, source)?;
        }
        let mut scene = Scene::new();
        let a = attach_script(&mut scene, "scripts/a.luau")?;
        let b = attach_script(&mut scene, "scripts/b.luau")?;
        let mut runtime = ScriptRuntime::new(root)?;
        let mut context = runtime.run_phase(ScriptContext::new(scene), ScriptPhase::Begin);
        let initial = [state(&runtime, a)?, state(&runtime, b)?];
        for table in &initial {
            assert_eq!(table.get::<u32>("total")?, 3);
        }
        write(root, "data/items.luau", "return 10")?;
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            context = runtime.run_phase(context, ScriptPhase::Begin);
            if initial[0].get::<u32>("reloads")? == 1 {
                break;
            }
            assert!(
                Instant::now() < until,
                "module change did not reach the file watcher"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        runtime.request_reload(&"data/items.luau".parse()?);
        let _context = runtime.run_phase(context, ScriptPhase::Begin);
        for (uuid, old) in [a, b].into_iter().zip(initial) {
            assert!(!runtime.is_faulted(uuid));
            let table = state(&runtime, uuid)?;
            assert_eq!(table.to_pointer(), old.to_pointer());
            assert_eq!(table.get::<u32>("total")?, 13);
            assert_eq!(table.get::<u32>("starts")?, 1);
            assert_eq!(table.get::<u32>("reloads")?, 1);
        }
        Ok(())
    }
}
