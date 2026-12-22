//! The chase over the meadow and the ways of the residents, in the published
//! village with its real capsules.
use std::sync::Arc;

use engine_gameplay::ClockSnapshot;
use engine_navigation::{NavMap, Route, Search, Walker};
use engine_physics::{PhysicsWorld, StaticColliders};

use super::*;

/// The fence of the meadow stands along this line, with a gate in it.
const FENCE: f32 = 11.4;
const GATE: std::ops::Range<f32> = 0.95..2.25;
/// On the side of the bridge, more than a blow away from the fence.
const ACROSS: Vec3 = Vec3::new(9.9, 0.91, -3.5);
/// Out of anybody's sight.
const AWAY: Vec3 = Vec3::new(0.0, 0.91, 9.0);

/// Follows a character and complains when it cuts through the fence, enters
/// the brook or walks on the spot.
struct Watch {
    name: &'static str,
    last: Vec3,
    /// The place and the time since which it has gone nowhere.
    spot: Vec3,
    held: f32,
    longest_hold: f32,
    length: f32,
}

impl Watch {
    fn new(run: &Run, name: &'static str) -> Result<Self> {
        let at = run.position(name)?;
        Ok(Self {
            name,
            last: at,
            spot: at,
            held: 0.0,
            longest_hold: 0.0,
            length: 0.0,
        })
    }

    fn step(&mut self, run: &Run) -> Result<()> {
        let at = run.position(self.name)?;
        if (self.last.x - FENCE) * (at.x - FENCE) <= 0.0 && self.last.x != at.x {
            assert!(
                GATE.contains(&at.z),
                "{} is in the fence at {at}",
                self.name
            );
        }
        assert!(at.y > 0.6, "{} is in the brook at {at}", self.name);
        self.length += at.distance(self.last);
        self.last = at;
        if !run.walks(self.name)? || at.distance(self.spot) > 0.2 {
            (self.spot, self.held) = (at, 0.0);
        }
        self.held += TICK.as_secs_f32();
        self.longest_hold = self.longest_hold.max(self.held);
        Ok(())
    }
}

impl Run {
    /// Whether a character means to go somewhere.
    fn walks(&self, name: &str) -> Result<bool> {
        let uuid = self.scene().uuid(self.entity(name)?).context("UUID")?;
        match self.sim.resident(uuid) {
            Some(resident) => Ok(resident.moving),
            None => Ok(self.clip(name)?.0 == "walk"),
        }
    }

    fn put(&mut self, name: &str, position: Vec3) -> Result<()> {
        let entity = self.entity(name)?;
        let pose = *self
            .scene()
            .component::<Transform>(entity)
            .context("a transform")?;
        self.sim
            .scene_mut()
            .set_transform(entity, Transform { position, ..pose })?;
        Ok(self.sim.scene_mut().mark_physics_teleport(entity)?)
    }

    /// The player across the fence, the bandit on his way to the gate.
    fn begin_chase(&mut self) -> Result<Vec3> {
        let home = self.position(BANDIT)?;
        self.put("Player", ACROSS)?;
        self.until(4.0, "the chase", |run| {
            Ok(run.position(BANDIT)?.distance(home) > 1.0)
        })?;
        assert_eq!(self.mode()?, "chase");
        Ok(home)
    }

    fn until_home(&mut self, home: Vec3, watch: &mut Watch) -> Result<()> {
        self.until(20.0, "his return", |run| {
            watch.step(run)?;
            Ok(run.position(BANDIT)?.distance(home) < 0.2 && run.mode()? == "guard")
        })?;
        assert_eq!(self.clip(BANDIT)?.0, "idle");
        Ok(())
    }
}

/// Where a character of the default size gets in three seconds.
fn walk_blindly(run: &mut Run, from: Vec3, direction: Vec2) -> Result<Vec3> {
    let scene = run.sim.scene_mut();
    let walker = scene.spawn()?;
    let pose = Transform {
        position: from,
        ..Default::default()
    };
    scene.set_transform(walker, pose)?;
    scene.set_character_controller(walker, CharacterController::default())?;
    let mut physics = PhysicsWorld::new();
    for _ in 0..180 {
        physics.sync_in(scene, &run.assets)?;
        physics.set_character_move_velocity(walker, direction * 3.0);
        physics.step();
        physics.sync_out(scene);
    }
    let end = scene.world_position_now(walker).context("the walker")?;
    scene.despawn_recursive(walker)?;
    Ok(end)
}

#[test]
fn village_brook_is_crossed_by_the_bridge() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let colliders = StaticColliders::collect(run.scene(), &run.assets);
    let geometry = Arc::new(colliders.geometry(&run.assets));
    let map = NavMap::build(geometry, Walker::default())?;
    let place = |x: f32, y: f32, z: f32| {
        map.place(Vec3::new(x, y, z))
            .with_context(|| format!("a place at {x}, {z}"))
    };
    let square = place(0.0, 0.0, 4.9)?;
    let meadow = place(14.0, 0.0, -4.0)?;
    let (mut search, mut route) = (Search::default(), Route::default());
    assert!(search.find(&map, square, meadow, &mut route));
    let middle = 7.47;
    let crossing = route
        .corners()
        .windows(2)
        .find(|leg| leg[0].x < middle && leg[1].x >= middle)
        .context("a crossing")?;
    let along = (middle - crossing[0].x) / (crossing[1].x - crossing[0].x);
    let z = crossing[0].lerp(crossing[1], along).y;
    assert!((1.0..2.1).contains(&z), "{z}");

    // The banks near the bridge are too steep, for the map and for a capsule.
    for z in [-6.0, -3.5, 5.0, 8.0] {
        let brook = place(8.0, -0.92, z)?;
        assert!((-1.5..-0.5).contains(&brook.position.y), "{brook:?}");
        for bank in [square, meadow] {
            if search.find(&map, brook, bank, &mut route) {
                let at = Vec2::new(brook.position.x, brook.position.z);
                let left = route.follow(at).context("a way")?.left;
                assert!(left > 14.0, "a way out at {z}: {left} m");
            }
        }
        for side in [Vec2::X, Vec2::NEG_X] {
            let end = walk_blindly(&mut run, Vec3::new(7.6, 0.0, z), side)?;
            assert!(end.y < 0.7, "out of the brook at {end}");
        }
    }
    // Where the brook bends, the bank is lower than 45 degrees.
    let end = walk_blindly(&mut run, Vec3::new(8.2, 0.0, -11.8), Vec2::new(0.95, -0.3))?;
    assert!(end.y > 0.88 && end.x > 9.5, "{end}");
    Ok(())
}

#[test]
fn village_bandit_goes_around_the_fence_and_the_haystack_and_back() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.begin_chase()?;
    let mut watch = Watch::new(&run, BANDIT)?;
    let health = run.health()?;
    run.until(8.0, "a blow after the detour", |run| {
        watch.step(run)?;
        Ok(run.health()? < health)
    })?;
    assert!(run.position(BANDIT)?.x < FENCE);
    assert!((6.5..11.0).contains(&watch.length), "{}", watch.length);
    assert!(watch.longest_hold < 0.5, "{}", watch.longest_hold);

    run.put("Player", AWAY)?;
    let mut watch = Watch::new(&run, BANDIT)?;
    run.until_home(home, &mut watch)?;
    assert!((6.5..11.0).contains(&watch.length), "{}", watch.length);
    assert!(watch.longest_hold < 0.5, "{}", watch.longest_hold);
    run.check_scripts()
}

#[test]
fn village_bandit_gives_up_where_no_way_leads() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    for (what, refuge) in [
        ("the brook", Vec3::new(8.0, -0.01, -3.5)),
        ("the haystack", Vec3::new(12.8, 2.24, -0.7)),
    ] {
        let home = run.begin_chase()?;
        run.put("Player", refuge)?;
        let mut watch = Watch::new(&run, BANDIT)?;
        let from = run.position(BANDIT)?;
        run.until(4.0, "a refusal", |run| {
            watch.step(run)?;
            Ok(run.mode()? != "chase")
        })
        .with_context(|| format!("while the player is in {what}"))?;
        assert!(run.position(BANDIT)?.distance(from) < 0.3, "{what}");
        run.until_home(home, &mut watch).with_context(|| {
            let at = run.position(BANDIT).unwrap_or_default();
            format!(
                "from {what}: at {at} after {} m, {:?}",
                watch.length,
                run.mode()
            )
        })?;
        // The player is still in sight, but he does not start again and again.
        for _ in 0..180 {
            run.tick()?;
            assert_ne!(run.mode()?, "chase", "{what}");
        }
        run.put("Player", AWAY)?;
        run.tick()?;
    }
    assert_eq!(run.health()?, FULL);
    run.check_scripts()
}

#[test]
fn village_bandit_finds_a_player_who_jumps_or_leans_on_the_fence() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    run.begin_chase()?;
    let mut watch = Watch::new(&run, BANDIT)?;
    let health = run.health()?;
    let mut tick = 0;
    let mut highest = 0.0_f32;
    run.until(9.0, "a blow at a jumping player", |run| {
        watch.step(run)?;
        tick += 1;
        if tick % 60 == 1 {
            run.input.press(Key::Space);
        } else {
            run.input.release(Key::Space);
        }
        highest = highest.max(run.position("Player")?.y);
        Ok(run.health()? < health)
    })?;
    run.input.release(Key::Space);
    assert!(highest > 2.0, "{highest}");
    assert!(watch.longest_hold < 0.5, "{}", watch.longest_hold);

    // At the fence he is within reach from the other side.
    let (mut run, _) = open(&slots)?;
    run.begin_chase()?;
    run.put("Player", Vec3::new(FENCE - 0.36, 0.91, -5.0))?;
    let mut watch = Watch::new(&run, BANDIT)?;
    let health = run.health()?;
    run.until(9.0, "a blow at the fence", |run| {
        watch.step(run)?;
        Ok(run.health()? < health)
    })?;
    run.check_scripts()
}

#[test]
fn village_chase_goes_on_from_a_slot() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.begin_chase()?;
    run.until(3.0, "the turn at the gate", |run| {
        Ok(run.position(BANDIT)?.z > 0.0)
    })?;
    let place = run.position(BANDIT)?;
    run.tap(Key::F5)?;
    drop(run);

    let (mut run, _) = open(&slots)?;
    run.tap(Key::F9)?;
    assert!(run.position(BANDIT)?.distance(place) < 0.2);
    assert_eq!(run.mode()?, "chase");
    let mut watch = Watch::new(&run, BANDIT)?;
    run.until(8.0, "a blow after loading", |run| {
        watch.step(run)?;
        Ok(run.health()? < FULL)
    })?;
    assert!(watch.longest_hold < 0.5, "{}", watch.longest_hold);

    // The way home is found after loading as well.
    run.put("Player", AWAY)?;
    run.until(3.0, "the way back", |run| Ok(run.mode()? == "return"))?;
    run.tap(Key::F5)?;
    run.tap(Key::F9)?;
    let mut watch = Watch::new(&run, BANDIT)?;
    run.until_home(home, &mut watch)?;
    run.check_scripts()
}

#[test]
fn village_gate_lets_a_resident_and_the_bandit_past_each_other() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.begin_chase()?;
    run.until(5.0, "the passage", |run| {
        Ok(run.position(BANDIT)?.x < FENCE - 1.0)
    })?;
    // He turns back through the gate, and Rowan comes through it to his work.
    run.put("Player", AWAY)?;
    run.put("Rowan", Vec3::new(FENCE + 1.0, 0.91, 1.6))?;
    let mut bandit = Watch::new(&run, BANDIT)?;
    let mut rowan = Watch::new(&run, "Rowan")?;
    let mut nearest = f32::MAX;
    run.until(20.0, "both passing the gate", |run| {
        bandit.step(run)?;
        rowan.step(run)?;
        nearest = nearest.min(bandit.last.distance(rowan.last));
        Ok(bandit.last.distance(home) < 0.2 && rowan.last.x < 5.0)
    })?;
    assert!(nearest < 1.2, "they have not met: {nearest}");
    assert!(rowan.longest_hold < 3.0, "{}", rowan.longest_hold);
    assert!(bandit.longest_hold < 1.6, "{}", bandit.longest_hold);
    run.check_scripts()
}

#[test]
fn village_player_in_the_gate_is_fought_and_a_silent_one_is_waited_for() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.begin_chase()?;
    run.until(5.0, "the passage", |run| {
        Ok(run.position(BANDIT)?.x < FENCE - 1.0)
    })?;
    run.put("Player", AWAY)?;
    run.until(3.0, "the way back", |run| Ok(run.mode()? == "return"))?;
    let gate = Vec3::new(FENCE, 0.91, 1.6);
    run.put("Player", gate)?;
    let health = run.health()?;
    run.until(8.0, "a blow in the gate", |run| Ok(run.health()? < health))?;

    // Somebody who is no enemy fills the gate: he does not run on the spot.
    run.put("Player", AWAY)?;
    run.until(3.0, "the way back", |run| Ok(run.mode()? == "return"))?;
    let post = run.sim.scene_mut().spawn()?;
    run.sim.scene_mut().set_transform(
        post,
        Transform {
            position: gate,
            ..Default::default()
        },
    )?;
    run.sim.scene_mut().set_collider(
        post,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(0.3, 0.9, 0.85),
            },
            ..Default::default()
        },
    )?;
    let mut watch = Watch::new(&run, BANDIT)?;
    let mut walking = 0;
    for _ in 0..600 {
        run.tick()?;
        watch.step(&run)?;
        walking += usize::from(run.clip(BANDIT)?.0 == "walk");
    }
    assert!(watch.longest_hold < 1.7, "{}", watch.longest_hold);
    assert!(walking < 400, "{walking}");
    run.sim.scene_mut().despawn_recursive(post)?;
    run.until_home(home, &mut watch)?;
    run.check_scripts()
}

#[test]
fn village_residents_reach_every_goal_of_the_day() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    for (hour, name, goal) in [
        (6, "Rowan", "bridge"),
        (7, "Elin", "notice_board"),
        (8, "Rowan", "mill_yard"),
        (12, "Elin", "orchard"),
        (16, "Rowan", "bridge"),
        (17, "Elin", "notice_board"),
        (20, "Rowan", "well"),
        (21, "Elin", "well_side"),
    ] {
        // Everyone goes on from the place of the last arrival.
        run.tap(Key::F5)?;
        let mut saved = store.load("quick")?;
        let clock = saved.clock.context("the clock of the slot")?;
        saved.clock = Some(ClockSnapshot {
            seconds: f64::from(hour) * 3600.0 - 30.0,
            ..clock
        });
        store.save("quick", None, &saved)?;
        run.tap(Key::F9)?;
        let uuid = run.scene().uuid(run.entity(name)?).context("UUID")?;
        let target = {
            let mut found = None;
            run.scene().visit_waypoints(|_, _, point, position| {
                if point.name == goal {
                    found = Some(position);
                }
            });
            found.context("a waypoint")?
        };
        run.until(3.0, "the change of the hour", |run| {
            Ok(run.sim.resident(uuid).is_some_and(|view| view.moving))
        })?;
        let start = run.position(name)?;
        let mut watch = Watch::new(&run, name)?;
        let (mut yaw, mut turning, mut swings) = (None, 0.0_f32, 0);
        run.until(40.0, "an arrival", |run| {
            watch.step(run)?;
            let entity = run.entity(name)?;
            let pose = run.scene().component::<Transform>(entity);
            let now = pose
                .context("a transform")?
                .rotation
                .to_euler(EulerRot::YXZ)
                .0;
            if let Some(before) = yaw.replace(now) {
                let turn = (now - before + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                if turn.abs() > 0.01 {
                    swings += usize::from(turn * turning < 0.0);
                    turning = turn;
                }
            }
            Ok(run.sim.resident(uuid).is_some_and(|view| !view.moving))
        })
        .with_context(|| format!("{name} to {goal}"))?;
        let end = run.position(name)?;
        let straight = start.distance(end);
        assert!(
            Vec2::new(end.x - target.x, end.z - target.z).length() < 0.6,
            "{name} stopped at {end} instead of {goal}"
        );
        assert!(
            watch.longest_hold < 0.6,
            "{name} to {goal}: {}",
            watch.longest_hold
        );
        assert!(
            watch.length < straight * 1.6 + 1.0,
            "{name} to {goal}: {} m for {straight} m",
            watch.length
        );
        assert!(swings <= 6, "{name} to {goal} swings {swings} times");
    }
    run.check_scripts()
}
