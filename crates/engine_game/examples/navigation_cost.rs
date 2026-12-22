//! What the ways in Alderbrook cost the processor, without a window:
//! cargo run --release --locked -p engine_game --example navigation_cost
//! With `-- --quick` only the maps and the ways of 50 walkers.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_game::Simulation;
use engine_navigation::{Guide, NavMap, Route, Search, Walker};
use engine_physics::StaticColliders;
use engine_scene::{
    CharacterController, ComponentRegistry, DeserializeContext, Scene, SceneFile, ScriptComponent,
    Tag, Transform,
};
use glam::{Vec2, Vec3};

const SCENES: [&str; 2] = ["scenes/village.ron", "scenes/mill.ron"];
const FRAME: Duration = Duration::from_nanos(16_666_667);
const FRAMES: usize = 3000;
const CHASERS: usize = 50;

/// A target runs along the square, over the bridge and to the meadow.
const RUNNER: &str = r#"
local way = { { 0, 4.9 }, { 4, 1.55 }, { 9.2, 1.5 }, { 13, 3 }, { 10, 6 }, { 9.2, 1.5 }, { 4, 1.55 }, { -1, -1 } }
return { on_update = function(self, dt)
    local x, y, z = self.entity:get_position()
    local at = self.state.at or 1
    local dx, dz = way[at][1] - x, way[at][2] - z
    local left = math.sqrt(dx * dx + dz * dz)
    if left < 0.2 then
        self.state.at = at % #way + 1
    else
        self.entity:set_position(x + dx / left * 4.5 * dt, y, z + dz / left * 4.5 * dt)
    end
end }"#;
const CHASER: &str = r#"
return { on_update = function(self)
    local dx, dz = self.entity:route_to(Scene.find_by_name("Runner"):get_world_position())
    self.entity:set_move_velocity((dx or 0) * 3, (dz or 0) * 3)
end }"#;
/// The same without the engine's help.
const PILGRIM: &str = r#"
return { on_update = function(self)
    local x, _, z = self.entity:get_world_position()
    local gx, _, gz = Scene.find_by_name("Runner"):get_world_position()
    local dx, dz = gx - x, gz - z
    local left = math.max(math.sqrt(dx * dx + dz * dz), 0.01)
    self.entity:set_move_velocity(dx / left * 3, dz / left * 3)
end }"#;
/// All walk in equal circles at the same time, so nobody touches anybody.
const WANDERER: &str = r#"
return { on_update = function(self, dt)
    local angle = (self.state.angle or 0) + dt
    self.state.angle = angle
    self.entity:set_move_velocity(3 * math.cos(angle), 3 * math.sin(angle))
end }"#;

fn milliseconds(time: Duration) -> f32 {
    time.as_secs_f32() * 1e3
}

fn load(assets: &mut AssetServer, scene: &str) -> Result<Scene> {
    let mut scene = SceneFile::read(&assets.root().join(scene))?.into_scene(
        &mut DeserializeContext::new(assets),
        &ComponentRegistry::new(),
    )?;
    scene.propagate_transforms();
    Ok(scene)
}

fn map(assets: &mut AssetServer, name: &str) -> Result<NavMap> {
    let scene = load(assets, name)?;
    let start = Instant::now();
    let geometry = Arc::new(StaticColliders::collect(&scene, assets).geometry(assets));
    println!("{name}: geometry {:.2} ms", milliseconds(start.elapsed()));
    let mut times = Vec::new();
    let mut map = None;
    for _ in 0..9 {
        let start = Instant::now();
        map = Some(NavMap::build(Arc::clone(&geometry), Walker::default())?);
        times.push(milliseconds(start.elapsed()));
    }
    times.sort_by(f32::total_cmp);
    let map = map.context("a map")?;
    println!(
        "  map of {} polygons: median {:.1} ms, worst {:.1} ms of {}",
        map.polygon_count(),
        times[times.len() / 2],
        times[times.len() - 1],
        times.len()
    );
    Ok(map)
}

/// Ways between all pairs of places on two grids: a coarse one over the
/// terrain and a fine one around the origin.
fn searches(map: &NavMap) {
    let grid = |half: f32| {
        (0..400).map(move |index| {
            let cell = Vec2::new((index % 20) as f32 + 0.5, (index / 20) as f32 + 0.5);
            (cell / 10.0 - 1.0) * half
        })
    };
    let places: Vec<_> = grid(125.0)
        .chain(grid(15.0))
        .filter_map(|at| map.place(Vec3::new(at.x, 30.0, at.y)))
        .collect();
    let (mut search, mut route) = (Search::default(), Route::default());
    let (mut found, mut refused) = (Vec::new(), Vec::new());
    for &from in &places {
        for &to in &places {
            let start = Instant::now();
            let ok = search.find(map, from, to, &mut route);
            let time = milliseconds(start.elapsed());
            if ok { &mut found } else { &mut refused }.push((time, from, to));
        }
    }
    for (what, mut times) in [("found", found), ("refused", refused)] {
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(&(worst, from, to)) = times.last() else {
            continue;
        };
        let mean = times.iter().map(|(time, ..)| time).sum::<f32>() / times.len() as f32;
        // One slow sample may be the system's fault; repeat the worst pairs.
        let steady = times.iter().rev().take(100).map(|&(_, from, to)| {
            let mut best = f32::INFINITY;
            for _ in 0..20 {
                let start = Instant::now();
                search.find(map, from, to, &mut route);
                best = best.min(milliseconds(start.elapsed()));
            }
            best
        });
        let steady = steady.fold(0.0, f32::max);
        println!(
            "  {} {what}: mean {mean:.4} ms, worst {worst:.3} ms from {:.1} to {:.1}; \
             worst repeated {steady:.3} ms",
            times.len(),
            from.position,
            to.position
        );
    }
}

/// The time of a frame that 50 walkers need for their ways alone, without the
/// physics of their capsules. Nobody pushes anybody.
fn guides(map: &NavMap, what: &str, target: impl Fn(f32) -> Vec3) -> Result<()> {
    let ground = |at: Vec3| map.place(at).map(|place| place.position);
    let mut walkers = Vec::new();
    for index in 0..CHASERS {
        let at = Vec3::new(-3.0 + (index % 10) as f32, 0.0, 6.0 + (index / 10) as f32);
        walkers.push((Guide::default(), ground(at).context("a place to start")?));
    }
    let (mut search, mut times) = (Search::default(), Vec::with_capacity(FRAMES));
    for frame in 0..FRAMES {
        let now = frame as f64 * FRAME.as_secs_f64();
        let goal = target(now as f32);
        let mut spent = Duration::ZERO;
        for (guide, feet) in &mut walkers {
            let start = Instant::now();
            let heading = guide.lead(map, &mut search, *feet, goal, now);
            spent += start.elapsed();
            if let Some(heading) = heading {
                let step = heading.direction * 3.0 * FRAME.as_secs_f32();
                *feet = ground(*feet + Vec3::new(step.x, 0.0, step.y)).unwrap_or(*feet);
            }
        }
        times.push(milliseconds(spent));
    }
    let mean = times.iter().sum::<f32>() / FRAMES as f32;
    times.sort_by(f32::total_cmp);
    println!(
        "  50 walkers to {what}: mean {mean:.3} ms a frame, median {:.3} ms, 99% {:.3} ms, \
         worst {:.3} ms",
        times[FRAMES / 2],
        times[FRAMES * 99 / 100],
        times[FRAMES - 1]
    );
    Ok(())
}

/// Where the runner is after some seconds.
fn runner(seconds: f32) -> Vec3 {
    let way = [
        (0.0, 4.9),
        (4.0, 1.55),
        (9.2, 1.5),
        (13.0, 3.0),
        (10.0, 6.0),
        (9.2, 1.5),
        (4.0, 1.55),
        (-1.0, -1.0),
    ]
    .map(|(x, z)| Vec2::new(x, z));
    let mut left = seconds * 4.5;
    for leg in 0.. {
        let (a, b) = (way[leg % way.len()], way[(leg + 1) % way.len()]);
        if left < a.distance(b) {
            let at = a + (b - a).normalize() * left;
            return Vec3::new(at.x, 0.4, at.y);
        }
        left -= a.distance(b);
    }
    Vec3::ZERO
}

/// Times of the frames of the whole simulation with some more characters. They
/// start in rows this far apart, from this corner.
fn frames(
    assets: &mut AssetServer,
    script: Option<&str>,
    corner: Vec2,
    apart: f32,
) -> Result<Vec<f32>> {
    let mut scene = load(assets, SCENES[0])?;
    let geometry = StaticColliders::collect(&scene, assets).geometry(assets);
    let map = NavMap::build(Arc::new(geometry), Walker::default())?;
    let mut add = |name: &str, at: Vec3, script: &str, walks: bool| -> Result<()> {
        let entity = scene.spawn()?;
        scene.set_tag(entity, Tag(name.into()))?;
        let pose = Transform {
            position: at,
            ..Default::default()
        };
        scene.set_transform(entity, pose)?;
        if walks {
            scene.set_character_controller(entity, CharacterController::default())?;
        }
        Ok(scene.set_script(entity, ScriptComponent::new(script))?)
    };
    add(
        "Runner",
        Vec3::new(0.0, 0.91, 4.9),
        "scripts/runner.luau",
        false,
    )?;
    if let Some(script) = script {
        for index in 0..CHASERS {
            let at = corner + Vec2::new((index % 10) as f32, (index / 10) as f32) * apart;
            let ground = map.place(Vec3::new(at.x, 30.0, at.y));
            let feet = ground.context("a place to start")?.position;
            add("Walker", feet + Vec3::Y * 0.91, script, true)?;
        }
    }
    let mut simulation = Simulation::new(scene);
    let mut times = Vec::with_capacity(FRAMES);
    for frame in 0..FRAMES + 60 {
        let start = Instant::now();
        simulation.tick(FRAME, assets)?;
        if frame >= 60 {
            times.push(milliseconds(start.elapsed()));
        }
    }
    times.sort_by(f32::total_cmp);
    Ok(times)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let (path, target) = {
            let entry = entry?;
            (entry.path(), to.join(entry.file_name()))
        };
        if path.is_dir() {
            copy(&path, &target)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let village = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/village/assets");
    let temp = tempfile::tempdir()?;
    copy(&village, temp.path())?;
    for (name, script) in [
        ("runner", RUNNER),
        ("chaser", CHASER),
        ("pilgrim", PILGRIM),
        ("wanderer", WANDERER),
    ] {
        fs::write(temp.path().join(format!("scripts/{name}.luau")), script)?;
    }
    let mut assets = AssetServer::with_root(temp.path())?;
    let quick = std::env::args().any(|argument| argument == "--quick");
    for scene in SCENES {
        let map = map(&mut assets, scene)?;
        if scene == SCENES[0] {
            guides(&map, "a running target", runner)?;
            guides(&map, "the top of the haystack", |_| {
                Vec3::new(12.8, 1.3, -0.7)
            })?;
        }
        if !quick {
            searches(&map);
        }
    }
    if quick {
        return Ok(());
    }
    println!("{FRAMES} frames of Alderbrook with a running target:");
    let (square, hills) = (Vec2::new(-3.0, 6.0), Vec2::new(40.0, 20.0));
    for (what, script, corner, apart) in [
        ("nobody", None, square, 1.0),
        (
            "50 walking apart",
            Some("scripts/wanderer.luau"),
            hills,
            2.0,
        ),
        (
            "50 walking straight",
            Some("scripts/pilgrim.luau"),
            square,
            1.0,
        ),
        ("50 chasers", Some("scripts/chaser.luau"), square, 1.0),
    ] {
        let times = frames(&mut assets, script, corner, apart)?;
        println!(
            "  {what}: median {:.3} ms, 99% {:.3} ms, worst {:.3} ms",
            times[FRAMES / 2],
            times[FRAMES * 99 / 100],
            times[FRAMES - 1]
        );
    }
    Ok(())
}
