use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use engine_assets::{AssetError, AssetPath};
use engine_gameplay::{ScriptState, StateValue};
use engine_physics::CollisionEvent;
use engine_scene::{Entity, Scene, ScriptComponent, Tag, Uuid};
use mlua::{Function, Lua, Table, Value, VmState};

use crate::{
    api::{EntityHandle, ScriptContext, install_api},
    game::install_game_api,
    loader::ModuleLoader,
    source::parse_script_path,
    state_value::{capture_value, restore_value},
};

const HOOK_BUDGET: Duration = Duration::from_millis(100);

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
    Update(f32),
    Fixed(f32),
    Collisions,
    /// Run after this frame's render poses have been interpolated.
    LateUpdate(f32),
}

#[derive(Clone, Copy)]
enum Hook {
    Start,
    SceneEnter(Uuid),
    Update(f32),
    Fixed(f32),
    LateUpdate(f32),
    Enter(Uuid),
    Exit(Uuid),
    Reload,
}

struct Hooks {
    start: Option<Function>,
    scene_enter: Option<Function>,
    update: Option<Function>,
    fixed: Option<Function>,
    late_update: Option<Function>,
    enter: Option<Function>,
    exit: Option<Function>,
    reload: Option<Function>,
}

impl Hooks {
    fn from_table(table: Table) -> mlua::Result<Self> {
        Ok(Self {
            start: table.raw_get("on_start")?,
            scene_enter: table.raw_get("on_scene_enter")?,
            update: table.raw_get("on_update")?,
            fixed: table.raw_get("on_fixed_update")?,
            late_update: table.raw_get("on_late_update")?,
            enter: table.raw_get("on_collision_enter")?,
            exit: table.raw_get("on_collision_exit")?,
            reload: table.raw_get("on_reload")?,
        })
    }

    fn function(&self, hook: Hook) -> Option<&Function> {
        match hook {
            Hook::Start => self.start.as_ref(),
            Hook::SceneEnter(_) => self.scene_enter.as_ref(),
            Hook::Update(_) => self.update.as_ref(),
            Hook::Fixed(_) => self.fixed.as_ref(),
            Hook::LateUpdate(_) => self.late_update.as_ref(),
            Hook::Enter(_) => self.enter.as_ref(),
            Hook::Exit(_) => self.exit.as_ref(),
            Hook::Reload => self.reload.as_ref(),
        }
    }
}

#[derive(Default)]
struct Module {
    last_seen: Option<u64>,
    source_revision: Option<u64>,
    version: u64,
    hooks: Option<Result<Hooks, ScriptingError>>,
}

impl Module {
    fn refresh(
        &mut self,
        lua: &Lua,
        deadline: &Cell<Option<Instant>>,
        loader: &Rc<ModuleLoader>,
        path: &AssetPath,
    ) {
        let revision = loader.revision(path);
        if self.source_revision == Some(revision) {
            return;
        }
        self.source_revision = Some(revision);
        self.version = self.version.wrapping_add(1);
        deadline.set(Some(Instant::now() + HOOK_BUDGET));
        // Nested require calls inherit this deadline, rather than getting
        // another 100 ms per file.
        let result = loader.load(lua, path);
        deadline.set(None);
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
    self_table: Option<Table>,
    seen: bool,
    version: u64,
    started: bool,
    faulted: bool,
}

impl Instance {
    fn new(lua: &Lua, uuid: Uuid, raw_path: &str) -> Self {
        let mut instance = Self {
            raw_path: raw_path.into(),
            path: None,
            self_table: None,
            seen: true,
            version: 0,
            started: false,
            faulted: false,
        };
        match parse_script_path(raw_path) {
            Ok(path) => instance.path = Some(path),
            Err(error) => {
                instance.fault(uuid, &error);
                return instance;
            }
        }
        match make_self(lua, uuid) {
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
    deadline: Rc<Cell<Option<Instant>>>,
    loader: Rc<ModuleLoader>,
    requested_reload: HashSet<AssetPath>,
    modules: HashMap<AssetPath, Module>,
    instances: HashMap<Uuid, Instance>,
    active: Vec<Uuid>,
    begin_epoch: u64,
    hierarchy_stack: Vec<Entity>,
    collisions: Vec<Collision>,
}

impl ScriptRuntime {
    pub fn new(assets_root: &Path) -> Result<Self, ScriptingError> {
        let lua = Lua::new();
        install_api(&lua)?;
        let game_state = install_game_api(&lua)?;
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

        let deadline = Rc::new(Cell::new(None::<Instant>));
        let interrupt_deadline = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            if interrupt_deadline
                .get()
                .is_some_and(|limit| Instant::now() >= limit)
            {
                return Err(mlua::Error::runtime(
                    "Luau script exceeded the 100 ms time budget",
                ));
            }
            Ok(VmState::Continue)
        });
        Ok(Self {
            lua,
            game_state,
            deadline,
            loader: Rc::new(ModuleLoader::new(assets_root).map_err(ScriptingError::SourceRoot)?),
            requested_reload: HashSet::new(),
            modules: HashMap::new(),
            instances: HashMap::new(),
            active: Vec::new(),
            begin_epoch: 0,
            hierarchy_stack: Vec::new(),
            collisions: Vec::new(),
        })
    }

    /// Request a content check during the next Begin, including dependencies.
    /// Unchanged sources are not re-evaluated, even for a faulted instance.
    pub fn request_reload(&mut self, path: &AssetPath) {
        self.requested_reload.insert(path.clone());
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
            let state = capture_value(&self.lua, table.raw_get("state")?, &owner, "self.state")?;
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
                table.raw_set("state", value)?;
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
        let scripts_changed = matches!(phase, ScriptPhase::Begin) && self.reconcile(&context.scene);
        if matches!(phase, ScriptPhase::LateUpdate(_)) {
            context.begin_late_update();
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
            ScriptPhase::Begin => self.start_and_reload(scripts_changed),
            ScriptPhase::SceneEnter(spawn) => self.update_all(Hook::SceneEnter(spawn)),
            ScriptPhase::Update(dt) => self.update_all(Hook::Update(dt)),
            ScriptPhase::Fixed(dt) => self.update_all(Hook::Fixed(dt)),
            ScriptPhase::Collisions => self.dispatch_collisions(),
            ScriptPhase::LateUpdate(dt) => self.update_all(Hook::LateUpdate(dt)),
        }
        self.lua
            .app_data_mut::<Option<ScriptContext>>()
            .expect("the runtime installs its context slot once")
            .take()
            .expect("the script phase inserted its context before dispatch")
    }

    fn reconcile(&mut self, scene: &Scene) -> bool {
        let mut scripts_changed = false;
        self.active.clear();
        scene.visit_scripts(&mut self.hierarchy_stack, |uuid, script| {
            match self.instances.entry(uuid) {
                Entry::Occupied(mut entry) => {
                    let instance = entry.get_mut();
                    if instance.raw_path != script.path {
                        *instance = Instance::new(&self.lua, uuid, &script.path);
                        scripts_changed = true;
                    }
                    instance.seen = true;
                }
                Entry::Vacant(entry) => {
                    entry.insert(Instance::new(&self.lua, uuid, &script.path));
                    scripts_changed = true;
                }
            }
            self.active.push(uuid);
        });
        self.instances
            .retain(|_, instance| std::mem::take(&mut instance.seen));
        scripts_changed
    }

    fn start_and_reload(&mut self, scripts_changed: bool) {
        let files_changed =
            self.loader.poll_changes() || scripts_changed || !self.requested_reload.is_empty();
        if files_changed {
            self.loader.invalidate_changed();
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
            if module.hooks.is_none() || files_changed {
                module.refresh(&self.lua, &self.deadline, &self.loader, path);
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
            if instance.version == module.version || instance.self_table.is_none() {
                continue;
            }
            let reload = instance.version != 0;
            instance.version = module.version;
            instance.faulted = false;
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
                invoke(
                    &self.lua,
                    &self.deadline,
                    instance,
                    uuid,
                    hooks,
                    Hook::Start,
                );
            }
            if reload && !instance.faulted {
                invoke(
                    &self.lua,
                    &self.deadline,
                    instance,
                    uuid,
                    hooks,
                    Hook::Reload,
                );
            }
        }
    }

    fn update_all(&mut self, hook: Hook) {
        for &uuid in &self.active {
            dispatch(
                &self.lua,
                &self.deadline,
                &self.modules,
                &mut self.instances,
                uuid,
                hook,
            );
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
                    &self.deadline,
                    &self.modules,
                    &mut self.instances,
                    uuid,
                    hook,
                );
            }
        }
    }
}

fn make_self(lua: &Lua, uuid: Uuid) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.raw_set("entity", lua.create_userdata(EntityHandle(uuid))?)?;
    table.raw_set("state", lua.create_table()?)?;
    Ok(table)
}

fn dispatch(
    lua: &Lua,
    deadline: &Cell<Option<Instant>>,
    modules: &HashMap<AssetPath, Module>,
    instances: &mut HashMap<Uuid, Instance>,
    uuid: Uuid,
    hook: Hook,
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
    invoke(lua, deadline, instance, uuid, hooks, hook);
}

fn invoke(
    lua: &Lua,
    deadline: &Cell<Option<Instant>>,
    instance: &mut Instance,
    uuid: Uuid,
    hooks: &Hooks,
    hook: Hook,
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
    deadline.set(Some(Instant::now() + HOOK_BUDGET));
    let result = match hook {
        Hook::Start | Hook::Reload => function.call::<()>(table.clone()),
        Hook::Update(dt) | Hook::Fixed(dt) | Hook::LateUpdate(dt) => {
            function.call::<()>((table.clone(), dt))
        }
        Hook::Enter(other) | Hook::Exit(other) | Hook::SceneEnter(other) => lua
            .create_userdata(EntityHandle(other))
            .and_then(|other| function.call::<()>((table.clone(), other))),
    };
    deadline.set(None);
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
    use std::fs;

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
            scene.set_script(
                entity,
                ScriptComponent {
                    path: source_path.into(),
                },
            )?;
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
        fs::write(temporary.path().join("hang.luau"), b"while true do end")?;
        fs::write(temporary.path().join("fine.luau"), b"return {}")?;
        let runtime = ScriptRuntime::new(temporary.path())?;
        let path = "hang.luau".parse()?;
        let start = Instant::now();
        let mut module = Module::default();
        module.refresh(&runtime.lua, &runtime.deadline, &runtime.loader, &path);
        let failure = module.hooks.expect("refresh records the outcome");
        assert!(
            failure
                .err()
                .is_some_and(|error| error.to_string().contains("100 ms time budget")),
            "module top-level loop must be interrupted"
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(runtime.deadline.get().is_none());
        let mut fine = Module::default();
        fine.refresh(
            &runtime.lua,
            &runtime.deadline,
            &runtime.loader,
            &"fine.luau".parse()?,
        );
        fine.hooks.expect("refresh records the outcome")?;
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
        scene.set_script(
            entity,
            ScriptComponent {
                path: "scripts/reload.luau".into(),
            },
        )?;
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
            .raw_get("state")?;
        assert_eq!(state.raw_get::<i32>("count")?, 2);
        Ok(())
    }
    fn attach_script(scene: &mut Scene, path: &str) -> anyhow::Result<Uuid> {
        let entity = scene.spawn()?;
        scene.set_script(entity, ScriptComponent { path: path.into() })?;
        Ok(scene
            .uuid(entity)
            .expect("a live scripted entity has a UUID"))
    }

    fn state(runtime: &ScriptRuntime, uuid: Uuid) -> mlua::Result<Table> {
        runtime.instances[&uuid]
            .self_table
            .as_ref()
            .expect("a valid script path gets an instance table")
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
