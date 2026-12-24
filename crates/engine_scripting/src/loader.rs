//! VM-wide Luau module values and the dependency graph for hot reload.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    path::Path,
    rc::Rc,
};

use engine_assets::AssetPath;
use mlua::{ChunkMode, ErrorContext, Lua, Value};

use crate::{
    ScriptingError,
    budget::ExecutionBudget,
    source::{SourceRevision, Sources, parse_module_path},
};

// Each nested load crosses the Lua callback boundary into Rust. Limit that
// stack independently of the time budget to report pathological import
// chains as script errors rather than risking a native stack overflow.
const MAX_REQUIRE_DEPTH: usize = 64;

#[derive(Default)]
struct File {
    fingerprint: Option<u64>,
    revision: u64,
    // Keep errors until their source or a dependency changes as well: retrying
    // the same failed top-level code can repeat its side effects.
    loaded: Option<mlua::Result<Value>>,
    dependencies: HashSet<AssetPath>,
    callers: HashSet<AssetPath>,
}

#[derive(Default)]
struct Cache {
    files: HashMap<AssetPath, File>,
    loading: Vec<AssetPath>,
}

pub(crate) struct ModuleLoader {
    sources: RefCell<Sources>,
    budget: Rc<ExecutionBudget>,
    cache: RefCell<Cache>,
}

impl ModuleLoader {
    pub(crate) fn new(root: &Path, budget: Rc<ExecutionBudget>) -> io::Result<Self> {
        Ok(Self {
            sources: RefCell::new(Sources::new(root)?),
            budget,
            cache: RefCell::default(),
        })
    }

    pub(crate) fn poll_changes(&self) -> bool {
        self.sources.borrow_mut().poll_changes()
    }

    #[cfg(test)]
    pub(crate) fn reads(&self) -> usize {
        self.sources.borrow().reads.get()
    }

    pub(crate) fn read_sidecar(&self, path: &AssetPath) -> SourceRevision {
        self.sources.borrow().read(path)
    }

    pub(crate) fn revision(&self, path: &AssetPath) -> u64 {
        self.cache
            .borrow()
            .files
            .get(path)
            .map_or(0, |file| file.revision)
    }

    pub(crate) fn invalidate_changed(&self) {
        let sources = self.sources.borrow();
        let mut cache = self.cache.borrow_mut();
        let files = &mut cache.files;
        let mut dirty = HashSet::new();
        let mut queue = Vec::new();
        for (path, file) in &mut *files {
            let source = sources.read(path);
            if file.fingerprint.replace(source.fingerprint) != Some(source.fingerprint) {
                dirty.insert(path.clone());
                queue.push(path.clone());
            }
        }
        // Follow the old reverse edges first, even through a faulted module.
        // This makes creation of a formerly missing dependency recover every
        // active dependent script, not just the directly importing one.
        while let Some(path) = queue.pop() {
            for caller in &files[&path].callers {
                if dirty.insert(caller.clone()) {
                    queue.push(caller.clone());
                }
            }
        }
        for path in dirty {
            let file = files
                .get_mut(&path)
                .expect("the invalidation graph contains registered files");
            file.revision = file.revision.wrapping_add(1);
            file.loaded = None;
            let dependencies = std::mem::take(&mut file.dependencies);
            for dependency in dependencies {
                files
                    .get_mut(&dependency)
                    .expect("a recorded dependency has a cache entry")
                    .callers
                    .remove(&path);
            }
        }
    }

    pub(crate) fn load(self: &Rc<Self>, lua: &Lua, path: &AssetPath) -> mlua::Result<Value> {
        self.budget.check()?;
        {
            let mut cache = self.cache.borrow_mut();
            if let Some(i) = cache.loading.iter().position(|p| p == path) {
                let chain = cache.loading[i..]
                    .iter()
                    .chain(std::iter::once(path))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(mlua::Error::runtime(format!("cyclic require: {chain}")));
            }
            if let Some(result) = cache.files.get(path).and_then(|file| file.loaded.as_ref()) {
                return result.clone();
            }
            if cache.loading.len() >= MAX_REQUIRE_DEPTH {
                return Err(mlua::Error::runtime(format!(
                    "require nesting exceeds {MAX_REQUIRE_DEPTH} files at {path}"
                )));
            }
            if !cache.files.contains_key(path) {
                cache.files.insert(path.clone(), File::default());
            }
            cache.loading.push(path.clone());
        }
        let source = self.budget.suspend(|| self.sources.borrow().read(path));
        let value = source
            .bytes
            .map_err(|error| mlua::Error::external(ScriptingError::from(error)))
            .with_context(|_| format!("could not read Luau source {path}"))
            .and_then(|bytes| self.budget.run_module(|| self.evaluate(lua, path, &bytes)));

        let mut cache = self.cache.borrow_mut();
        let previous = cache.loading.pop();
        debug_assert_eq!(previous.as_ref(), Some(path), "module evaluation is nested");
        let file = cache
            .files
            .get_mut(path)
            .expect("evaluating a source always registers its cache entry");
        file.fingerprint = Some(source.fingerprint);
        file.loaded = Some(value.clone());
        value
    }

    fn evaluate(self: &Rc<Self>, lua: &Lua, path: &AssetPath, bytes: &[u8]) -> mlua::Result<Value> {
        // Bind require to this file, including when an exported function
        // calls it later. Only inherited engine functions and libraries are
        // shared through the sandbox; normal globals stay per source file.
        let environment = lua.create_table()?;
        let metatable = lua.create_table()?;
        metatable.raw_set("__index", lua.globals())?;
        metatable.raw_set("__metatable", false)?;
        environment.set_metatable(Some(metatable))?;
        environment.raw_set("_G", environment.clone())?;
        let caller = path.clone();
        let loader = Rc::downgrade(self);
        environment.raw_set(
            "require",
            lua.create_function(move |lua, raw: mlua::String| {
                let loader = loader
                    .upgrade()
                    .expect("runtime owns the loader for every scheduled Luau call");
                let raw = raw.to_str()?;
                let path = parse_module_path(&raw)
                    .map_err(mlua::Error::external)
                    .with_context(|_| format!("{caller}: invalid require({raw:?})"))?;
                loader.record_require(&caller, &path);
                loader
                    .load(lua, &path)
                    .with_context(|_| format!("{caller} could not require {path}"))
            })?,
        )?;
        // Compilation and top-level execution share the module budget. The
        // VM can interrupt only Lua execution; native compilation is checked
        // at the first interrupt or when the evaluation returns.
        lua.load(bytes)
            .set_mode(ChunkMode::Text)
            .set_name(format!("@{path}"))
            .set_environment(environment)
            .eval::<Value>()
    }

    fn record_require(&self, caller: &AssetPath, required: &AssetPath) {
        let mut cache = self.cache.borrow_mut();
        let files = &mut cache.files;
        // Modules still depend on missing and broken files: editing the
        // target later must refresh every caller from the failed attempt.
        let dependencies = &mut files
            .get_mut(caller)
            .expect("the module loader registers callers before evaluating them")
            .dependencies;
        if dependencies.contains(required) {
            return;
        }
        dependencies.insert(required.clone());
        files
            .entry(required.clone())
            .or_default()
            .callers
            .insert(caller.clone());
    }
}
