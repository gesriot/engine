mod audio;
mod interaction;
mod project_play;
#[cfg(test)]
mod resident_tests;
#[cfg(test)]
mod route_tests;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use engine_assets::{AssetError, AssetPath, AssetServer};
use engine_core::{InputState, Key, MAX_FRAME_DELTA};
use engine_gameplay::{Clock, GameplayError};
use engine_physics::{PhysicsError, PhysicsWorld};
use engine_scene::{Scene, SceneError, Uuid};
use engine_scripting::{ScriptContext, ScriptPhase, ScriptRuntime, ScriptingError};

/// Fixed simulation frequency: 60 Hz. The accumulator uses f64, while Rapier's
/// step size and interpolation factor are f32.
const FIXED_SECONDS: f64 = 1.0 / 60.0;
pub const FIXED_DT: f32 = engine_physics::FIXED_DT;

#[derive(Debug, thiserror::Error)]
pub enum SimulationError {
    #[error(transparent)]
    Physics(#[from] PhysicsError),
    #[error(transparent)]
    Scene(#[from] SceneError),
    #[error(transparent)]
    ScriptRuntime(#[from] ScriptingError),
    #[error(transparent)]
    Gameplay(#[from] GameplayError),
    #[error(transparent)]
    AssetPath(#[from] AssetError),
    #[error("this game operation needs a project")]
    ProjectRequired,
    #[error("invalid relative scene path under the asset root: {0}")]
    BadScenePath(String),
    #[error("cannot access scene path {path}")]
    SceneAccess {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("spawn point {spawn:?} is missing or ambiguous in {scene}")]
    SpawnPoint { scene: AssetPath, spawn: String },
    #[error("invalid saved game: {0}")]
    InvalidSnapshot(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimulationTimings {
    pub hierarchy: Duration,
    pub physics: Duration,
    pub luau: Duration,
}

pub struct Simulation {
    // The context is absent only during a synchronous Lua phase. Moving it
    // into and back out of Lua keeps existing allocations and avoids a scope
    // (or new API closures) for each hook.
    context: Option<ScriptContext>,
    scripts: Option<ScriptRuntime>,
    accumulator: f64,
    timings: SimulationTimings,
    project: Option<project_play::ProjectPlay>,
    audio_output: Option<audio::AudioOutput>,
    equipment_visuals: crate::EquipmentVisuals,
    #[cfg(test)]
    use_fixture_clock: bool,
}

enum TickAssets<'a> {
    ReadOnly(&'a AssetServer),
    Project(&'a mut AssetServer),
}

impl TickAssets<'_> {
    fn read(&self) -> &AssetServer {
        match self {
            Self::ReadOnly(assets) => assets,
            Self::Project(assets) => assets,
        }
    }
}

impl Simulation {
    pub fn new(mut scene: Scene) -> Self {
        scene.propagate_transforms();
        Self {
            context: Some(ScriptContext::new(scene)),
            scripts: None,
            accumulator: 0.0,
            timings: SimulationTimings::default(),
            project: None,
            audio_output: None,
            equipment_visuals: crate::EquipmentVisuals::default(),
            #[cfg(test)]
            use_fixture_clock: true,
        }
    }

    fn context(&self) -> &ScriptContext {
        self.context
            .as_ref()
            .expect("the simulation owns its context outside Lua phases")
    }

    fn context_mut(&mut self) -> &mut ScriptContext {
        self.context
            .as_mut()
            .expect("the simulation owns its context outside Lua phases")
    }

    pub fn scene(&self) -> &Scene {
        &self.context().scene
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.context_mut().scene
    }

    pub fn clock(&self) -> &Clock {
        &self.context().game.clock
    }

    /// Pure view of the current clock: render and save share the same time,
    /// without writing the sampled rig back to the scene.
    pub fn day_cycle_sample(&self) -> Option<engine_scene::DayCycleSample> {
        self.scene()
            .active_day_cycle(self.clock().snapshot().seconds)
    }

    pub fn physics(&self) -> &PhysicsWorld {
        &self.context().physics
    }

    pub fn actions(&self) -> &engine_core::ActionMap {
        &self.context().actions
    }

    pub fn capture_player_binding(&mut self, binding: engine_core::ButtonBinding) -> bool {
        self.context_mut().capture_player_binding(binding)
    }

    pub fn interaction_target(&self) -> Option<engine_scripting::InteractionTarget> {
        self.context().interaction
    }

    pub fn timings(&self) -> SimulationTimings {
        self.timings
    }

    pub fn is_script_faulted(&self, uuid: Uuid) -> bool {
        self.scripts
            .as_ref()
            .is_some_and(|scripts| scripts.is_faulted(uuid))
    }

    /// Transfer editor input without cloning its hash tables. The caller gets
    /// the same storage back with per-tick edges and mouse delta cleared.
    pub fn tick_with_input(
        &mut self,
        raw_dt: Duration,
        assets: &AssetServer,
        input: &mut InputState<Key>,
    ) -> Result<(), SimulationError> {
        self.tick_with_assets_and_input(raw_dt, TickAssets::ReadOnly(assets), input)
    }

    fn tick_with_assets_and_input(
        &mut self,
        raw_dt: Duration,
        assets: TickAssets<'_>,
        input: &mut InputState<Key>,
    ) -> Result<(), SimulationError> {
        std::mem::swap(&mut self.context_mut().input, input);
        let result = self.tick_with_assets(raw_dt, assets);
        std::mem::swap(&mut self.context_mut().input, input);
        result
    }

    pub fn tick(&mut self, raw_dt: Duration, assets: &AssetServer) -> Result<(), SimulationError> {
        self.tick_with_assets(raw_dt, TickAssets::ReadOnly(assets))
    }

    #[cfg(test)]
    pub(crate) fn use_real_script_clock(&mut self) {
        self.use_fixture_clock = false;
    }

    /// What a script keeps in `self.state`.
    #[cfg(test)]
    pub(crate) fn script_state(&self, uuid: Uuid) -> Option<engine_gameplay::StateValue> {
        let mut states = self
            .scripts
            .as_ref()?
            .capture_script_states(self.scene())
            .ok()?;
        states.remove(&uuid).map(|state| state.state)
    }

    fn tick_with_assets(
        &mut self,
        raw_dt: Duration,
        assets: TickAssets<'_>,
    ) -> Result<(), SimulationError> {
        #[cfg(test)]
        if self.use_fixture_clock {
            return engine_scripting::with_fixture_script_clock(|| self.tick_frame(raw_dt, assets));
        }
        self.tick_frame(raw_dt, assets)
    }

    fn tick_frame(
        &mut self,
        raw_dt: Duration,
        mut assets: TickAssets<'_>,
    ) -> Result<(), SimulationError> {
        self.timings = SimulationTimings::default();
        if let TickAssets::Project(assets) = &assets {
            self.context_mut().enable_prefabs(assets);
        }
        {
            let context = self.context_mut();
            context.refresh_terrain_assets(assets.read());
            let dialogue = &mut context.dialogue;
            dialogue.set_assets(assets.read().root());
            dialogue.begin_frame();
        }
        let result = self
            .tick_active(raw_dt.min(MAX_FRAME_DELTA), &mut assets)
            .and_then(|()| {
                if self.context().dialogue.needs_boundary() {
                    self.run_phase(ScriptPhase::Dialogue, &mut assets)?;
                    let context = self.context_mut();
                    if context.dialogue.active().is_some_and(|active| {
                        context.scene.entity_by_uuid(active.speaker).is_none()
                    }) {
                        context.dialogue.leave_scene();
                    }
                }
                if self.context().game.pending_equipment_changes() {
                    self.run_phase(ScriptPhase::EquipmentChanges, &mut assets)?;
                }
                if self.context().pending_messages() {
                    self.run_phase(ScriptPhase::Messages, &mut assets)?;
                }
                if self.context_mut().game.clock.take_advanced() {
                    self.select_resident_schedules(true);
                    self.dispatch_arrivals(&mut assets)?;
                    let alpha = self.alpha();
                    let scene = self.scene_mut();
                    scene.propagate_transforms();
                    scene.update_render_transforms(alpha);
                }
                Ok(())
            });
        if result.is_ok() {
            // Late scripts and UI can switch clips or move an attachment owner.
            // Sample changed players only, without advancing their clock again.
            let start = Instant::now();
            self.scene_mut()
                .update_animation_poses(assets.read(), 0.0, true);
            if let TickAssets::Project(assets) = &mut assets {
                self.refresh_equipment_visuals(assets);
            }
            self.scene_mut().apply_bone_attachments();
            self.timings.hierarchy += start.elapsed();
            self.sync_audio();
        }
        self.context_mut().input.end_frame();
        result
    }

    fn tick_active(
        &mut self,
        dt: Duration,
        assets: &mut TickAssets<'_>,
    ) -> Result<(), SimulationError> {
        if self.scripts.is_none() && self.scene().has_scripts() {
            let start = Instant::now();
            self.scripts = Some(ScriptRuntime::new(assets.read().root())?);
            self.timings.luau += start.elapsed();
        }
        // Resolve newly authored players before on_start can request a clip.
        self.scene_mut()
            .update_animation_poses(assets.read(), 0.0, true);
        let context = self.context_mut();
        if !context.navigation.has_entered() {
            context.navigation.enter(&context.scene, assets.read());
        }
        context
            .residents
            .refresh(&context.scene, assets.read().root());
        self.run_phase(ScriptPhase::Begin, assets)?;
        if self.presentation().paused || self.presentation().quit {
            return self.tick_ui(assets);
        }
        if let Some(spawn) = self
            .project
            .as_mut()
            .and_then(|project| project.pending_spawn.take())
        {
            self.run_phase(ScriptPhase::SceneEnter(spawn), assets)?;
        }
        if self.presentation().paused || self.presentation().quit {
            return self.tick_ui(assets);
        }
        self.select_resident_schedules(false);
        self.dispatch_arrivals(assets)?;
        if !self.physics().has_synchronized() {
            // Casts (including the first late camera update) need authored
            // colliders even when this frame is shorter than one fixed step.
            let start = Instant::now();
            let context = self.context_mut();
            context.physics.sync_in(&mut context.scene, assets.read())?;
            self.timings.physics += start.elapsed();
        }
        self.refresh_interaction();
        if let Some(selected) = self.interaction_target() {
            let context = self.context();
            if context.presentation.mode == engine_scripting::GameUiMode::Game
                && context
                    .actions
                    .action_just_pressed(&context.input, "interact")
                    .unwrap_or(false)
            {
                self.run_phase(ScriptPhase::Interact(selected), assets)?;
            }
        }
        if !self.presentation().paused && !self.presentation().quit {
            self.run_phase(ScriptPhase::Update(dt.as_secs_f32()), assets)?;
        }
        if self.presentation().paused || self.presentation().quit {
            return self.tick_ui(assets);
        }

        self.accumulator += dt.as_secs_f64();
        while self.accumulator + f64::EPSILON >= FIXED_SECONDS
            && !self.presentation().paused
            && !self.presentation().quit
        {
            let start = Instant::now();
            self.scene_mut().snapshot_physics_transforms();
            self.timings.physics += start.elapsed();
            self.context_mut().game.clock.tick(FIXED_SECONDS);
            self.run_phase(ScriptPhase::Fixed(FIXED_DT), assets)?;
            self.select_resident_schedules(false);
            let start = Instant::now();
            let context = self.context_mut();
            context.physics.sync_in(&mut context.scene, assets.read())?;
            context.apply_physics_commands();
            let speaker = context.dialogue.active().map(|active| active.speaker);
            context.navigation.tick(FIXED_DT);
            context.residents.steer(
                &mut context.scene,
                &mut context.physics,
                &mut context.navigation,
                speaker,
                FIXED_DT,
            );
            context.physics.step();
            context.physics.sync_out(&mut context.scene);
            self.timings.physics += start.elapsed();
            self.accumulator = (self.accumulator - FIXED_SECONDS).max(0.0);
            self.dispatch_arrivals(assets)?;
            if !self.physics().events().is_empty() {
                self.run_phase(ScriptPhase::Collisions, assets)?;
            }
        }
        if self.presentation().paused {
            // A fixed/collision hook may pause in a frame with several queued
            // steps. Freeze the remainder, not a backlog to advance on Resume.
            self.accumulator %= FIXED_SECONDS;
        }
        let alpha = self.alpha();
        let start = Instant::now();
        let advance = if self.presentation().paused || self.presentation().quit {
            0.0
        } else {
            dt.as_secs_f32()
        };
        let scene = self.scene_mut();
        scene.propagate_transforms();
        scene.update_render_transforms(alpha);
        scene.update_animation_poses(assets.read(), advance, true);
        scene.apply_bone_attachments();
        scene.update_particles(advance);
        self.timings.hierarchy += start.elapsed();
        if self.scene().has_animation_events() {
            self.run_phase(ScriptPhase::AnimationEvents, assets)?;
        }
        if !self.presentation().paused && !self.presentation().quit {
            self.run_phase(ScriptPhase::LateUpdate(dt.as_secs_f32()), assets)?;
        }
        self.refresh_interaction();
        self.tick_ui(assets)
    }

    fn refresh_equipment_visuals(&mut self, assets: &mut AssetServer) {
        let context = self
            .context
            .as_mut()
            .expect("the simulation owns the phase context");
        self.equipment_visuals.refresh(
            &mut context.scene,
            assets,
            &context.game.items,
            Some(&context.game.equipment),
        );
    }

    fn select_resident_schedules(&mut self, already_advanced: bool) {
        let context = self.context_mut();
        let time = context.game.clock.time();
        let advanced = context.game.clock.take_advanced() || already_advanced;
        context.residents.select_schedules(
            &mut context.scene,
            &mut context.physics,
            time.hour,
            time.minute,
            advanced,
        );
    }

    fn dispatch_arrivals(&mut self, assets: &mut TickAssets<'_>) -> Result<(), SimulationError> {
        if self.context().residents.pending_arrivals() {
            self.run_phase(ScriptPhase::Arrivals, assets)?;
        }
        Ok(())
    }

    pub fn resident(&self, uuid: Uuid) -> Option<engine_scripting::ResidentView<'_>> {
        self.context().residents.view(uuid)
    }

    fn tick_ui(&mut self, assets: &mut TickAssets<'_>) -> Result<(), SimulationError> {
        let has_ui = self.scripts.as_ref().is_some_and(ScriptRuntime::has_ui);
        self.context_mut().presentation.has_ui = has_ui;
        let result = if has_ui {
            self.run_phase(ScriptPhase::Ui, assets)
        } else {
            self.context_mut().presentation.clear_ui();
            Ok(())
        };
        self.context_mut().presentation.focus_lost = false;
        result
    }

    pub fn presentation(&self) -> &engine_scripting::GamePresentation {
        &self.context().presentation
    }

    pub fn presentation_mut(&mut self) -> &mut engine_scripting::GamePresentation {
        &mut self.context_mut().presentation
    }

    fn refresh_interaction(&mut self) {
        let Some(actor) = self.scene().first_interactor() else {
            self.context_mut().interaction = None;
            return;
        };
        let start = Instant::now();
        let camera = if actor.2.use_camera {
            self.preferred_camera()
        } else {
            None
        };
        let context = self.context_mut();
        context.interaction =
            interaction::choose_target(&context.scene, &context.physics, camera, actor);
        self.timings.physics += start.elapsed();
    }

    fn run_phase(
        &mut self,
        phase: ScriptPhase,
        assets: &mut TickAssets<'_>,
    ) -> Result<(), SimulationError> {
        if let Some(scripts) = &mut self.scripts {
            let start = Instant::now();
            let context = self
                .context
                .take()
                .expect("Lua phases are synchronous and not nested");
            self.context = Some(scripts.run_phase(context, phase));
            let result = match assets {
                TickAssets::ReadOnly(_) => self.context_mut().flush_commands(),
                TickAssets::Project(assets) => self.context_mut().flush_project_commands(assets),
            };
            self.timings.luau += start.elapsed();
            result?;
        }
        Ok(())
    }

    pub fn tick_paused(&mut self) {
        self.freeze_audio();
        // No script or fixed step; preserve the accumulator and frozen poses.
        self.timings = SimulationTimings::default();
        let start = Instant::now();
        self.scene_mut().prepare_paused_physics();
        self.scene_mut().apply_bone_attachments();
        self.timings.hierarchy = start.elapsed();
    }

    fn alpha(&self) -> f32 {
        (self.accumulator / FIXED_SECONDS).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use engine_scene::{
        ColliderComponent, ColliderShape, RenderGlobalTransform, RigidBodyComponent, RigidBodyKind,
        Transform,
    };
    use glam::Vec3;

    use super::*;

    #[test]
    fn checked_in_demo_runs_platform_and_player_scripts() -> anyhow::Result<()> {
        use anyhow::Context;
        use engine_scene::{ComponentRegistry, DeserializeContext, SceneFile, Uuid};
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let mut assets = AssetServer::with_root(&root)?;
        let scene = SceneFile::read(&root.join("scenes/physics_demo.ron"))?.into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )?;
        let platform_id = Uuid::from_u128(2);
        let player_id = Uuid::from_u128(9);
        let platform = scene.entity_by_uuid(platform_id).context("demo platform")?;
        let player = scene.entity_by_uuid(player_id).context("demo player")?;
        let cube = scene
            .entity_by_uuid(Uuid::from_u128(4))
            .context("demo falling cube")?;
        let position = |scene: &Scene, entity| {
            scene
                .component::<Transform>(entity)
                .map(|transform| transform.position)
                .context("demo entity's transform")
        };
        let initial_y = position(&scene, cube)?.y;
        let initial_platform_z = position(&scene, platform)?.z;
        let mut simulation = Simulation::new(scene);
        let step = Duration::from_nanos(16_666_667);
        for _ in 0..60 {
            simulation.tick(step, &assets)?;
        }
        assert_eq!(simulation.physics().collider_count(), 8);
        assert!(position(simulation.scene(), cube)?.y < initial_y);
        assert!(position(simulation.scene(), platform)?.z > initial_platform_z + 0.5);

        let grounded = position(simulation.scene(), player)?;
        assert!((grounded.y - 0.9).abs() < 0.03);
        let mut input = InputState::default();
        input.press(Key::W);
        input.press(Key::Space);
        for _ in 0..10 {
            simulation.tick_with_input(step, &assets, &mut input)?;
        }
        let airborne = position(simulation.scene(), player)?;
        assert!(
            airborne.y > grounded.y + 0.2,
            "grounded jump: {grounded} -> {airborne}"
        );
        assert!(
            airborne.z < grounded.z - 0.1,
            "W moves player forward: {grounded} -> {airborne}"
        );
        assert!(!simulation.is_script_faulted(platform_id));
        assert!(!simulation.is_script_faulted(player_id));
        Ok(())
    }

    #[test]
    fn clock_advances_only_on_active_fixed_steps() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mut sim = Simulation::new(Scene::new());
        let starting = sim.clock().snapshot();
        let half_step = Duration::from_nanos(8_333_334);
        sim.tick(half_step, &assets)?;
        assert_eq!(sim.clock().snapshot(), starting);
        sim.tick_paused();
        assert_eq!(sim.clock().snapshot(), starting, "editor Pause");
        sim.tick(half_step, &assets)?;
        let once = sim.clock().snapshot();
        assert_eq!(once.seconds, starting.seconds + 0.5);
        sim.presentation_mut().paused = true;
        sim.tick(Duration::from_secs(2), &assets)?;
        assert_eq!(sim.clock().snapshot(), once, "game pause");
        sim.presentation_mut().paused = false;
        sim.tick(Duration::from_millis(100), &assets)?;
        assert_eq!(sim.clock().snapshot().seconds, once.seconds + 3.0);
        Ok(())
    }

    #[test]
    fn long_frame_is_clamped_to_six_fixed_steps() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let body = scene.spawn()?;
        scene.set_rigid_body(
            body,
            RigidBodyComponent {
                kind: RigidBodyKind::Dynamic,
                ..Default::default()
            },
        )?;
        scene.set_collider(
            body,
            ColliderComponent {
                shape: ColliderShape::Ball { radius: 0.5 },
                ..Default::default()
            },
        )?;
        let mut long = Simulation::new(scene.clone_scene(&engine_scene::ComponentRegistry::new())?);
        let mut expected = Simulation::new(scene);
        long.tick(Duration::from_secs(3), &assets)?;
        for _ in 0..6 {
            expected.tick(Duration::from_secs_f64(FIXED_SECONDS), &assets)?;
        }
        let y = |sim: &Simulation| -> f32 {
            let root = sim.scene().roots()[0];
            sim.scene()
                .component::<Transform>(root)
                .expect("a spawned fixture root has a Transform")
                .position
                .y
        };
        assert!(y(&long) < -0.01);
        assert!((y(&long) - y(&expected)).abs() < 1e-5);
        assert!(long.alpha() < 1e-5);
        Ok(())
    }

    #[test]
    fn paused_tick_preserves_other_render_poses_and_updates_edited_branch() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let falling = scene.spawn()?;
        scene.set_rigid_body(
            falling,
            RigidBodyComponent {
                kind: RigidBodyKind::Dynamic,
                ..Default::default()
            },
        )?;
        scene.set_collider(
            falling,
            ColliderComponent {
                shape: ColliderShape::Ball { radius: 0.5 },
                ..Default::default()
            },
        )?;
        let edited = scene.spawn()?;
        scene.set_rigid_body(
            edited,
            RigidBodyComponent {
                kind: RigidBodyKind::KinematicPositionBased,
                ..Default::default()
            },
        )?;
        let mut sim = Simulation::new(scene);
        sim.tick(Duration::from_secs_f64(FIXED_SECONDS * 1.5), &assets)?;
        let render_pos = |sim: &Simulation, entity| {
            sim.scene()
                .component::<RenderGlobalTransform>(entity)
                .expect("fixture body always has a render pose")
                .0
                .w_axis
                .truncate()
        };
        let frozen = render_pos(&sim, falling);
        assert!(frozen.y < 0.0);
        let expected_alpha = sim.alpha();
        sim.scene_mut().set_transform(
            edited,
            Transform {
                position: Vec3::X * 5.0,
                ..Default::default()
            },
        )?;
        sim.scene_mut().mark_physics_teleport(edited)?;
        sim.tick_paused();
        assert_eq!(frozen, render_pos(&sim, falling));
        assert_eq!(expected_alpha, sim.alpha());
        assert_eq!(render_pos(&sim, edited), Vec3::X * 5.0);
        assert_eq!(sim.timings().physics, Duration::ZERO);
        assert_eq!(sim.timings().luau, Duration::ZERO);
        Ok(())
    }
}
