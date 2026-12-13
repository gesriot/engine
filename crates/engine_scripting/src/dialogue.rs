use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use engine_assets::{AssetError, AssetPath};
use engine_gameplay::{
    CompiledChoice, CompiledContinuation, CompiledDialogue, CompiledNode, DIALOGUE_END as END,
    DialogueActive, DialogueCheck, DialogueGraph, DialogueMemory, DialogueSave, Effect,
    EffectAction, EvalContext, Expr, Fact, FactType, FactsCatalog, ItemCatalog,
};
use engine_scene::{ItemStack, Scene, ScriptComponent, ScriptPropValue, Uuid};
use mlua::{AnyUserData, Lua, Table, Value};

use crate::{
    EntityHandle, ScriptingError,
    api::{read_context, with_context},
    game::GameApi,
    read_script_props,
    source::read_source,
};

const MAX_STEPS: u8 = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(250);
static NO_VALUES: BTreeMap<String, Fact> = BTreeMap::new();
static NO_VISITS: BTreeMap<String, u64> = BTreeMap::new();

#[derive(Debug, thiserror::Error)]
enum DialogueError {
    #[error(transparent)]
    AssetPath(#[from] AssetError),
    #[error("dialogue path must name an asset-relative .dialogue.ron file")]
    Path,
    #[error("cannot read dialogue {path}")]
    Read {
        path: AssetPath,
        #[source]
        source: io::Error,
    },
    #[error("cannot parse dialogue {path}")]
    Parse {
        path: AssetPath,
        #[source]
        source: Box<ron::error::SpannedError>,
    },
    #[error("dialogue {path} is invalid for speaker {speaker}: {problems}")]
    Graph {
        path: AssetPath,
        speaker: Uuid,
        problems: String,
    },
    #[error("dialogue speaker {0} no longer exists")]
    SpeakerGone(Uuid),
    #[error("cannot read speaker {speaker} properties")]
    SpeakerProps {
        speaker: Uuid,
        #[source]
        source: Box<ScriptingError>,
    },
    #[error("node {node:?} no longer exists as a Say node in {path}")]
    MissingNode { path: AssetPath, node: String },
}

fn parse_path(raw: &str) -> Result<AssetPath, DialogueError> {
    let path: AssetPath = raw.parse()?;
    let canonical = path.to_string();
    if path.is_builtin() || canonical.contains('#') || !canonical.ends_with(".dialogue.ron") {
        return Err(DialogueError::Path);
    }
    Ok(path)
}

struct Session {
    path: AssetPath,
    address: String,
    speaker: Uuid,
    graph: CompiledDialogue,
    speaker_defaults: BTreeMap<String, Fact>,
    source: u64,
    // Failed edits are remembered in source but don't change the active revision.
    live_revision: u64,
    reload_at: Instant,
}

impl Session {
    fn open(
        path: AssetPath,
        speaker: Uuid,
        root: &Path,
        rules: bool,
        scene: &Scene,
        catalog: &FactsCatalog,
        items: &ItemCatalog,
    ) -> Result<Self, DialogueError> {
        let bytes = read_source(root, &path).map_err(|source| DialogueError::Read {
            path: path.clone(),
            source,
        })?;
        let source = fingerprint(&bytes);
        let graph = parse_graph(&path, &bytes)?;
        let (graph, speaker_defaults) =
            compile(graph, &path, speaker, root, rules, scene, (catalog, items))?;
        Ok(Self {
            address: path.to_string(),
            path,
            speaker,
            graph,
            speaker_defaults,
            source,
            live_revision: source,
            reload_at: Instant::now() + POLL_INTERVAL,
        })
    }

    fn values(&self, scene: &Scene) -> BTreeMap<String, Fact> {
        let mut values = self.speaker_defaults.clone();
        let Some(script) = scene
            .entity_by_uuid(self.speaker)
            .and_then(|entity| scene.component::<ScriptComponent>(entity))
        else {
            return values;
        };
        for (name, value) in &mut values {
            if let Some(overridden) = script
                .props
                .get(name)
                .filter(|value| value.is_valid())
                .and_then(prop_fact)
                .filter(|overridden| FactType::of(overridden) == FactType::of(value))
            {
                *value = overridden;
            }
        }
        values
    }
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn parse_graph(path: &AssetPath, bytes: &[u8]) -> Result<DialogueGraph, DialogueError> {
    ron::de::from_bytes(bytes).map_err(|source| DialogueError::Parse {
        path: path.clone(),
        source: Box::new(source),
    })
}

fn compile(
    graph: DialogueGraph,
    path: &AssetPath,
    speaker: Uuid,
    root: &Path,
    rules: bool,
    scene: &Scene,
    (catalog, items): (&FactsCatalog, &ItemCatalog),
) -> Result<(CompiledDialogue, BTreeMap<String, Fact>), DialogueError> {
    let entity = scene
        .entity_by_uuid(speaker)
        .ok_or(DialogueError::SpeakerGone(speaker))?;
    let mut defaults = if let Some(script) = scene.component::<ScriptComponent>(entity) {
        read_script_props(root, &script.path)
            .map_err(|source| DialogueError::SpeakerProps {
                speaker,
                source: Box::new(source),
            })?
            .into_iter()
            .filter_map(|(name, value)| prop_fact(&value).map(|value| (name, value)))
            .collect::<BTreeMap<_, _>>()
    } else {
        BTreeMap::new()
    };
    let schema = defaults
        .iter()
        .map(|(name, value)| (name.clone(), FactType::of(value)))
        .collect();
    let graph = graph
        .compile_with_items(catalog, Some(&schema), rules, items)
        .map_err(|problems| DialogueError::Graph {
            path: path.clone(),
            speaker,
            problems: problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "),
        })?;
    defaults.retain(|name, _| graph.speaker_requirements.contains_key(name));
    Ok((graph, defaults))
}

fn prop_fact(value: &ScriptPropValue) -> Option<Fact> {
    Some(match value {
        ScriptPropValue::Bool(value) => Fact::Bool(*value),
        ScriptPropValue::Number(value) => Fact::Number(*value),
        ScriptPropValue::String(value) => Fact::String(value.clone()),
        ScriptPropValue::Entity(_) | ScriptPropValue::Asset(_) => return None,
    })
}

enum Request {
    Start(Box<Session>),
    Choose(String, Option<u64>),
    Continue(Option<u64>),
    Finish,
}

pub(crate) struct Advance {
    target: String,
    steps: u8,
    check: Option<DialogueCheck>,
}

impl Advance {
    fn new(target: String) -> Self {
        Self {
            target,
            steps: 0,
            check: None,
        }
    }

    pub(crate) fn checked(&mut self, pending: PendingCheck, success: bool) {
        self.check = Some(DialogueCheck {
            name: pending.name,
            difficulty: pending.difficulty,
            success,
        });
        self.target = if success {
            pending.success
        } else {
            pending.failure
        };
    }
}

pub(crate) struct PendingCheck {
    pub(crate) speaker: Uuid,
    pub(crate) name: String,
    pub(crate) difficulty: f64,
    success: String,
    failure: String,
}

pub(crate) struct DialogueEvent {
    pub(crate) speaker: Uuid,
    pub(crate) path: String,
    pub(crate) node: String,
    pub(crate) name: String,
}

#[derive(Default)]
pub struct DialogueRuntime {
    assets: PathBuf,
    pub(crate) rules: Option<AssetPath>,
    save: DialogueSave,
    session: Option<Box<Session>>,
    request: Option<Request>,
    accepted: bool,
    pub(crate) events: Vec<DialogueEvent>,
    pub(crate) rule_errors: BTreeSet<(AssetPath, String)>,
}

impl DialogueRuntime {
    pub fn configure(&mut self, assets: &Path, rules: Option<&AssetPath>) {
        self.assets = assets.to_owned();
        self.rules = rules.cloned();
    }

    pub fn set_assets(&mut self, assets: &Path) {
        if self.assets != assets {
            self.assets = assets.to_owned();
        }
    }

    pub fn begin_frame(&mut self) {
        self.accepted = false;
    }

    pub fn needs_boundary(&self) -> bool {
        self.request.is_some() || self.session.is_some()
    }

    pub fn active(&self) -> Option<&DialogueActive> {
        self.save.active.as_ref()
    }

    pub fn memories(&self) -> &BTreeMap<Uuid, DialogueMemory> {
        &self.save.memories
    }

    pub fn snapshot(&self) -> DialogueSave {
        self.save.clone()
    }

    pub fn leave_scene(&mut self) {
        self.end();
        self.request = None;
        self.events.clear();
    }

    pub fn new_game(&mut self) {
        self.leave_scene();
        self.save.memories.clear();
    }

    /// Restore the node exactly, without incrementing visits or replaying effects.
    /// An authored change since saving can invalidate the saved node; that does
    /// not invalidate the rest of the loaded game.
    pub fn restore(
        &mut self,
        snapshot: DialogueSave,
        catalog: &FactsCatalog,
        scene: &Scene,
        items: &ItemCatalog,
    ) {
        self.leave_scene();
        self.save = snapshot;
        let Some(active) = &self.save.active else {
            return;
        };
        let open = || {
            let path = parse_path(&active.path)?;
            let session = Session::open(
                path,
                active.speaker,
                &self.assets,
                self.rules.is_some(),
                scene,
                catalog,
                items,
            )?;
            if !matches!(
                session.graph.nodes.get(&active.node),
                Some(CompiledNode::Say { .. })
            ) {
                return Err(DialogueError::MissingNode {
                    path: session.path,
                    node: active.node.clone(),
                });
            }
            Ok(session)
        };
        match open() {
            Ok(session) => self.session = Some(Box::new(session)),
            Err(error) => {
                tracing::warn!(%error, "Cannot restore the saved dialogue; ending conversation");
                self.end();
            }
        }
    }

    fn enqueue(&mut self, request: Request) {
        if self.accepted {
            tracing::warn!("Ignoring a second dialogue request in one frame");
        } else {
            self.accepted = true;
            self.request = Some(request);
        }
    }

    fn start(
        &mut self,
        raw: &str,
        speaker: Uuid,
        catalog: &FactsCatalog,
        scene: &Scene,
        items: &ItemCatalog,
    ) -> Result<bool, DialogueError> {
        if self.accepted {
            tracing::warn!("Ignoring a second dialogue request in one frame");
            return Ok(false);
        }
        if self.session.is_some() {
            return Ok(false);
        }
        let path = parse_path(raw)?;
        let session = Session::open(
            path,
            speaker,
            &self.assets,
            self.rules.is_some(),
            scene,
            catalog,
            items,
        )?;
        self.enqueue(Request::Start(Box::new(session)));
        Ok(true)
    }

    fn end(&mut self) {
        self.save.active = None;
        self.session = None;
    }

    fn refresh_graph(&mut self, scene: &Scene, catalog: &FactsCatalog, items: &ItemCatalog) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if scene.entity_by_uuid(session.speaker).is_none() {
            self.end();
            return;
        }
        if Instant::now() < session.reload_at {
            return;
        }
        session.reload_at = Instant::now() + POLL_INTERVAL;
        let bytes = match read_source(&self.assets, &session.path) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(path = %session.path, %error, "Dialogue unavailable during reload; ending conversation");
                self.end();
                return;
            }
        };
        let revision = fingerprint(&bytes);
        if revision == session.source {
            return;
        }
        // A bad intermediate edit should warn only once for those bytes.
        session.source = revision;
        let graph = match parse_graph(&session.path, &bytes) {
            Ok(graph) => graph,
            Err(error) => {
                tracing::warn!(path = %session.path, %error, detail = ?error, "Keeping the last valid dialogue graph");
                return;
            }
        };
        if let Some(active) = self.save.active.as_ref()
            && !matches!(
                graph.nodes.get(&active.node),
                Some(engine_gameplay::DialogueNode::Say { .. })
            )
        {
            tracing::warn!(path = %session.path, node = %active.node, "Current dialogue node disappeared; ending conversation");
            self.end();
            return;
        }
        match compile(
            graph,
            &session.path,
            session.speaker,
            &self.assets,
            self.rules.is_some(),
            scene,
            (catalog, items),
        ) {
            Ok((graph, defaults)) => {
                session.graph = graph;
                session.speaker_defaults = defaults;
                session.live_revision = revision;
            }
            Err(error) => {
                tracing::warn!(path = %session.path, %error, "Keeping the last valid dialogue graph")
            }
        }
    }

    pub(crate) fn prepare(&mut self, game: &mut GameApi, scene: &Scene) -> Option<Advance> {
        self.refresh_graph(scene, &game.catalog, &game.items);
        let request = self.request.take()?;
        let missing_choice = || tracing::warn!("Ignoring an unavailable or stale dialogue request");
        match request {
            Request::Start(session) => {
                scene.entity_by_uuid(session.speaker)?;
                let target = session.graph.start.clone();
                self.session = Some(session);
                Some(Advance::new(target))
            }
            Request::Finish => {
                self.end();
                None
            }
            Request::Continue(revision) => match self
                .live_revision()
                .filter(|&current| Some(current) == revision)
                .and_then(|_| self.continuation())
            {
                Some(CompiledContinuation::Next(to)) => Some(Advance::new(to.clone())),
                Some(CompiledContinuation::End) => Some(Advance::new(END.to_owned())),
                _ => {
                    missing_choice();
                    None
                }
            },
            Request::Choose(id, revision) => {
                let missing_choice = || tracing::warn!(choice = %id, "Ignoring an unavailable or stale dialogue request");
                let (Some(session), Some(active)) =
                    (self.session.as_ref(), self.save.active.as_ref())
                else {
                    missing_choice();
                    return None;
                };
                if Some(session.live_revision) != revision {
                    missing_choice();
                    return None;
                }
                let Some(CompiledNode::Say {
                    next: CompiledContinuation::Choices(choices),
                    ..
                }) = session.graph.nodes.get(&active.node)
                else {
                    missing_choice();
                    return None;
                };
                let values = session.values(scene);
                let Some(choice) = choices
                    .iter()
                    .find(|choice| choice.id == id && self.visible(session, choice, game, &values))
                else {
                    missing_choice();
                    return None;
                };
                let target = choice.target.clone();
                let active = active.clone();
                let memory = self.save.memories.entry(active.speaker).or_default();
                // Apply the effects only after validating the stable ID.
                // Do not re-check eligibility after its own effects.
                apply_effects(
                    &choice.effects,
                    game,
                    memory,
                    &values,
                    &mut self.events,
                    (active.speaker, &active.path, &active.node),
                );
                Some(Advance::new(target))
            }
        }
    }

    fn live_revision(&self) -> Option<u64> {
        self.session.as_ref().map(|session| session.live_revision)
    }

    fn continuation(&self) -> Option<&CompiledContinuation> {
        let (session, active) = (self.session.as_ref()?, self.save.active.as_ref()?);
        match session.graph.nodes.get(&active.node)? {
            CompiledNode::Say { next, .. } => Some(next),
            _ => None,
        }
    }

    fn closed(&self, speaker: Uuid, path: &str, node: &str) -> bool {
        self.save
            .memories
            .get(&speaker)
            .and_then(|memory| memory.closed.get(path))
            .is_some_and(|nodes| nodes.contains(node))
    }

    fn visible(
        &self,
        session: &Session,
        choice: &CompiledChoice,
        game: &GameApi,
        values: &BTreeMap<String, Fact>,
    ) -> bool {
        let path = session.address.as_str();
        !self.closed(session.speaker, path, &choice.target)
            && choice.condition.as_ref().is_none_or(|expr| {
                matches!(
                    expr.eval(&eval_context(
                        game,
                        self.save.memories.get(&session.speaker),
                        path,
                        values
                    )),
                    Ok(Fact::Bool(true))
                )
            })
    }

    pub(crate) fn advance(
        &mut self,
        game: &mut GameApi,
        scene: &Scene,
        travel: &mut Advance,
    ) -> Option<PendingCheck> {
        let session = self.session.as_ref()?;
        let speaker = session.speaker;
        let path = session.path.to_string();
        let values = session.values(scene);
        while travel.steps < MAX_STEPS {
            travel.steps += 1;
            let target = travel.target.as_str();
            if target == END || self.closed(speaker, &path, target) {
                self.end();
                return None;
            }
            let Some(node) = session.graph.nodes.get(target) else {
                // A successfully compiled graph cannot reference missing nodes.
                tracing::error!(%path, %speaker, %target, "Dialogue references a missing node");
                self.end();
                return None;
            };
            let memory = self.save.memories.entry(speaker).or_default();
            let visits = memory
                .visits
                .entry(path.clone())
                .or_default()
                .entry(target.to_owned())
                .or_default();
            *visits = visits.saturating_add(1);
            match node {
                CompiledNode::Say { effects, .. } => {
                    apply_effects(
                        effects,
                        game,
                        memory,
                        &values,
                        &mut self.events,
                        (speaker, &path, target),
                    );
                    self.save.active = Some(DialogueActive {
                        path,
                        speaker,
                        node: target.to_owned(),
                        check: travel.check.take(),
                    });
                    return None;
                }
                CompiledNode::Branch { cases, otherwise } => {
                    let context = eval_context(game, Some(memory), &path, &values);
                    travel.target = cases
                        .iter()
                        .find(|case| matches!(case.condition.eval(&context), Ok(Fact::Bool(true))))
                        .map_or_else(|| otherwise.clone(), |case| case.target.clone());
                }
                CompiledNode::Check {
                    name,
                    difficulty,
                    success,
                    failure,
                } => {
                    return Some(PendingCheck {
                        speaker,
                        name: name.clone(),
                        difficulty: *difficulty,
                        success: success.clone(),
                        failure: failure.clone(),
                    });
                }
            }
        }
        tracing::error!(%path, %speaker, "Dialogue exceeded the 64-step boundary limit");
        self.end();
        None
    }
}

fn eval_context<'a>(
    game: &'a GameApi,
    memory: Option<&'a DialogueMemory>,
    path: &str,
    speaker: &'a BTreeMap<String, Fact>,
) -> EvalContext<'a> {
    EvalContext {
        facts: &game.facts,
        clock: &game.clock,
        catalog: &game.catalog,
        items: &game.items,
        player: game.inventories.get("player"),
        player_equipment: game.equipment.get("player"),
        speaker,
        memory: memory.map_or(&NO_VALUES, |memory| &memory.values),
        visits: memory
            .and_then(|memory| memory.visits.get(path))
            .unwrap_or(&NO_VISITS),
    }
}

fn apply_effects(
    effects: &[Effect],
    game: &mut GameApi,
    memory: &mut DialogueMemory,
    speaker: &BTreeMap<String, Fact>,
    events: &mut Vec<DialogueEvent>,
    (uuid, path, node): (Uuid, &str, &str),
) {
    for effect in effects {
        let action = effect.eval(&eval_context(game, Some(memory), path, speaker));
        match action {
            Ok(EffectAction::Fact(key, value)) => {
                if let Err(error) = game.catalog.set_fact(&mut game.facts, &key, value) {
                    tracing::warn!(%path, %node, %error, "Dialogue fact effect was ignored");
                }
            }
            Ok(EffectAction::Memory(key, value)) => {
                if let Err(error) = game.catalog.set_memory(&mut memory.values, &key, value) {
                    tracing::warn!(%path, %node, %error, "Dialogue memory effect was ignored");
                }
            }
            Ok(EffectAction::JournalAdd(group, key)) => {
                if let Err(error) = game
                    .journal
                    .add(&game.catalog, &group, &key, BTreeMap::new())
                {
                    tracing::warn!(%path, %node, %error, "Dialogue journal effect was ignored");
                }
            }
            Ok(EffectAction::JournalStatus(group, status)) => {
                if let Err(error) = game.journal.set_status(&game.catalog, &group, status) {
                    tracing::warn!(%path, %node, %error, "Dialogue journal status effect was ignored");
                }
            }
            Ok(EffectAction::GiveItem(id, count)) => {
                let Some(item) = game.items.get(&id) else {
                    continue;
                };
                let player = game.inventories.entry("player".into()).or_default();
                let stack = ItemStack {
                    id,
                    count,
                    state: None,
                };
                if let Err(error) = player.add_exact(&stack, item.stack) {
                    tracing::warn!(%path, %node, %error, "Dialogue item grant was ignored");
                }
            }
            Ok(EffectAction::TakeItem(id, count)) => {
                let player = game.inventories.entry("player".into()).or_default();
                if player.count(&id) >= u64::from(count) {
                    player.remove(&id, count);
                } else {
                    tracing::warn!(%path, %node, %id, %count, "Dialogue item take had insufficient stock; nothing removed");
                }
            }
            Ok(EffectAction::Close(node)) => {
                memory
                    .closed
                    .entry(path.to_owned())
                    .or_default()
                    .insert(node);
            }
            Ok(EffectAction::Event(name)) => events.push(DialogueEvent {
                speaker: uuid,
                path: path.to_owned(),
                node: node.to_owned(),
                name,
            }),
            Err(error) => tracing::warn!(%path, %node, %error, "Dialogue effect was ignored"),
        }
    }
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let api = lua.create_table()?;
    api.raw_set(
        "start",
        lua.create_function(|lua, (path, speaker): (mlua::String, AnyUserData)| {
            let speaker = speaker.borrow::<EntityHandle>()?.0;
            let path = path.to_str()?;
            with_context(lua, |context| {
                context
                    .dialogue
                    .start(
                        &path,
                        speaker,
                        &context.game.catalog,
                        &context.scene,
                        &context.game.items,
                    )
                    .map_err(mlua::Error::external)
            })
        })?,
    )?;
    api.raw_set("current", lua.create_function(|lua, ()| present(lua))?)?;
    api.raw_set(
        "continue",
        lua.create_function(|lua, ()| {
            with_context(lua, |context| {
                let revision = context.dialogue.live_revision();
                context.dialogue.enqueue(Request::Continue(revision));
                Ok(())
            })
        })?,
    )?;
    api.raw_set(
        "choose",
        lua.create_function(|lua, id: mlua::String| {
            with_context(lua, |context| {
                let revision = context.dialogue.live_revision();
                context
                    .dialogue
                    .enqueue(Request::Choose(id.to_str()?.to_owned(), revision));
                Ok(())
            })
        })?,
    )?;
    api.raw_set(
        "finish",
        lua.create_function(|lua, ()| {
            with_context(lua, |context| {
                context.dialogue.enqueue(Request::Finish);
                Ok(())
            })
        })?,
    )?;
    api.raw_set(
        "memory",
        lua.create_function(|lua, (speaker, name): (AnyUserData, mlua::String)| {
            let uuid = speaker.borrow::<EntityHandle>()?.0;
            let name = name.to_str()?;
            read_context(lua, |context| {
                let values = context
                    .dialogue
                    .save
                    .memories
                    .get(&uuid)
                    .map_or(&NO_VALUES, |memory| &memory.values);
                let value = context
                    .game
                    .catalog
                    .get_memory(values, &name)
                    .map_err(mlua::Error::external)?;
                fact_to_lua(lua, value)
            })
        })?,
    )?;
    api.raw_set(
        "set_memory",
        lua.create_function(
            |lua, (speaker, name, value): (AnyUserData, mlua::String, Value)| {
                let uuid = speaker.borrow::<EntityHandle>()?.0;
                let name = name.to_str()?;
                let value = match value {
                    Value::Boolean(value) => Fact::Bool(value),
                    Value::Number(value) => Fact::Number(value),
                    Value::Integer(value) => Fact::Number(value as f64),
                    Value::String(value) => Fact::String(value.to_str()?.to_owned()),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "Dialogue.set_memory accepts only bool, number, and string",
                        ));
                    }
                };
                with_context(lua, |context| {
                    let set = |memory: &mut DialogueMemory| {
                        context
                            .game
                            .catalog
                            .set_memory(&mut memory.values, &name, value)
                            .map_err(mlua::Error::external)
                    };
                    match context.dialogue.save.memories.entry(uuid) {
                        Entry::Occupied(mut entry) => set(entry.get_mut()),
                        Entry::Vacant(entry) => {
                            let mut memory = DialogueMemory::default();
                            set(&mut memory)?;
                            entry.insert(memory);
                            Ok(())
                        }
                    }
                })
            },
        )?,
    )?;
    api.raw_set(
        "visits",
        lua.create_function(
            |lua, (speaker, path, node): (AnyUserData, mlua::String, mlua::String)| {
                let uuid = speaker.borrow::<EntityHandle>()?.0;
                let path = parse_path(&path.to_str()?)
                    .map_err(mlua::Error::external)?
                    .to_string();
                let node = node.to_str()?;
                read_context(lua, |context| {
                    let count = context
                        .dialogue
                        .save
                        .memories
                        .get(&uuid)
                        .and_then(|memory| memory.visits.get(&path)?.get(node.as_ref()))
                        .copied()
                        .unwrap_or(0);
                    Ok(i64::try_from(count).unwrap_or(i64::MAX))
                })
            },
        )?,
    )?;
    api.set_readonly(true);
    lua.globals().set("Dialogue", api)
}

fn present(lua: &Lua) -> mlua::Result<Option<Table>> {
    read_context(lua, |context| {
        let (Some(session), Some(active)) =
            (context.dialogue.session.as_ref(), context.dialogue.active())
        else {
            return Ok(None);
        };
        if context.scene.entity_by_uuid(active.speaker).is_none() {
            return Ok(None);
        }
        let Some(CompiledNode::Say {
            text, args, next, ..
        }) = session.graph.nodes.get(&active.node)
        else {
            return Ok(None);
        };
        let values = session.values(&context.scene);
        let eval = eval_context(
            &context.game,
            context.dialogue.save.memories.get(&active.speaker),
            &active.path,
            &values,
        );
        let table = lua.create_table()?;
        table.raw_set("path", active.path.as_str())?;
        table.raw_set(
            "speaker",
            lua.create_userdata(EntityHandle(active.speaker))?,
        )?;
        table.raw_set("node", active.node.as_str())?;
        table.raw_set("text", text.as_deref())?;
        table.raw_set("args", arguments(lua, args, &eval)?)?;
        let visible = lua.create_table()?;
        if let CompiledContinuation::Choices(choices) = next {
            for (index, choice) in choices
                .iter()
                .filter(|choice| {
                    context
                        .dialogue
                        .visible(session, choice, &context.game, &values)
                })
                .enumerate()
            {
                let row = lua.create_table()?;
                row.raw_set("id", choice.id.as_str())?;
                row.raw_set("text", choice.text.as_str())?;
                row.raw_set("args", arguments(lua, &choice.args, &eval)?)?;
                visible.raw_set(index + 1, row)?;
            }
        }
        table.raw_set("choices", visible)?;
        table.raw_set(
            "can_continue",
            !matches!(next, CompiledContinuation::Choices(_)),
        )?;
        if let Some(check) = &active.check {
            let row = lua.create_table()?;
            row.raw_set("name", check.name.as_str())?;
            row.raw_set("difficulty", check.difficulty)?;
            row.raw_set("success", check.success)?;
            table.raw_set("check", row)?;
        }
        Ok(Some(table))
    })
}

fn arguments(
    lua: &Lua,
    args: &BTreeMap<String, Expr>,
    context: &EvalContext<'_>,
) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (name, expr) in args {
        if let Ok(value) = expr.eval(context) {
            table.raw_set(name.as_str(), fact_to_lua(lua, &value)?)?;
        }
    }
    Ok(table)
}

fn fact_to_lua(lua: &Lua, value: &Fact) -> mlua::Result<Value> {
    Ok(match value {
        Fact::Bool(value) => Value::Boolean(*value),
        Fact::Number(value) => Value::Number(*value),
        Fact::String(value) => Value::String(lua.create_string(value)?),
    })
}
