use std::{
    cell::Cell,
    collections::{HashMap, HashSet, hash_map::Entry},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use engine_assets::{AssetError, AssetPath};
use engine_physics::CollisionEvent;
use engine_scene::{Entity, Uuid};
use mlua::{ChunkMode, Function, Lua, Table, Value, VmState};

use crate::{
    api::{EntityHandle, ScriptContext, install_api},
    source::{Sources, parse_script_path},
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
}

#[derive(Clone, Copy, Debug)]
pub enum ScriptPhase {
    /// Drain file notifications, reconcile attached scripts, and run start/reload hooks.
    Begin,
    Update(f32),
    Fixed(f32),
    Collisions,
    /// Run after this frame's render poses have been interpolated.
    LateUpdate(f32),
}

#[derive(Clone, Copy)]
enum Hook {
    Start,
    Update(f32),
    Fixed(f32),
    LateUpdate(f32),
    Enter(Uuid),
    Exit(Uuid),
    Reload,
}

struct Hooks {
    start: Option<Function>,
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
    fingerprint: Option<u64>,
    version: u64,
    hooks: Option<Result<Hooks, ScriptingError>>,
}

impl Module {
    fn refresh(
        &mut self,
        lua: &Lua,
        deadline: &Cell<Option<Instant>>,
        sources: &Sources,
        path: &AssetPath,
    ) {
        let source = sources.read(path);
        if self.fingerprint == Some(source.fingerprint) {
            return;
        }
        self.fingerprint = Some(source.fingerprint);
        self.version = self.version.wrapping_add(1);
        self.hooks = Some(
            source
                .bytes
                .map_err(ScriptingError::from)
                .and_then(|bytes| {
                    evaluate_module(lua, deadline, path, &bytes).map_err(ScriptingError::from)
                }),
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
    deadline: Rc<Cell<Option<Instant>>>,
    sources: Sources,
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
        lua.set_app_data::<Option<ScriptContext>>(None);
        // This runtime has no script-accessible filesystem, loaders, or debug
        // capabilities. All module IO is performed by Sources.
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
            deadline,
            sources: Sources::new(assets_root).map_err(ScriptingError::SourceRoot)?,
            requested_reload: HashSet::new(),
            modules: HashMap::new(),
            instances: HashMap::new(),
            active: Vec::new(),
            begin_epoch: 0,
            hierarchy_stack: Vec::new(),
            collisions: Vec::new(),
        })
    }

    /// Request a content check during the next Begin. An unchanged source is
    /// intentionally not re-evaluated, including when an instance is faulted.
    pub fn request_reload(&mut self, path: &AssetPath) {
        self.requested_reload.insert(path.clone());
    }

    pub fn is_faulted(&self, uuid: Uuid) -> bool {
        self.instances
            .get(&uuid)
            .is_some_and(|instance| instance.faulted)
    }

    /// Move the existing context into the VM only for the given phase. This is
    /// the sole bridge for installed Rust API functions; no scoped callbacks or
    /// per-hook scene clones are used. The caller flushes the returned context
    /// before starting the next phase.
    pub fn run_phase(&mut self, mut context: ScriptContext, phase: ScriptPhase) -> ScriptContext {
        if matches!(phase, ScriptPhase::Begin) {
            self.reconcile(&context);
        }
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
            ScriptPhase::Begin => self.start_and_reload(),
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

    fn reconcile(&mut self, context: &ScriptContext) {
        self.active.clear();
        context
            .scene
            .visit_scripts(&mut self.hierarchy_stack, |uuid, script| {
                match self.instances.entry(uuid) {
                    Entry::Occupied(mut entry) => {
                        let instance = entry.get_mut();
                        if instance.raw_path != script.path {
                            *instance = Instance::new(&self.lua, uuid, &script.path);
                        }
                        instance.seen = true;
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(Instance::new(&self.lua, uuid, &script.path));
                    }
                }
                self.active.push(uuid);
            });
        self.instances
            .retain(|_, instance| std::mem::take(&mut instance.seen));
    }

    fn start_and_reload(&mut self) {
        let files_changed = self.sources.poll_changes();
        let epoch = self.begin_epoch;
        let previous = epoch.wrapping_sub(1);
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
            let reactivated = module.last_seen != Some(previous);
            module.last_seen = Some(epoch);
            if reactivated || self.requested_reload.contains(path) || files_changed {
                module.refresh(&self.lua, &self.deadline, &self.sources, path);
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

fn evaluate_module(
    lua: &Lua,
    deadline: &Cell<Option<Instant>>,
    path: &AssetPath,
    bytes: &[u8],
) -> mlua::Result<Hooks> {
    // Each cached module gets its own globals, with read-only sandboxed
    // libraries and engine functions inherited from the VM.
    let environment = lua.create_table()?;
    let metatable = lua.create_table()?;
    metatable.raw_set("__index", lua.globals())?;
    metatable.raw_set("__metatable", false)?;
    environment.set_metatable(Some(metatable))?;
    environment.raw_set("_G", environment.clone())?;
    deadline.set(Some(Instant::now() + HOOK_BUDGET));
    let result = lua
        .load(bytes)
        .set_mode(ChunkMode::Text)
        .set_name(format!("@{path}"))
        .set_environment(environment)
        .eval::<Table>();
    deadline.set(None);
    Hooks::from_table(result?)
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
        Hook::Enter(other) | Hook::Exit(other) => lua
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
            assert(require == nil and loadstring == nil and os == nil and io == nil and debug == nil)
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
    fn module_evaluation_obeys_budget_and_does_not_poison_the_vm() -> anyhow::Result<()> {
        let temporary = tempfile::tempdir()?;
        let runtime = ScriptRuntime::new(temporary.path())?;
        let path = "scripts/hang.luau".parse()?;
        let start = Instant::now();
        let failure = evaluate_module(&runtime.lua, &runtime.deadline, &path, b"while true do end");
        assert!(
            failure
                .err()
                .is_some_and(|error| error.to_string().contains("100 ms time budget")),
            "module top-level loop must be interrupted"
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(runtime.deadline.get().is_none());
        evaluate_module(&runtime.lua, &runtime.deadline, &path, b"return {}")?;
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
}
