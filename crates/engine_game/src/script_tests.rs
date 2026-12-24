//! Headless integration tests for the Luau/scene/physics frame boundary.

use std::{
    fs,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use engine_assets::AssetServer;
use engine_core::{
    InputState, Key,
    logging::{LogBuffer, LogEntry},
};
use engine_scene::{
    ColliderComponent, ColliderShape, Entity, GlobalTransform, RenderGlobalTransform,
    RigidBodyComponent, RigidBodyKind, Scene, ScriptComponent, Tag, Transform, TransformDirty,
    Uuid,
};
use glam::{Quat, Vec2, Vec3};
use tempfile::TempDir;
use tracing::Level;
use tracing_subscriber::prelude::*;

use crate::Simulation;

fn demo_project() -> Result<engine_project::Project> {
    Ok(engine_project::Project::open(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
    )?)
}

const FRAME: Duration = Duration::from_millis(10);
const FIXED_FRAME: Duration = Duration::from_nanos(16_666_667);

struct Fixture {
    directory: TempDir,
    assets: AssetServer,
}

impl Fixture {
    fn new() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        fs::create_dir(directory.path().join("scripts"))?;
        let assets = AssetServer::with_root(directory.path())?;
        Ok(Self { directory, assets })
    }

    fn write(&self, relative: &str, source: &str) -> Result<()> {
        fs::write(self.directory.path().join(relative), source)?;
        Ok(())
    }

    fn attach(&self, scene: &mut Scene, entity: Entity, name: &str, source: &str) -> Result<Uuid> {
        let path = format!("scripts/{name}.luau");
        self.write(&path, source)?;
        scene.set_script(entity, ScriptComponent::new(path))?;
        scene.uuid(entity).context("the test entity has a UUID")
    }
}

fn position(sim: &Simulation, entity: Entity) -> Result<Vec3> {
    Ok(sim
        .scene()
        .component::<Transform>(entity)
        .context("the test entity has a Transform")?
        .position)
}

fn render_position(sim: &Simulation, entity: Entity) -> Result<Vec3> {
    Ok(sim
        .scene()
        .component::<RenderGlobalTransform>(entity)
        .context("the test entity has a render transform")?
        .0
        .w_axis
        .truncate())
}

fn constant_velocity_player(fixture: &Fixture, scene: &mut Scene) -> Result<(Entity, Uuid)> {
    let player = scene.spawn()?;
    scene.set_tag(player, Tag("Player".into()))?;
    scene.set_rigid_body(
        player,
        RigidBodyComponent {
            kind: RigidBodyKind::KinematicPositionBased,
            ..Default::default()
        },
    )?;
    let id = fixture.attach(
        scene,
        player,
        "constant_velocity_player",
        r#"
return {
    on_fixed_update = function(self, dt)
        self.entity:translate(3.0 * dt, 0, 0)
    end,
}
"#,
    )?;
    Ok((player, id))
}

#[test]
fn shipped_follow_camera_keeps_its_render_offset_with_uneven_frames() -> Result<()> {
    let source = include_str!("../../../assets/scripts/camera_follow.luau");
    let legacy = source
        .replace("on_late_update", "on_update")
        .replace("get_render_position", "get_world_position");
    let measure = |camera_source| -> Result<f32> {
        let fixture = Fixture::new()?;
        let mut scene = Scene::new();
        let (player, player_id) = constant_velocity_player(&fixture, &mut scene)?;
        let camera = scene.spawn()?;
        let camera_id = fixture.attach(&mut scene, camera, "camera_follow", camera_source)?;
        let mut sim = Simulation::new(scene);
        let expected = Vec3::new(4.4, 5.4, 6.8);
        let mut max_error: f32 = 0.0;
        for us in [7_000, 23_000, 16_700, 33_000, 11_000]
            .into_iter()
            .cycle()
            .take(120)
        {
            sim.tick(Duration::from_micros(us), &fixture.assets)?;
            let error =
                (render_position(&sim, camera)? - render_position(&sim, player)? - expected)
                    .length();
            assert!(
                error.is_finite(),
                "render poses must be finite in every frame"
            );
            max_error = max_error.max(error);
        }
        assert!(!sim.is_script_faulted(player_id));
        assert!(!sim.is_script_faulted(camera_id));
        assert!(render_position(&sim, player)?.x > 6.0);
        Ok(max_error)
    };
    let current_error = measure(source)?;
    let old_error = measure(&legacy)?;
    eprintln!("120 uneven frames, max offset error: {old_error:.9} m -> {current_error:.9} m");
    assert!(
        current_error <= 1e-4,
        "visible camera offset drifted by {current_error} m"
    );
    assert!(
        old_error > 1e-4,
        "fixture must reject the old authoritative follow"
    );
    Ok(())
}

#[test]
fn late_update_applies_to_the_edited_branch_in_the_interpolated_parent_frame() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let (player, player_id) = constant_velocity_player(&fixture, &mut scene)?;
    let edited = scene.spawn()?;
    let descendant = scene.spawn()?;
    let untouched_sibling = scene.spawn()?;
    scene.set_parent(edited, Some(player))?;
    scene.set_parent(descendant, Some(edited))?;
    scene.set_parent(untouched_sibling, Some(player))?;
    scene.set_transform(
        descendant,
        Transform {
            position: Vec3::Y,
            ..Default::default()
        },
    )?;
    let discarded = scene.spawn()?;
    scene.set_tag(discarded, Tag("Discarded".into()))?;
    let edited_id = fixture.attach(
        &mut scene,
        edited,
        "late_pose_edit",
        r#"
return {
    on_late_update = function(self, dt)
        assert(math.abs(dt - 0.025) < 0.000001)
        local player = assert(Scene.find_by_name("Player"))
        local ix = player:get_render_position()
        local wx = player:get_world_position()
        assert(math.abs(ix - 0.025) < 0.000001)
        assert(math.abs(wx - 0.05) < 0.000001)
        self.entity:translate(2, 0, 0)
        local rx = self.entity:get_render_position()
        assert(math.abs(rx - (ix + 2)) < 0.000001)
        local doomed = assert(Scene.find_by_name("Discarded"))
        doomed:translate(12, 0, 0)
        doomed:destroy()
        local spawned = Scene.spawn_empty("Late spawn")
        assert(spawned:get_render_position() == nil)
        spawned:set_position(9, 8, 7)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::from_millis(25), &fixture.assets)?;
    assert!(!sim.is_script_faulted(player_id));
    assert!(!sim.is_script_faulted(edited_id));
    let visible_player = render_position(&sim, player)?;
    assert!(visible_player.abs_diff_eq(Vec3::X * 0.025, 1e-6));
    assert_eq!(render_position(&sim, untouched_sibling)?, visible_player);
    assert_eq!(
        render_position(&sim, edited)?,
        visible_player + Vec3::X * 2.0
    );
    assert_eq!(
        render_position(&sim, descendant)?,
        visible_player + Vec3::X * 2.0 + Vec3::Y
    );
    let world = sim
        .scene()
        .component::<GlobalTransform>(edited)
        .context("edited world transform")?;
    assert!(world.0.w_axis.truncate().abs_diff_eq(Vec3::X * 2.05, 1e-6));
    let spawned = named(sim.scene(), "Late spawn").context("late spawn is flushed")?;
    assert!(named(sim.scene(), "Discarded").is_none());
    assert_eq!(render_position(&sim, spawned)?, Vec3::new(9.0, 8.0, 7.0));
    assert!(
        sim.scene()
            .component::<TransformDirty>(spawned)
            .is_some_and(|dirty| !dirty.0)
    );
    Ok(())
}

fn named(scene: &Scene, name: &str) -> Option<Entity> {
    scene.roots().iter().copied().find(|&entity| {
        scene
            .component::<Tag>(entity)
            .is_some_and(|tag| tag.0 == name)
    })
}

fn capture<T>(run: impl FnOnce() -> Result<T>) -> Result<(T, Vec<LogEntry>)> {
    // Tracing caches whether anyone listens to a log line. With only scoped
    // subscribers, a parallel test could cache "nobody" for a line that this
    // test is about to emit. A permanent global listener rules that out.
    static LISTENER: std::sync::Once = std::sync::Once::new();
    LISTENER.call_once(|| {
        let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
    });
    let logs = LogBuffer::new(64);
    let subscriber = tracing_subscriber::registry().with(logs.clone());
    let output = tracing::subscriber::with_default(subscriber, run)?;
    Ok((output, logs.snapshot()))
}

fn faults(logs: &[LogEntry]) -> Vec<&LogEntry> {
    logs.iter()
        .filter(|log| log.level == Level::ERROR && log.message.contains("Luau script faulted"))
        .collect()
}

#[test]
fn script_start_and_updates_change_local_world_and_render_pose_but_pause_does_not_tick()
-> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        entity,
        "movement",
        r#"
return {
    on_start = function(self)
        self.state.initializations = (self.state.initializations or 0) + 1
        self.state.speed = 5
    end,
    on_update = function(self, dt)
        assert(self.state.initializations == 1)
        self.entity:translate(self.state.speed * dt, 0, 0)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::from_millis(25), &fixture.assets)?;
    assert!(position(&sim, entity)?.abs_diff_eq(Vec3::X * 0.125, 1e-6));
    sim.tick_paused();
    sim.tick_paused();
    assert!(position(&sim, entity)?.abs_diff_eq(Vec3::X * 0.125, 1e-6));
    sim.tick(Duration::from_millis(25), &fixture.assets)?;
    assert!(!sim.is_script_faulted(id));
    assert!(position(&sim, entity)?.abs_diff_eq(Vec3::X * 0.25, 1e-6));
    let global = sim
        .scene()
        .component::<GlobalTransform>(entity)
        .context("fixture has a global transform")?;
    let render = sim
        .scene()
        .component::<RenderGlobalTransform>(entity)
        .context("fixture has a render transform")?;
    assert!(global.0.w_axis.truncate().abs_diff_eq(Vec3::X * 0.25, 1e-6));
    assert_eq!(global.0, render.0);
    Ok(())
}

#[test]
fn script_reads_current_parent_world_motion_before_transform_propagation() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let parent = scene.spawn()?;
    let child = scene.spawn()?;
    scene.set_tag(parent, Tag("Ancestor".into()))?;
    scene.set_transform(
        parent,
        Transform {
            position: Vec3::X * 2.0,
            rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            scale: Vec3::splat(2.0),
        },
    )?;
    scene.set_transform(
        child,
        Transform {
            position: Vec3::X,
            ..Default::default()
        },
    )?;
    scene.set_parent(child, Some(parent))?;
    let id = fixture.attach(
        &mut scene,
        child,
        "fresh_world_transform",
        r#"
return {
    on_update = function(self, dt)
        local parent = assert(Scene.find_by_name("Ancestor"))
        local x, y, z = self.entity:get_position()
        assert(x == 1 and y == 0 and z == 0)
        local before_x, before_y = self.entity:get_world_position()
        assert(math.abs(before_x - 2) < 0.001 and math.abs(before_y - 2) < 0.001)
        parent:set_position(6, 0, 0)
        local after_x, after_y, after_z = self.entity:get_world_position()
        assert(math.abs(after_x - 6) < 0.001 and math.abs(after_y - 2) < 0.001)
        assert(math.abs(after_z) < 0.001)
        self.entity:set_position(1, 0, after_x)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(FRAME, &fixture.assets)?;
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, parent)?, Vec3::X * 6.0);
    assert!(position(&sim, child)?.abs_diff_eq(Vec3::new(1.0, 0.0, 6.0), 1e-5));
    Ok(())
}

#[test]
fn script_stale_handle_is_nil_for_reads_and_mutators_warn_once_without_faulting() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let target = scene.spawn()?;
    scene.set_tag(target, Tag("Target".into()))?;
    let mover = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        mover,
        "dead_handle",
        r#"
return {
    on_start = function(self)
        self.state.target = assert(Scene.find_by_name("Target"))
    end,
    on_update = function(self, dt)
        local target = self.state.target
        if target:is_valid() then return end
        assert(target:get_position() == nil)
        assert(target:get_world_position() == nil)
        assert(target:get_rotation_euler() == nil)
        target:set_position(0, 0, 0)
        target:translate(900, 0, 0)
        target:destroy()
        self.entity:translate(1, 0, 0)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let (replacement, logs) = capture(|| {
        sim.tick(FRAME, &fixture.assets)?;
        sim.scene_mut().despawn_recursive(target)?;
        let replacement = sim.scene_mut().spawn()?;
        sim.scene_mut().set_transform(
            replacement,
            Transform {
                position: Vec3::new(7.0, 8.0, 9.0),
                ..Default::default()
            },
        )?;
        for _ in 0..3 {
            sim.tick(FRAME, &fixture.assets)?;
        }
        Ok(replacement)
    })?;
    let script_id = id.to_string();
    let warnings: Vec<_> = logs
        .iter()
        .filter(|log| {
            log.level == Level::WARN
                && log.message.contains("stale entity")
                && log.message.contains(&script_id)
        })
        .collect();
    assert_eq!(
        warnings.len(),
        1,
        "one WARN per script despite repeated stale mutations: {logs:?}"
    );
    assert!(faults(&logs).is_empty());
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, mover)?, Vec3::X * 3.0);
    assert_eq!(
        position(&sim, replacement)?,
        Vec3::new(7.0, 8.0, 9.0),
        "retired handle must not address any replacement ECS entity"
    );
    Ok(())
}

#[test]
fn script_deferred_spawn_is_unreadable_until_flush_and_writes_are_ordered() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let spawner = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        spawner,
        "spawn",
        r#"
return {
    on_update = function(self, dt)
        local pending = self.state.pending
        if pending then
            assert(pending:is_valid())
            assert(Scene.find_by_name("Bullet") ~= nil)
            local x, y, z = pending:get_position()
            assert(x == 1 and y == 2 and z == 3)
            self.entity:set_position(1, 0, 0)
            return
        end

        local shot = Scene.spawn_empty("Bullet")
        self.state.pending = shot
        shot:set_position(2, 2, 3)
        shot:translate(-1, 0, 0)
        assert(not shot:is_valid())
        assert(Scene.find_by_name("Bullet") == nil)
        assert(shot:get_position() == nil)
        assert(shot:get_world_position() == nil)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    assert!(named(sim.scene(), "Bullet").is_none());
    sim.tick(FRAME, &fixture.assets)?;
    let bullet =
        named(sim.scene(), "Bullet").context("the update command flush created the Bullet")?;
    assert_eq!(position(&sim, bullet)?, Vec3::new(1.0, 2.0, 3.0));
    sim.tick(FRAME, &fixture.assets)?;
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, spawner)?, Vec3::X);
    assert_eq!(named(sim.scene(), "Bullet"), Some(bullet));
    Ok(())
}

#[test]
fn script_teleports_existing_rapier_body_and_destroy_removes_its_handles() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let player = scene.spawn()?;
    scene.set_rigid_body(player, RigidBodyComponent::default())?;
    scene.set_collider(
        player,
        ColliderComponent {
            shape: ColliderShape::Ball { radius: 0.5 },
            ..Default::default()
        },
    )?;
    scene.set_transform(
        player,
        Transform {
            position: Vec3::Y * 1.5,
            ..Default::default()
        },
    )?;
    let id = fixture.attach(
        &mut scene,
        player,
        "rapier_actor",
        r#"
return {
    on_start = function(self) self.state.ticks = 0 end,
    on_update = function(self, dt)
        self.state.ticks += 1
        if self.state.ticks == 2 then
            local hit = assert(Scene.raycast(0, 9, 0, 0, -1, 0, 20))
            assert(hit.entity:is_valid() and hit.distance > 6 and hit.distance < 8)
            self.entity:set_position(8, 3, 2)
        elseif self.state.ticks == 3 then
            assert(Scene.raycast(0, 9, 0, 0, -1, 0, 20) == nil)
            local hit = assert(Scene.raycast(8, 9, 2, 0, -1, 0, 20))
            assert(hit.entity:is_valid() and hit.distance > 5 and hit.distance < 6)
            self.entity:destroy()
            assert(self.entity:is_valid(), "destroy is deferred to flush")
        end
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let old_ray = Vec3::new(0.0, 9.0, 0.0);
    let new_ray = Vec3::new(8.0, 9.0, 2.0);

    sim.tick(FIXED_FRAME, &fixture.assets)?;
    assert_eq!(
        (sim.physics().body_count(), sim.physics().collider_count()),
        (1, 1)
    );
    assert_eq!(
        sim.physics()
            .raycast(old_ray, Vec3::NEG_Y, 20.0)
            .map(|hit| hit.entity),
        Some(player)
    );

    sim.tick(FIXED_FRAME, &fixture.assets)?;
    assert!(!sim.is_script_faulted(id));
    assert!(sim.physics().raycast(old_ray, Vec3::NEG_Y, 20.0).is_none());
    assert_eq!(
        sim.physics()
            .raycast(new_ray, Vec3::NEG_Y, 20.0)
            .map(|hit| hit.entity),
        Some(player)
    );
    let current = position(&sim, player)?;
    assert_eq!((current.x, current.z), (8.0, 2.0));
    let render_x = sim
        .scene()
        .component::<RenderGlobalTransform>(player)
        .context("teleported player has a render pose")?
        .0
        .w_axis
        .x;
    assert!(
        render_x > 7.99,
        "teleport must snap render history rather than interpolate from x=0"
    );

    sim.tick(FIXED_FRAME, &fixture.assets)?;
    assert!(
        sim.scene().entity_by_uuid(id).is_none(),
        "Lua destroy must flush before Sync IN"
    );
    assert_eq!(
        (sim.physics().body_count(), sim.physics().collider_count()),
        (0, 0)
    );
    assert!(sim.physics().raycast(new_ray, Vec3::NEG_Y, 20.0).is_none());
    Ok(())
}

#[test]
fn script_overlap_lists_solid_entities_and_a_ray_can_leave_one_out() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let mut solid = |name: &str, x: f32| -> Result<Entity> {
        let entity = scene.spawn()?;
        scene.set_tag(entity, Tag(name.into()))?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X * x,
                ..Default::default()
            },
        )?;
        scene.set_collider(entity, ColliderComponent::default())?;
        Ok(entity)
    };
    let hero = solid("Hero", 0.0)?;
    solid("Near", 2.0)?;
    solid("Far", 4.0)?;
    let uuid = fixture.attach(
        &mut scene,
        hero,
        "hero",
        r#"
        local frame = 0
        return { on_update = function(self)
            frame += 1
            local near = Scene.find_by_name("Near")
            local function names(...)
                local found = {}
                for _, hit in ipairs(Scene.overlap_sphere(...)) do
                    table.insert(found, string.format("%.2f", hit.distance))
                    assert(hit.entity:is_valid())
                end
                return table.concat(found, " ")
            end
            if frame == 1 then
                assert(names(0, 0, 0, 5) == "0.00 1.50 3.50", names(0, 0, 0, 5))
                assert(names(0, 0, 0, 2, self.entity) == "1.50")
                assert(names(0, 9, 0, 2) == "")
                assert(not pcall(Scene.overlap_sphere, 0, 0, 0, -1))
                assert(Scene.raycast(0, 0, 0, 1, 0, 0, 9).entity == self.entity)
                assert(Scene.raycast(0, 0, 0, 1, 0, 0, 9, self.entity).entity == near)
                near:destroy()
            elseif frame == 2 then
                -- No fixed step has run: the collider is there, its owner is not.
                assert(names(0, 0, 0, 5, self.entity) == "3.50")
                self.entity:set_position(0, 7, 0)
            end
        end }"#,
    )?;
    let mut sim = Simulation::new(scene);
    for _ in 0..2 {
        sim.tick(Duration::from_millis(1), &fixture.assets)?;
    }
    assert!(!sim.is_script_faulted(uuid));
    assert_eq!(position(&sim, hero)?.y, 7.0, "both frames passed");
    Ok(())
}

#[test]
fn script_casts_can_pass_through_every_character() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let mut solid = |name: &str, x: f32, character: bool| -> Result<Entity> {
        let entity = scene.spawn()?;
        scene.set_tag(entity, Tag(name.into()))?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X * x,
                ..Default::default()
            },
        )?;
        if character {
            scene.set_character_controller(entity, Default::default())?;
        } else {
            scene.set_collider(entity, ColliderComponent::default())?;
        }
        Ok(entity)
    };
    let hero = solid("Hero", 0.0, false)?;
    solid("Walker", 2.0, true)?;
    solid("Wall", 4.0, false)?;
    let uuid = fixture.attach(
        &mut scene,
        hero,
        "hero",
        r#"
        return { on_update = function(self)
            local walker, wall = Scene.find_by_name("Walker"), Scene.find_by_name("Wall")
            local function first(options)
                local hit = Scene.raycast(0, 0, 0, 1, 0, 0, 9, options)
                local swept = Scene.sphere_cast(0, 0, 0, 1, 0, 0, 0.2, 9, options)
                assert(hit.entity == swept.entity)
                return hit.entity
            end
            assert(first() == self.entity and first(self.entity) == walker)
            assert(first({ exclude = self.entity }) == walker)
            assert(first({ characters = false }) == self.entity)
            assert(first({ exclude = self.entity, characters = false }) == wall)
            assert(not pcall(first, { character = false }))
            self.entity:set_position(0, 7, 0)
        end }"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::from_millis(1), &fixture.assets)?;
    assert!(!sim.is_script_faulted(uuid));
    assert_eq!(position(&sim, hero)?.y, 7.0, "the hook passed");
    Ok(())
}

#[test]
fn script_collision_exit_keeps_the_removed_contact_identity_as_a_stale_handle() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let sensor = scene.spawn()?;
    scene.set_collider(
        sensor,
        ColliderComponent {
            shape: ColliderShape::Ball { radius: 1.0 },
            is_sensor: true,
            ..Default::default()
        },
    )?;
    let visitor = scene.spawn()?;
    let visitor_id = scene.uuid(visitor).context("visitor has a UUID")?;
    scene.set_rigid_body(visitor, RigidBodyComponent::default())?;
    scene.set_collider(
        visitor,
        ColliderComponent {
            shape: ColliderShape::Ball { radius: 0.25 },
            ..Default::default()
        },
    )?;
    scene.set_transform(
        visitor,
        Transform {
            position: Vec3::Y * 0.1,
            ..Default::default()
        },
    )?;
    let sensor_id = fixture.attach(
        &mut scene,
        sensor,
        "sensor",
        r#"
return {
    on_update = function(self, dt)
        if self.state.contact and not self.state.removed then
            self.state.contact:destroy()
            self.state.removed = true
        end
    end,
    on_collision_enter = function(self, other)
        assert(other:is_valid())
        self.state.contact = other
        Log.info("fixture-sensor-enter")
    end,
    on_collision_exit = function(self, other)
        assert(other == self.state.contact)
        assert(not other:is_valid() and other:get_position() == nil)
        self.entity:set_position(4, 0, 0)
        Log.info("fixture-sensor-exit")
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let (_, logs) = capture(|| {
        sim.tick(FIXED_FRAME, &fixture.assets)?;
        assert_eq!(
            (sim.physics().body_count(), sim.physics().collider_count()),
            (1, 2)
        );
        for _ in 0..2 {
            sim.tick(FIXED_FRAME, &fixture.assets)?;
        }
        Ok(())
    })?;
    assert!(
        sim.scene().entity_by_uuid(visitor_id).is_none(),
        "the stored collision handle destroys its original entity"
    );
    assert_eq!(
        (sim.physics().body_count(), sim.physics().collider_count()),
        (0, 1)
    );
    assert_eq!(
        position(&sim, sensor)?,
        Vec3::X * 4.0,
        "the surviving sensor must receive the exit"
    );
    assert!(!sim.is_script_faulted(sensor_id), "{logs:?}");
    let callbacks: Vec<_> = logs
        .iter()
        .filter(|entry| entry.level == Level::INFO)
        .filter_map(|entry| {
            ["fixture-sensor-enter", "fixture-sensor-exit"]
                .into_iter()
                .find(|marker| entry.message.contains(marker))
        })
        .collect();
    assert_eq!(callbacks, ["fixture-sensor-enter", "fixture-sensor-exit"]);
    Ok(())
}

#[test]
fn script_fault_logs_once_over_ten_ticks_and_does_not_stop_other_instances() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let broken = scene.spawn()?;
    let other = scene.spawn()?;
    let broken_id = fixture.attach(
        &mut scene,
        broken,
        "faulty",
        r#"
local function explode()
    error("fixture-deliberate-actor-failure")
end
return { on_update = function(self, dt) explode() end }
"#,
    )?;
    let other_id = fixture.attach(
        &mut scene,
        other,
        "resilient",
        r#"
return { on_update = function(self, dt) self.entity:translate(1, 0, 0) end }
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let (_, logs) = capture(|| {
        for _ in 0..10 {
            sim.tick(FRAME, &fixture.assets)?;
        }
        Ok(())
    })?;
    let errors = faults(&logs);
    assert_eq!(
        errors.len(),
        1,
        "repeated ticks must not re-log a fault: {logs:?}"
    );
    assert!(
        errors[0]
            .message
            .contains("fixture-deliberate-actor-failure")
    );
    assert!(
        errors[0].message.contains("stack traceback") && errors[0].message.contains("faulty.luau")
    );
    assert!(sim.is_script_faulted(broken_id));
    assert!(!sim.is_script_faulted(other_id));
    assert_eq!(position(&sim, other)?, Vec3::X * 10.0);
    Ok(())
}

fn wait_for_watcher(
    sim: &mut Simulation,
    assets: &AssetServer,
    what: &str,
    ready: impl Fn(&Simulation) -> Result<bool>,
) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        sim.tick(FRAME, assets)?;
        if ready(sim)? {
            return Ok(());
        }
        if Instant::now() >= until {
            bail!("notify did not report {what} within five seconds");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn script_file_watcher_recovers_fault_and_preserves_instance_state() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        entity,
        "reload_actor",
        r#"
return {
    on_start = function(self)
        self.state.seed = 31
        self.state.payload = { bonus = 7 }
    end,
    on_update = function(self, dt)
        self.entity:set_position(self.state.seed, 0, 0)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(FRAME, &fixture.assets)?;
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, entity)?, Vec3::X * 31.0);

    let (_, logs) = capture(|| {
        fixture.write(
            "scripts/reload_actor.luau",
            "return { on_update = function(",
        )?;
        wait_for_watcher(
            &mut sim,
            &fixture.assets,
            "the malformed script save",
            |sim| Ok(sim.is_script_faulted(id)),
        )?;
        assert_eq!(position(&sim, entity)?, Vec3::X * 31.0);

        fixture.write(
            "scripts/reload_actor.luau",
            r#"
local reload_called = false
return {
    on_start = function(self) error("start must not replay during reload") end,
    on_reload = function(self)
        assert(self.state.seed == 31 and self.state.payload.bonus == 7)
        reload_called = true
    end,
    on_update = function(self, dt)
        assert(reload_called, "on_reload must run before the replacement update")
        self.entity:set_position(self.state.seed + self.state.payload.bonus, 2, 0)
    end,
}
"#,
        )?;
        wait_for_watcher(
            &mut sim,
            &fixture.assets,
            "the repaired script save",
            |sim| {
                Ok(!sim.is_script_faulted(id)
                    && position(sim, entity)? == Vec3::new(38.0, 2.0, 0.0))
            },
        )?;
        Ok(())
    })?;
    let errors = faults(&logs);
    assert_eq!(
        errors.len(),
        1,
        "broken revision should fault once and the repaired revision should not fault: {logs:?}"
    );
    assert!(errors[0].message.contains("reload_actor.luau"));
    Ok(())
}

fn budget_case() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        entity,
        "unbounded",
        r#"
return { on_update = function(self, dt) while true do end end }
"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.use_real_script_clock();
    let (_, logs) = capture(|| {
        sim.tick(FRAME, &fixture.assets)?;
        sim.tick(FRAME, &fixture.assets)?;
        Ok(())
    })?;
    let errors = faults(&logs);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("time budget"), "{logs:?}");
    assert!(sim.is_script_faulted(id));
    Ok(())
}

#[test]
fn script_infinite_loop_is_interrupted_by_the_hook_budget() -> Result<()> {
    // If the VM's interrupt is accidentally disabled the test must still
    // fail promptly rather than blocking the test process on a join.
    let (result_tx, result_rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = result_tx.send(budget_case());
    });
    result_rx
        .recv_timeout(Duration::from_secs(5))
        .context("the VM never returned from an infinite hook")?
}

#[test]
fn script_unknown_key_faults_instead_of_returning_false() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        entity,
        "unknown_key",
        r#"
return { on_update = function(self, dt) Input.is_key_down("NotAnEngineKey") end }
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let (_, logs) = capture(|| {
        sim.tick(FRAME, &fixture.assets)?;
        Ok(())
    })?;
    assert!(sim.is_script_faulted(id));
    let errors = faults(&logs);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("NotAnEngineKey"), "{logs:?}");
    Ok(())
}

#[test]
fn script_input_edges_and_mouse_motion_are_visible_for_one_tick_and_held_keys_remain() -> Result<()>
{
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        entity,
        "input",
        r#"
return {
    on_update = function(self, dt)
        local dx, dy = Input.get_mouse_delta()
        local held = if Input.is_key_down("w") then 1 else 0
        local edge = if Input.is_key_just_pressed("W") then 10 else 0
        self.state.edge = edge
        self.state.dx = dx
        self.state.dy = dy
        self.entity:set_position(held + edge, dx, dy)
    end,
    on_fixed_update = function(self, dt)
        local dx, dy = Input.get_mouse_delta()
        assert(dx == self.state.dx and dy == self.state.dy)
        assert(Input.is_key_just_pressed("w") == (self.state.edge > 0))
        assert(math.abs(dt - 1 / 60) < 0.00001)
        self.entity:translate(0, 0, 0.5)
    end,
}
"#,
    )?;
    let mut sim = Simulation::new(scene);
    let mut input = InputState::<Key>::default();
    input.press(Key::W);
    input.add_mouse_delta(Vec2::new(4.0, -1.0));
    input.add_mouse_delta(Vec2::new(3.0, -1.0));

    sim.tick_with_input(FIXED_FRAME, &fixture.assets, &mut input)?;
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, entity)?, Vec3::new(11.0, 7.0, -1.5));
    assert!(input.is_down(Key::W));
    assert!(!input.just_pressed(Key::W));
    assert_eq!(input.mouse_delta(), Vec2::ZERO);

    sim.tick_with_input(FIXED_FRAME, &fixture.assets, &mut input)?;
    assert!(!sim.is_script_faulted(id));
    assert_eq!(position(&sim, entity)?, Vec3::new(1.0, 0.0, 0.5));
    input.release(Key::W);
    sim.tick_with_input(FIXED_FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, entity)?, Vec3::Z * 0.5);
    assert!(!input.just_released(Key::W));
    assert!(!sim.is_script_faulted(id));
    Ok(())
}

#[test]
fn menu_mode_blocks_physical_keys_named_actions_and_axes() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let actor = scene.spawn()?;
    fixture.attach(
        &mut scene,
        actor,
        "ui_gate",
        r#"return {
            on_update = function(self, dt)
                local x = Input.is_key_down("W") and 1 or 0
                local y = Input.action_pressed("jump") and 1 or 0
                self.entity:set_position(x, y, Input.axis("look_x"))
            end,
            on_ui = function(self, ui)
                ui:panel("hud", "top-left"):text("HUD")
            end,
        }"#,
    )?;
    let project = demo_project()?;
    let slots = engine_gameplay::SlotStore::new(
        fixture.directory.path().join("saves"),
        project.id().into(),
    );
    let mut sim = Simulation::for_project_with_slots(scene, &project, None, slots);
    let mut input = InputState::default();
    let drive = |input: &mut InputState<Key>| {
        input.press(Key::W);
        input.press(Key::Space);
        input.add_mouse_delta(Vec2::new(500.0, 0.0));
    };
    drive(&mut input);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::ONE);
    assert!(sim.presentation().has_ui);

    sim.presentation_mut().mode = engine_scripting::GameUiMode::Menu;
    drive(&mut input);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::ZERO);
    // The host retains the held Menu keys for UI but discards all of them
    // when transferring back to Game, rather than resuming stale movement.
    assert!(input.is_down(Key::W));
    assert!(!input.just_pressed(Key::W));
    input.reset();
    sim.presentation_mut().mode = engine_scripting::GameUiMode::Game;
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?, Vec3::ZERO);
    Ok(())
}

#[test]
fn a_script_sees_only_the_releases_made_by_the_player() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let actor = scene.spawn()?;
    fixture.attach(
        &mut scene,
        actor,
        "bow_string",
        r#"return { on_update = function(self, dt)
            local shot = Input.action_just_released("jump")
            local drawn = Input.action_pressed("jump")
            self.entity:translate(if shot then 1 else 0, if drawn then 1 else 0, 0)
        end }"#,
    )?;
    let mut sim = Simulation::new(scene);
    let mut input = InputState::<Key>::default();
    let mut held = 0.0;
    let mut draw = |sim: &mut Simulation, input: &mut InputState<Key>| -> Result<()> {
        input.press(Key::Space);
        sim.tick_with_input(FRAME, &fixture.assets, input)?;
        held += 1.0;
        assert_eq!(position(sim, actor)?.y, held);
        Ok(())
    };
    draw(&mut sim, &mut input)?;
    input.release(Key::Space);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?.x, 1.0);

    // The window lost its focus. The hardware key goes up before it returns.
    draw(&mut sim, &mut input)?;
    input.reset();
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    input.release(Key::Space);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;

    // Let go in the pause menu, then in a window of the game itself.
    draw(&mut sim, &mut input)?;
    sim.presentation_mut().paused = true;
    input.release(Key::Space);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    sim.presentation_mut().paused = false;
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;

    draw(&mut sim, &mut input)?;
    sim.presentation_mut().mode = engine_scripting::GameUiMode::Menu;
    input.release(Key::Space);
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    sim.presentation_mut().mode = engine_scripting::GameUiMode::Game;
    sim.tick_with_input(FRAME, &fixture.assets, &mut input)?;
    assert_eq!(position(&sim, actor)?.x, 1.0);
    Ok(())
}

#[test]
fn demo_test_storage_does_not_create_or_modify_system_user_files() -> Result<()> {
    use std::{collections::BTreeMap, io, path::Path, path::PathBuf, time::SystemTime};

    // Inspect only metadata; do not read a developer's settings, saves or logs.
    // Don't follow symlinks into unrelated directories.
    type Stamp = BTreeMap<PathBuf, (u64, SystemTime, bool)>;
    fn stamp(path: &Path, entries: &mut Stamp) -> io::Result<()> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let is_directory = metadata.file_type().is_dir() && !metadata.file_type().is_symlink();
        entries.insert(
            path.to_owned(),
            (metadata.len(), metadata.modified()?, is_directory),
        );
        if is_directory {
            for entry in fs::read_dir(path)? {
                stamp(&entry?.path(), entries)?;
            }
        }
        Ok(())
    }

    let mut fixture = Fixture::new()?;
    let project = demo_project()?;
    let snapshot = || -> io::Result<Stamp> {
        let mut entries = Stamp::new();
        stamp(project.data_dir(), &mut entries)?;
        if project.config_dir() != project.data_dir() {
            stamp(project.config_dir(), &mut entries)?;
        }
        Ok(entries)
    };
    let before = snapshot()?;
    let mut scene = Scene::new();
    let actor = scene.spawn()?;
    let id = fixture.attach(
        &mut scene,
        actor,
        "storage_watchdog",
        r#"return { on_start = function()
            Settings.set_ui_scale(1.25)
            Game.save("test-isolation", "Ephemeral test")
        end }"#,
    )?;
    let root = fixture.directory.path().join("saves");
    let store = engine_gameplay::SlotStore::new(root.clone(), project.id().into());
    let mut simulation = Simulation::for_project_with_slots(
        scene,
        &project,
        Some(project.startup_scene().clone()),
        store,
    );
    simulation.tick_project_with_input(FRAME, &mut fixture.assets, &mut InputState::default())?;
    assert!(!simulation.is_script_faulted(id));
    // Check the user directories before the temporary file assertions, so a
    // misplaced output is reported as an isolation violation.
    assert!(
        snapshot()? == before,
        "the test simulation modified the demo project's system user files"
    );
    assert!(root.join("slot-test-isolation.ron").is_file());
    assert!(root.join("settings.ron").is_file());
    assert_eq!(simulation.presentation().ui_scale(), 1.25);
    Ok(())
}

#[test]
fn pause_requested_in_a_fixed_hook_does_not_queue_more_steps_for_resume() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let actor = scene.spawn()?;
    fixture.attach(
        &mut scene,
        actor,
        "pause_in_fixed",
        r#"return {
            on_fixed_update = function(self, dt)
                self.entity:translate(1, 0, 0)
                if not self.state.paused_once then
                    self.state.paused_once = true
                    Game.set_paused(true)
                end
            end,
            on_late_update = function(self, dt)
                self.entity:translate(0, 1, 0)
            end,
            on_ui = function(self, ui)
                ui:panel("pause", "center"):text("paused")
            end,
        }"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.tick(Duration::from_millis(60), &fixture.assets)?;
    assert!(sim.presentation().paused);
    assert!(sim.presentation().has_ui);
    assert_eq!(position(&sim, actor)?, Vec3::X);

    sim.tick(Duration::from_millis(60), &fixture.assets)?;
    assert_eq!(position(&sim, actor)?, Vec3::X);
    sim.presentation_mut().paused = false;
    sim.tick(Duration::ZERO, &fixture.assets)?;
    assert_eq!(position(&sim, actor)?, Vec3::new(1.0, 1.0, 0.0));
    sim.tick(FIXED_FRAME, &fixture.assets)?;
    assert_eq!(position(&sim, actor)?, Vec3::new(2.0, 2.0, 0.0));
    Ok(())
}

#[test]
fn menu_input_is_visible_only_to_ui_even_when_simulation_continues() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let actor = scene.spawn()?;
    let script = fixture.attach(
        &mut scene,
        actor,
        "menu_input",
        r#"return {
            on_update = function(self)
                assert(not Input.action_just_pressed("menu"))
                assert(not Input.is_key_down("Escape"))
                assert(Input.axis("move_y") == 0)
                self.entity:translate(1, 0, 0)
            end,
            on_fixed_update = function(self)
                assert(not Input.action_pressed("menu"))
                assert(Input.axis("move_y") == 0)
                self.entity:translate(0, 1, 0)
            end,
            on_ui = function(self, ui)
                assert(Input.action_just_pressed("menu"))
                assert(Input.is_key_down("Escape"))
                assert(Input.axis("move_y") == 1)
                ui:panel("menu", "center"):text("menu action received")
            end,
        }"#,
    )?;
    let mut sim = Simulation::new(scene);
    sim.presentation_mut().mode = engine_scripting::GameUiMode::Menu;
    let mut input = InputState::default();
    input.press(Key::Escape);
    input.press(Key::W);
    sim.tick_with_input(FIXED_FRAME, &fixture.assets, &mut input)?;
    assert!(!sim.is_script_faulted(script));
    assert_eq!(position(&sim, actor)?, Vec3::new(1.0, 1.0, 0.0));
    assert!(!sim.presentation().model.is_empty());
    Ok(())
}
