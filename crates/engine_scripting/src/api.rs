use std::{collections::HashSet, path::PathBuf, sync::Arc};

use engine_assets::{AssetPath, AssetServer, TerrainData};
use engine_core::{ActionMap, InputState, Key};
use engine_physics::{PhysicsWorld, RayHit};
use engine_scene::{
    Entity, PrefabAsset, RenderGlobalTransform, Scene, SceneError, TerrainSample, Transform, Uuid,
};
use glam::{EulerRot, Vec2, Vec3};
use mlua::{
    AnyUserData, FromLua, Function, IntoLuaMulti, Lua, MetaMethod, MultiValue, Table, UserData,
    UserDataMethods, Value, Variadic,
};

use crate::{
    commands::{CommandBuffer, Mutation, PhysicsChange, PoseChange, Switch},
    game::GameApi,
};

/// Data made available through Lua app_data while a script phase runs.
/// The VM never stores references to the scene between calls.
pub struct ScriptContext {
    pub scene: Scene,
    pub physics: PhysicsWorld,
    pub input: InputState<Key>,
    pub actions: ActionMap,
    pub(crate) warned_actions: HashSet<String>,
    pub current_script: Option<Uuid>,
    pub fixed_hook: bool,
    pub(crate) ui_hook: bool,
    pub game: GameApi,
    pub dialogue: crate::DialogueRuntime,
    pub presentation: crate::GamePresentation,
    pub audio: crate::ScriptAudio,
    pub interaction: Option<crate::InteractionTarget>,
    pub residents: crate::ResidentSystem,
    pub navigation: crate::Navigation,
    pub(crate) messages: Vec<crate::message::Message>,
    pub(crate) prefab_root: Option<PathBuf>,
    terrains: Vec<(Entity, Arc<TerrainData>)>,
    pub(crate) commands: CommandBuffer,
    warned_stale: HashSet<Option<Uuid>>,
}

impl ScriptContext {
    pub fn new(scene: Scene) -> Self {
        Self {
            scene,
            physics: PhysicsWorld::new(),
            input: InputState::default(),
            actions: ActionMap::default(),
            warned_actions: HashSet::new(),
            current_script: None,
            fixed_hook: false,
            ui_hook: false,
            game: GameApi::default(),
            dialogue: crate::DialogueRuntime::default(),
            presentation: crate::GamePresentation::default(),
            audio: crate::ScriptAudio::default(),
            interaction: None,
            residents: crate::ResidentSystem::default(),
            navigation: crate::Navigation::default(),
            messages: Vec::new(),
            prefab_root: None,
            terrains: Vec::new(),
            commands: CommandBuffer::default(),
            warned_stale: HashSet::new(),
        }
    }

    pub fn pending_messages(&self) -> bool {
        !self.messages.is_empty()
    }

    pub(crate) fn script_input(&self) -> &InputState<Key> {
        static NEUTRAL: std::sync::LazyLock<InputState<Key>> =
            std::sync::LazyLock::new(InputState::default);
        if self.ui_hook
            || (!self.presentation.paused && self.presentation.mode == crate::GameUiMode::Game)
        {
            &self.input
        } else {
            &NEUTRAL
        }
    }

    /// The scene can change within a running game, but input configuration
    /// and warning deduplication belong to the game, not its active scene.
    pub fn inherit_input_settings(&mut self, previous: &mut Self) {
        self.actions = previous.actions.clone();
        self.warned_actions = std::mem::take(&mut previous.warned_actions);
    }

    /// A host gives the next physical press exclusively to a pending bind.
    /// Return true even on cancellation/write failure so it never hits gameplay.
    pub fn capture_player_binding(&mut self, binding: engine_core::ButtonBinding) -> bool {
        let Some(action) = self.presentation.rebind.take() else {
            return false;
        };
        if binding != engine_core::ButtonBinding::Key(Key::Escape)
            && let Some(settings) = &mut self.presentation.settings
        {
            match settings.rebind(&action, binding) {
                Ok(()) => self.actions = settings.actions().clone(),
                Err(error) => {
                    tracing::warn!(%error, cause = ?error, %action, "Could not change binding")
                }
            }
        }
        self.input.reset();
        true
    }

    /// Keep CPU data alive across the synchronous VM call without giving Lua a
    /// filesystem capability. After warming, Arc clones reuse this storage.
    pub fn refresh_terrain_assets(&mut self, assets: &AssetServer) {
        self.terrains.clear();
        self.scene.visit_terrains(|entity, terrain, _| {
            if let Some(data) = assets.terrain_arc(&terrain.path) {
                self.terrains.push((entity, Arc::clone(data)));
            }
        });
    }

    fn terrain_at(&self, x: f32, z: f32) -> Option<TerrainSample> {
        self.scene.terrain_at_with(x, z, |entity, _| {
            self.terrains
                .iter()
                .find(|(candidate, _)| *candidate == entity)
                .map(|(_, data)| data.as_ref())
        })
    }

    pub fn flush_commands(&mut self) -> Result<(), SceneError> {
        self.flush(None)
    }

    pub fn enable_prefabs(&mut self, assets: &AssetServer) {
        if self.prefab_root.is_none() {
            self.prefab_root = Some(assets.root().to_path_buf());
        }
    }

    pub fn flush_project_commands(&mut self, assets: &mut AssetServer) -> Result<(), SceneError> {
        self.flush(Some(assets))
    }

    fn flush(&mut self, assets: Option<&mut AssetServer>) -> Result<(), SceneError> {
        let result = self.commands.flush(&mut self.scene, &mut self.game, assets);
        self.warned_stale
            .retain(|script| script.is_none_or(|uuid| self.scene.entity_by_uuid(uuid).is_some()));
        result
    }

    pub(crate) fn begin_late_update(&mut self) {
        self.commands.begin_late_update();
    }

    /// Run after Sync IN, so even a newly synchronized body can be changed.
    pub fn apply_physics_commands(&mut self) {
        self.commands.apply_physics(&self.scene, &mut self.physics);
    }

    fn mutate(&mut self, handle: EntityHandle, action: Mutation) -> mlua::Result<()> {
        let existing = self.scene.entity_by_uuid(handle.0);
        if existing.is_none() && !self.commands.is_reserved(handle.0) {
            if self.warned_stale.insert(self.current_script) {
                tracing::warn!(
                    script = ?self.current_script,
                    entity = %handle.0,
                    action = action.name(),
                    "ignored mutation on stale entity"
                );
            }
            return Ok(());
        }
        if !action.is_finite() {
            return Err(mlua::Error::RuntimeError(format!(
                "{} arguments must be finite",
                action.name()
            )));
        }
        self.commands
            .queue_or_apply(&mut self.scene, handle.0, existing, action, self.fixed_hook)
            .map_err(mlua::Error::external)
    }
}

/// A stable script-facing entity reference. It does not keep an ECS entity alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityHandle(pub Uuid);

impl EntityHandle {
    fn local(self, context: &ScriptContext) -> Option<Transform> {
        let entity = context.scene.entity_by_uuid(self.0)?;
        Some(*context.scene.component::<Transform>(entity)?)
    }
}

impl UserData for EntityHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        crate::inventory_api::install_entity(methods);
        crate::equipment::install(methods);
        methods.add_meta_method(MetaMethod::Eq, |_, a, b: AnyUserData| {
            Ok(b.borrow::<Self>().is_ok_and(|b| a == &*b))
        });
        methods.add_method("is_valid", |lua, handle, ()| {
            read_context(lua, |ctx| Ok(ctx.scene.entity_by_uuid(handle.0).is_some()))
        });
        methods.add_method("get_position", |lua, handle, ()| {
            let position =
                read_context(lua, |ctx| Ok(handle.local(ctx).map(|pose| pose.position)))?;
            coordinates(lua, position)
        });
        methods.add_method("get_world_position", |lua, handle, ()| {
            let position = read_context(lua, |ctx| {
                Ok(ctx
                    .scene
                    .entity_by_uuid(handle.0)
                    .and_then(|entity| ctx.scene.world_position_now(entity)))
            })?;
            coordinates(lua, position)
        });
        methods.add_method("get_render_position", |lua, handle, ()| {
            let position = read_context(lua, |ctx| {
                Ok(ctx.scene.entity_by_uuid(handle.0).and_then(|entity| {
                    if ctx.commands.in_late_update() {
                        ctx.scene.render_position_after_edits(entity)
                    } else {
                        ctx.scene
                            .component::<RenderGlobalTransform>(entity)
                            .map(|transform| transform.0.w_axis.truncate())
                    }
                }))
            })?;
            coordinates(lua, position)
        });
        // Euler radians follow the engine's YXZ sequence; the API still
        // returns / accepts x, y, z in that order.
        methods.add_method("get_rotation_euler", |lua, handle, ()| {
            let angles = read_context(lua, |ctx| {
                Ok(handle.local(ctx).map(|pose| {
                    let (y, x, z) = pose.rotation.to_euler(EulerRot::YXZ);
                    Vec3::new(x, y, z)
                }))
            })?;
            coordinates(lua, angles)
        });
        methods.add_method("set_position", |lua, handle, (x, y, z): (f32, f32, f32)| {
            with_context(lua, |ctx| {
                ctx.mutate(
                    *handle,
                    Mutation::Pose(PoseChange::Position(Vec3::new(x, y, z))),
                )
            })
        });
        methods.add_method("translate", |lua, handle, (x, y, z): (f32, f32, f32)| {
            with_context(lua, |ctx| {
                ctx.mutate(
                    *handle,
                    Mutation::Pose(PoseChange::Translate(Vec3::new(x, y, z))),
                )
            })
        });
        methods.add_method(
            "set_rotation_euler",
            |lua, handle, (x, y, z): (f32, f32, f32)| {
                with_context(lua, |ctx| {
                    ctx.mutate(
                        *handle,
                        Mutation::Pose(PoseChange::RotationEuler(Vec3::new(x, y, z))),
                    )
                })
            },
        );
        methods.add_method(
            "apply_impulse",
            |lua, handle, (x, y, z): (f32, f32, f32)| {
                with_context(lua, |ctx| {
                    ctx.mutate(
                        *handle,
                        Mutation::Physics(PhysicsChange::Impulse(Vec3::new(x, y, z))),
                    )
                })
            },
        );
        methods.add_method(
            "set_linear_velocity",
            |lua, handle, (x, y, z): (f32, f32, f32)| {
                with_context(lua, |ctx| {
                    ctx.mutate(
                        *handle,
                        Mutation::Physics(PhysicsChange::Velocity(Vec3::new(x, y, z))),
                    )
                })
            },
        );
        methods.add_method("set_move_velocity", |lua, handle, (x, z): (f32, f32)| {
            with_context(lua, |ctx| {
                ctx.mutate(
                    *handle,
                    Mutation::Physics(PhysicsChange::CharacterVelocity(Vec2::new(x, z))),
                )
            })
        });
        methods.add_method("jump", |lua, handle, speed: f32| {
            if !speed.is_finite() || speed <= 0.0 {
                return Err(mlua::Error::runtime(
                    "jump speed must be finite and positive",
                ));
            }
            with_context(lua, |ctx| {
                ctx.mutate(
                    *handle,
                    Mutation::Physics(PhysicsChange::CharacterJump(speed)),
                )
            })
        });
        for (name, switch) in [
            ("set_character_enabled", Switch::Character),
            ("set_interactable", Switch::Interactable),
        ] {
            methods.add_method(name, move |lua, handle, on: bool| {
                with_context(lua, |ctx| ctx.mutate(*handle, Mutation::Enable(switch, on)))
            });
        }
        methods.add_method("is_grounded", |lua, handle, ()| {
            read_context(lua, |ctx| {
                Ok(ctx
                    .scene
                    .entity_by_uuid(handle.0)
                    .and_then(|entity| ctx.physics.character_motion(entity))
                    .is_some_and(|motion| motion.grounded))
            })
        });
        crate::animation_api::install(methods);
        crate::message::install(methods);
        crate::post_process_api::install(methods);
        crate::navigation::install(methods);
        crate::resident::install(methods);
        methods.add_method("play_sound", |lua, handle, args| {
            crate::audio_api::play_entity(lua, handle.0, args)
        });
        methods.add_method("destroy", |lua, handle, ()| {
            with_context(lua, |ctx| ctx.mutate(*handle, Mutation::Destroy))
        });
    }
}

pub(crate) fn install_api(lua: &Lua) -> mlua::Result<()> {
    let scene = lua.create_table()?;
    scene.set(
        "find_by_name",
        lua.create_function(|lua, name: mlua::String| {
            let name = name.to_str()?;
            read_context(lua, |ctx| {
                Ok(ctx.scene.find_by_name(&name).map(EntityHandle))
            })
        })?,
    )?;
    scene.set(
        "spawn_empty",
        lua.create_function(|lua, name: String| {
            with_context(lua, |ctx| {
                Ok(EntityHandle(ctx.commands.reserve_spawn(&ctx.scene, name)))
            })
        })?,
    )?;
    scene.set(
        "spawn_prefab",
        lua.create_function(|lua, (path, x, y, z): (mlua::String, f32, f32, f32)| {
            let path = path
                .to_str()?
                .parse::<AssetPath>()
                .map_err(mlua::Error::external)?;
            let position = Vec3::new(x, y, z);
            if !position.is_finite() {
                return Err(mlua::Error::runtime("spawn_prefab position must be finite"));
            }
            with_context(lua, |ctx| {
                let root = ctx.prefab_root.as_deref().ok_or_else(|| {
                    mlua::Error::runtime("Scene.spawn_prefab requires a project simulation")
                })?;
                let prefab = PrefabAsset::load(&path, root).map_err(mlua::Error::external)?;
                let mut transform = prefab.root_transform().map_err(mlua::Error::external)?;
                transform.position = position;
                Ok(EntityHandle(ctx.commands.reserve_prefab(
                    &ctx.scene,
                    path,
                    prefab,
                    transform,
                    ctx.current_script,
                )))
            })
        })?,
    )?;
    scene.set("raycast", lua.create_function(raycast)?)?;
    scene.set("sphere_cast", lua.create_function(sphere_cast)?)?;
    scene.set("overlap_sphere", lua.create_function(overlap_sphere)?)?;

    let input = lua.create_table()?;
    crate::input_actions::install_action_api(lua, &input)?;
    input.set(
        "is_key_down",
        lua.create_function(|lua, name: mlua::String| {
            let name = name.to_str()?;
            let key = key(&name)?;
            read_context(lua, |ctx| Ok(ctx.script_input().is_down(key)))
        })?,
    )?;
    input.set(
        "is_key_just_pressed",
        lua.create_function(|lua, name: mlua::String| {
            let name = name.to_str()?;
            let key = key(&name)?;
            read_context(lua, |ctx| Ok(ctx.script_input().just_pressed(key)))
        })?,
    )?;
    input.set(
        "get_mouse_delta",
        lua.create_function(|lua, ()| {
            read_context(lua, |ctx| {
                let delta = ctx.script_input().mouse_delta();
                Ok((delta.x, delta.y))
            })
        })?,
    )?;

    let log = lua.create_table()?;
    for (name, level) in [
        ("info", tracing::Level::INFO),
        ("warn", tracing::Level::WARN),
        ("error", tracing::Level::ERROR),
    ] {
        log.set(
            name,
            lua.create_function(move |lua, message: mlua::String| {
                let message = message.to_str()?;
                let script = read_context(lua, |ctx| Ok(ctx.current_script))?;
                match level {
                    tracing::Level::INFO => {
                        tracing::info!(target: "engine_scripting::lua", ?script, "{message}")
                    }
                    tracing::Level::WARN => {
                        tracing::warn!(target: "engine_scripting::lua", ?script, "{message}")
                    }
                    _ => tracing::error!(target: "engine_scripting::lua", ?script, "{message}"),
                }
                Ok(())
            })?,
        )?;
    }

    let info: Function = log.get("info")?;
    // The usual `print` would write past the Console and the log file.
    let print = lua.create_function(move |_, values: Variadic<Value>| {
        let texts = values
            .iter()
            .map(Value::to_string)
            .collect::<mlua::Result<Vec<_>>>()?;
        info.call::<()>(texts.join("\t"))
    })?;

    // Scripts can read common API tables, but cannot tamper with functions
    // for other instances sharing the VM.
    for table in [&scene, &input, &log] {
        table.set_readonly(true);
    }
    let globals = lua.globals();
    globals.set("print", print)?;
    globals.set("Scene", scene)?;
    globals.set("Input", input)?;
    globals.set("Log", log)?;
    install_terrain_api(lua)?;
    crate::inventory_api::install(lua)?;
    crate::interaction::install_interaction_api(lua)?;
    crate::audio_api::install_audio_api(lua)?;
    Ok(())
}

fn install_terrain_api(lua: &Lua) -> mlua::Result<()> {
    let terrain = lua.create_table()?;
    terrain.set(
        "height_at",
        lua.create_function(|lua, (x, z): (f32, f32)| {
            read_context(lua, |ctx| Ok(ctx.terrain_at(x, z).map(|v| v.height)))
        })?,
    )?;
    terrain.set(
        "normal_at",
        lua.create_function(|lua, (x, z): (f32, f32)| {
            let normal = read_context(lua, |ctx| Ok(ctx.terrain_at(x, z).map(|v| v.normal)))?;
            coordinates(lua, normal)
        })?,
    )?;
    terrain.set(
        "layer_at",
        lua.create_function(|lua, (x, z): (f32, f32)| {
            read_context(lua, |ctx| {
                Ok(ctx.terrain_at(x, z).map(|v| (v.layer + 1) as u32))
            })
        })?,
    )?;
    terrain.set_readonly(true);
    lua.globals().set("Terrain", terrain)
}

/// The last argument of a cast: one entity to pass through, or a table
/// `{ exclude = entity, characters = false }`.
struct CastFilter {
    exclude: Option<Uuid>,
    characters: bool,
}

impl FromLua for CastFilter {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Self> {
        let mut filter = Self {
            exclude: None,
            characters: true,
        };
        let Value::Table(options) = value else {
            filter.exclude = excluded_uuid(Option::from_lua(value, lua)?)?;
            return Ok(filter);
        };
        for pair in options.pairs::<mlua::String, Value>() {
            let (key, value) = pair?;
            match key.to_str()?.as_ref() {
                "exclude" => filter.exclude = excluded_uuid(Option::from_lua(value, lua)?)?,
                "characters" => filter.characters = bool::from_lua(value, lua)?,
                key => {
                    return Err(mlua::Error::runtime(format!(
                        "unknown cast option {key:?}; expected exclude or characters"
                    )));
                }
            }
        }
        Ok(filter)
    }
}

impl CastFilter {
    fn accepts(&self, context: &ScriptContext, entity: Entity) -> bool {
        (self.exclude.is_none() || context.scene.uuid(entity) != self.exclude)
            && (self.characters || context.physics.character_motion(entity).is_none())
    }
}

type RayArguments = (f32, f32, f32, f32, f32, f32, f32, CastFilter);

fn raycast(
    lua: &Lua,
    (ox, oy, oz, dx, dy, dz, max_dist, filter): RayArguments,
) -> mlua::Result<Option<Table>> {
    let origin = Vec3::new(ox, oy, oz);
    let direction = Vec3::new(dx, dy, dz);
    if !origin.is_finite() || !direction.is_finite() || !max_dist.is_finite() || max_dist < 0.0 {
        return Err(mlua::Error::RuntimeError(
            "raycast requires finite arguments and a nonnegative maximum distance".into(),
        ));
    }
    // Copy the hit/UUID out of app_data before creating any Lua values.
    let hit = read_context(lua, |ctx| {
        Ok(ctx
            .physics
            .raycast_where(origin, direction, max_dist, |entity, _| {
                filter.accepts(ctx, entity)
            })
            .and_then(|hit| Some((hit, ctx.scene.uuid(hit.entity)?))))
    })?;
    hit.map(|(hit, uuid)| hit_table(lua, hit, EntityHandle(uuid)))
        .transpose()
}

type SphereCastArguments = (f32, f32, f32, f32, f32, f32, f32, f32, CastFilter);

fn sphere_cast(
    lua: &Lua,
    (ox, oy, oz, dx, dy, dz, radius, max_dist, filter): SphereCastArguments,
) -> mlua::Result<Option<Table>> {
    let origin = Vec3::new(ox, oy, oz);
    let direction = Vec3::new(dx, dy, dz);
    if !origin.is_finite()
        || !direction.is_finite()
        || !max_dist.is_finite()
        || max_dist < 0.0
        || !radius.is_finite()
        || radius <= 0.0
    {
        return Err(mlua::Error::runtime(
            "sphere_cast requires finite arguments, positive radius and nonnegative maximum distance",
        ));
    }
    let hit = read_context(lua, |ctx| {
        Ok(ctx
            .physics
            .sphere_cast(origin, direction, radius, max_dist, |entity| {
                filter.accepts(ctx, entity)
            })
            .and_then(|hit| Some((hit, ctx.scene.uuid(hit.entity)?))))
    })?;
    hit.map(|(hit, uuid)| hit_table(lua, hit, EntityHandle(uuid)))
        .transpose()
}

/// `{ entity, distance }` of everything solid around a point.
fn overlap_sphere(
    lua: &Lua,
    (x, y, z, radius, exclude): (f32, f32, f32, f32, Option<AnyUserData>),
) -> mlua::Result<Table> {
    let center = Vec3::new(x, y, z);
    if !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return Err(mlua::Error::runtime(
            "overlap_sphere requires a finite center and a positive radius",
        ));
    }
    let exclude = excluded_uuid(exclude)?;
    let found = read_context(lua, |ctx| {
        let excluded = exclude.and_then(|uuid| ctx.scene.entity_by_uuid(uuid));
        let mut found = ctx.physics.overlap_sphere(center, radius, excluded);
        // A collider outlives its removed entity until the next fixed step.
        found.retain(|overlap| ctx.scene.uuid(overlap.entity).is_some());
        Ok(found)
    })?;
    let result = lua.create_table_with_capacity(found.len(), 0)?;
    for overlap in found {
        let row = lua.create_table_with_capacity(0, 2)?;
        row.set("entity", EntityHandle(overlap.uuid))?;
        row.set("distance", overlap.distance)?;
        result.push(row)?;
    }
    Ok(result)
}

fn excluded_uuid(handle: Option<AnyUserData>) -> mlua::Result<Option<Uuid>> {
    handle
        .map(|handle| handle.borrow::<EntityHandle>().map(|id| id.0))
        .transpose()
}

fn hit_table(lua: &Lua, hit: RayHit, entity: EntityHandle) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    out.set("entity", entity)?;
    out.set("position", vector_table(lua, hit.position)?)?;
    out.set("normal", vector_table(lua, hit.normal)?)?;
    out.set("distance", hit.distance)?;
    Ok(out)
}

fn vector_table(lua: &Lua, value: Vec3) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    out.set("x", value.x)?;
    out.set("y", value.y)?;
    out.set("z", value.z)?;
    Ok(out)
}

fn coordinates(lua: &Lua, value: Option<Vec3>) -> mlua::Result<MultiValue> {
    match value {
        Some(value) => (value.x, value.y, value.z).into_lua_multi(lua),
        None => mlua::Value::Nil.into_lua_multi(lua),
    }
}

fn key(name: &str) -> mlua::Result<Key> {
    Key::from_name(name).ok_or_else(|| mlua::Error::RuntimeError(format!("unknown key {name:?}")))
}

fn no_context() -> mlua::Error {
    mlua::Error::RuntimeError("script context is not available outside a script phase".into())
}

pub(crate) fn read_context<T>(
    lua: &Lua,
    read: impl FnOnce(&ScriptContext) -> mlua::Result<T>,
) -> mlua::Result<T> {
    let ctx = lua
        .try_app_data_ref::<Option<ScriptContext>>()
        .map_err(|_| mlua::Error::RuntimeError("script context is already borrowed".into()))?
        .ok_or_else(no_context)?;
    read(ctx.as_ref().ok_or_else(no_context)?)
}

pub(crate) fn with_context<T>(
    lua: &Lua,
    update: impl FnOnce(&mut ScriptContext) -> mlua::Result<T>,
) -> mlua::Result<T> {
    let mut ctx = lua
        .try_app_data_mut::<Option<ScriptContext>>()
        .map_err(|_| mlua::Error::RuntimeError("script context is already borrowed".into()))?
        .ok_or_else(no_context)?;
    update(ctx.as_mut().ok_or_else(no_context)?)
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use engine_assets::AssetServer;
    use engine_core::logging::LogBuffer;
    use engine_scene::{
        ColliderComponent, PhysicsTeleport, RigidBodyComponent, RigidBodyKind, Tag, Transform,
    };
    use glam::Vec2;
    use tracing_subscriber::prelude::*;

    use super::*;

    fn api_lua(context: ScriptContext) -> mlua::Result<Lua> {
        let lua = Lua::new();
        install_api(&lua)?;
        lua.set_app_data(Some(context));
        Ok(lua)
    }

    #[test]
    fn lua_post_process_patches_sections_atomically_and_can_disable_them() -> Result<()> {
        let mut context = ScriptContext::new(Scene::new());
        let entity = context.scene.spawn()?;
        context.scene.set_camera(entity, Default::default())?;
        context.scene.set_tag(entity, Tag("Camera".into()))?;
        let lua = api_lua(context)?;
        lua.load(
            r#"
            local camera = Scene.find_by_name("Camera")
            assert(camera:post_process() == nil)
            camera:set_post_process({
                bloom = {threshold = 1.5, intensity = 0.125},
                grading = {temperature = -0.5},
                fog = {color = {0.25, 0.5, 0.75}, start = 25},
            })
            camera:set_post_process({bloom = {radius = 3}, fog = {color = {[2] = 0.625}}})
            local value = camera:post_process()
            assert(value.bloom.radius == 3 and value.bloom.threshold == 1.5)
            assert(value.bloom.intensity == 0.125 and value.bloom.knee == 0.5)
            assert(value.grading.temperature == -0.5 and value.grading.saturation == 1)
            assert(value.fog.start == 25 and value.fog.color[2] == 0.625 and value.fog.color[3] == 0.75)
            -- The returned values do not alias the scene.
            value.bloom.intensity = 0
            assert(camera:post_process().bloom.intensity == 0.125)
            local function bad(patch, field)
                local ok, err = pcall(function() camera:set_post_process(patch) end)
                assert(not ok and string.find(tostring(err), field, 1, true))
                assert(camera:post_process().bloom.intensity == 0.125)
            end
            bad({bloom = {intensity = 6}, fog = {density = -1}}, "fog.density")
            bad({bloom = {threshold = math.huge}}, "bloom.threshold")
            bad({grading = {saturation = 0 / 0}}, "grading.saturation")
            bad({grading = {tint = "0.5"}}, "grading.tint")
            bad({fog = {color = {[0] = 1}}}, "fog.color")
            bad({bloom = {unknown = 1}}, "bloom.unknown")
            bad({fog = true}, "post_process.fog")
            bad({unsupported = {}}, "post_process.unsupported")
            camera:set_post_process({fog = false, grading = false})
            local remaining = camera:post_process()
            assert(remaining.fog == nil and remaining.grading == nil and remaining.bloom.radius == 3)
            camera:set_post_process(nil)
            assert(camera:post_process() == nil)
            "#,
        )
        .exec()?;
        Ok(())
    }

    #[test]
    fn lua_reserved_mutations_wait_for_spawn_and_destroy_stays_visible_until_flush() -> Result<()> {
        let lua = api_lua(ScriptContext::new(Scene::new()))?;
        lua.load(
            r#"
            bullet = Scene.spawn_empty("Bullet")
            assert(not bullet:is_valid())
            assert(bullet:get_position() == nil)
            assert(bullet:get_render_position() == nil)
            assert(Scene.find_by_name("Bullet") == nil)
            bullet:set_position(1, 2, 3)
            bullet:translate(2, 0, 0)
            bullet:set_rotation_euler(0, 0.5, 0)
            "#,
        )
        .exec()?;
        with_context(&lua, |ctx| {
            ctx.flush_commands().map_err(mlua::Error::external)
        })?;
        lua.load(
            r#"
            assert(bullet:is_valid())
            assert(Scene.find_by_name("Bullet") == bullet)
            local x, y, z = bullet:get_position()
            assert(x == 3 and y == 2 and z == 3)
            local _, yaw, _ = bullet:get_rotation_euler()
            assert(math.abs(yaw - 0.5) < 0.001)
            bullet:destroy()
            assert(bullet:is_valid())
            assert(Scene.find_by_name("Bullet") == bullet)
            "#,
        )
        .exec()?;
        with_context(&lua, |ctx| {
            ctx.flush_commands().map_err(mlua::Error::external)
        })?;
        lua.load(
            r#"
            assert(not bullet:is_valid())
            assert(Scene.find_by_name("Bullet") == nil)
            assert(select('#', bullet:get_position()) == 1)
            assert(bullet:get_position() == nil)
            assert(bullet:get_world_position() == nil)
            assert(bullet:get_render_position() == nil)
            assert(bullet:get_rotation_euler() == nil)
            "#,
        )
        .exec()?;
        Ok(())
    }

    #[test]
    fn print_writes_a_line_of_the_log() -> Result<()> {
        let lua = api_lua(ScriptContext::new(Scene::new()))?;
        let logs = LogBuffer::new(4);
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || {
            lua.load(r#"print("at", 1.5, nil, true) print()"#).exec()
        })?;
        let messages = logs.snapshot();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0].level, tracing::Level::INFO);
        assert!(
            messages[0].message.contains("at\t1.5\tnil\ttrue"),
            "{messages:?}"
        );
        Ok(())
    }

    #[test]
    fn stale_entity_warns_once_and_does_not_interrupt_lua() -> Result<()> {
        let mut context = ScriptContext::new(Scene::new());
        let owner = context.scene.spawn()?;
        context.current_script = context.scene.uuid(owner);
        let lua = api_lua(context)?;
        lua.globals().set("stale", EntityHandle(Uuid::new_v4()))?;
        let logs = LogBuffer::new(16);
        let subscriber = tracing_subscriber::registry().with(logs.clone());
        tracing::subscriber::with_default(subscriber, || {
            lua.load(
                r#"
                assert(not stale:is_valid())
                stale:set_position(1, 2, 3)
                stale:set_position(math.huge, 2, 3)
                stale:destroy()
                stale:apply_impulse(5, 2, 1)
                after_noop = true
                "#,
            )
            .exec()
        })?;
        assert!(lua.globals().get::<bool>("after_noop")?);
        assert_eq!(
            logs.snapshot()
                .iter()
                .filter(|entry| {
                    entry.level == tracing::Level::WARN
                        && entry.message.contains("ignored mutation on stale entity")
                })
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn input_names_validate_and_return_latched_edges_and_mouse_motion() -> Result<()> {
        let mut context = ScriptContext::new(Scene::new());
        context.input.press(Key::W);
        context.input.press(Key::Space);
        context.input.release(Key::Space);
        context.input.add_mouse_delta(Vec2::new(7.0, -4.0));
        let lua = api_lua(context)?;
        lua.load(
            r#"
            assert(Input.is_key_down("w") and Input.is_key_just_pressed("W"))
            assert(not Input.is_key_down("Space") and Input.is_key_just_pressed("Space"))
            local dx, dy = Input.get_mouse_delta()
            assert(dx == 7 and dy == -4)
            "#,
        )
        .exec()?;
        let error = lua.load(r#"Input.is_key_down("unknown_key")"#).exec();
        assert!(error.is_err_and(|error| error.to_string().contains("unknown key")));
        with_context(&lua, |ctx| {
            ctx.input.end_frame();
            Ok(())
        })?;
        lua.load(
            r#"
            assert(Input.is_key_down("W") and not Input.is_key_just_pressed("W"))
            local dx, dy = Input.get_mouse_delta()
            assert(dx == 0 and dy == 0)
            "#,
        )
        .exec()?;
        Ok(())
    }

    #[test]
    fn first_fixed_step_applies_velocity_then_impulse_to_a_new_backend_body() -> Result<()> {
        let assets = AssetServer::new()?;
        let mut context = ScriptContext::new(Scene::new());
        let entity = context.scene.spawn()?;
        context.scene.set_tag(entity, Tag("Mover".into()))?;
        context.scene.set_rigid_body(
            entity,
            RigidBodyComponent {
                mass: 2.0,
                ..RigidBodyComponent::default()
            },
        )?;
        context
            .scene
            .set_collider(entity, ColliderComponent::default())?;

        let lua = api_lua(context)?;
        lua.load(
            r#"
            local mover = Scene.find_by_name("Mover")
            mover:set_linear_velocity(2, 0, 0)
            mover:apply_impulse(8, 0, 0)
            assert(mover:get_position() == 0)
            "#,
        )
        .exec()?;
        let mut context = lua
            .remove_app_data::<Option<ScriptContext>>()
            .flatten()
            .ok_or_else(no_context)?;
        context.flush_commands()?;
        context.physics.sync_in(&mut context.scene, &assets)?;
        context.apply_physics_commands();
        context.physics.step();
        context.physics.sync_out(&mut context.scene);
        let position = context
            .scene
            .component::<Transform>(entity)
            .ok_or(SceneError::NoSuchEntity(entity))?
            .position;
        let expected = (2.0 + 8.0 / 2.0) * engine_physics::FIXED_DT;
        assert!(
            (position.x - expected).abs() < 0.001,
            "x={}, expected {expected}",
            position.x
        );
        Ok(())
    }

    #[test]
    fn fixed_hook_kinematics_use_targets_but_other_lua_pose_edits_teleport() -> Result<()> {
        let mut context = ScriptContext::new(Scene::new());
        let entity = context.scene.spawn()?;
        context.scene.set_tag(entity, Tag("Platform".into()))?;
        context.scene.set_rigid_body(
            entity,
            RigidBodyComponent {
                kind: RigidBodyKind::KinematicPositionBased,
                ..RigidBodyComponent::default()
            },
        )?;
        context.fixed_hook = true;
        let lua = api_lua(context)?;
        lua.load(r#"Scene.find_by_name("Platform"):set_position(1, 2, 3)"#)
            .exec()?;
        with_context(&lua, |ctx| {
            assert!(
                !ctx.scene
                    .component::<PhysicsTeleport>(entity)
                    .is_some_and(|flag| flag.0)
            );
            ctx.fixed_hook = false;
            Ok(())
        })?;
        lua.load(r#"Scene.find_by_name("Platform"):translate(1, 0, 0)"#)
            .exec()?;
        read_context(&lua, |ctx| {
            assert!(
                ctx.scene
                    .component::<PhysicsTeleport>(entity)
                    .is_some_and(|flag| flag.0)
            );
            Ok(())
        })?;
        Ok(())
    }
}
