use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_physics::{PhysicsWorld, StaticColliders};
use engine_scene::{
    CharacterController, ColliderComponent, ColliderShape, Entity, Scene, Transform,
};
use glam::{Quat, Vec2, Vec3, Vec3Swizzles};
use std::sync::Arc;

use crate::{Guide, NavMap, Route, Search, Walker};

struct World {
    scene: Scene,
    assets: AssetServer,
}

impl World {
    fn new() -> Result<Self> {
        Ok(Self {
            scene: Scene::new(),
            assets: AssetServer::new()?,
        })
    }

    /// A world with a flat floor whose top is at zero.
    fn floor(half_x: f32, half_z: f32) -> Result<Self> {
        let mut world = Self::new()?;
        world.block([0.0, -0.25, 0.0], [half_x, 0.25, half_z])?;
        Ok(world)
    }

    fn block(&mut self, center: [f32; 3], half_extents: [f32; 3]) -> Result<Entity> {
        self.solid(
            ColliderShape::Cuboid {
                half_extents: half_extents.into(),
            },
            Transform {
                position: center.into(),
                ..Default::default()
            },
        )
    }

    fn solid(&mut self, shape: ColliderShape, transform: Transform) -> Result<Entity> {
        let entity = self.scene.spawn()?;
        self.scene.set_transform(entity, transform)?;
        self.scene.set_collider(
            entity,
            ColliderComponent {
                shape,
                ..Default::default()
            },
        )?;
        Ok(entity)
    }

    fn map(&mut self) -> Result<NavMap> {
        self.scene.propagate_transforms();
        let colliders = StaticColliders::collect(&self.scene, &self.assets);
        let geometry = Arc::new(colliders.geometry(&self.assets));
        Ok(NavMap::build(geometry, Walker::default())?)
    }

    /// Walk a real capsule from one place to another by its map. Returns the
    /// length of the way, or nothing if the map knows none.
    fn walk(&mut self, map: &NavMap, from: Vec3, to: Vec3) -> Result<Option<f32>> {
        let half = CharacterController::default().height * 0.5 + 0.01;
        let entity = self.scene.spawn()?;
        self.scene.set_transform(
            entity,
            Transform {
                position: from + Vec3::Y * half,
                ..Default::default()
            },
        )?;
        self.scene
            .set_character_controller(entity, CharacterController::default())?;
        let mut physics = PhysicsWorld::new();
        let (mut guide, mut search) = (Guide::default(), Search::default());
        let (mut length, mut last) = (0.0, from);
        let mut result = Err(anyhow::anyhow!("no arrival at {to} from {from}"));
        for tick in 0..60 * 60 {
            physics.sync_in(&mut self.scene, &self.assets)?;
            let feet = self
                .scene
                .world_position_now(entity)
                .context("the walker")?
                - Vec3::Y * half;
            length += feet.xz().distance(last.xz());
            last = feet;
            let now = f64::from(tick) / 60.0;
            let Some(heading) = guide.lead(map, &mut search, feet, to, now) else {
                result = if tick == 0 {
                    Ok(None)
                } else {
                    Err(anyhow::anyhow!("lost the way at {feet}"))
                };
                break;
            };
            if heading.left == 0.0 {
                anyhow::ensure!((feet.y - to.y).abs() < 0.5, "arrived at {feet}, not {to}");
                result = Ok(Some(length));
                break;
            }
            physics.set_character_move_velocity(entity, heading.direction * 3.0);
            physics.step();
            physics.sync_out(&mut self.scene);
        }
        if let Err(error) = &result {
            let feet = self.scene.world_position_now(entity);
            result = Err(anyhow::anyhow!(
                "{error}; now at {feet:?}, route {:?}",
                guide.route().corners()
            ));
        }
        self.scene.despawn_recursive(entity)?;
        result
    }

    /// Walk there and back.
    fn round_trip(&mut self, map: &NavMap, a: Vec3, b: Vec3) -> Result<f32> {
        let there = self.walk(map, a, b)?.context("no way there")?;
        let back = self.walk(map, b, a)?.context("no way back")?;
        assert!((there - back).abs() < 0.3 + there * 0.03, "{there}, {back}");
        Ok(there)
    }

    fn refuses(&mut self, map: &NavMap, a: Vec3, b: Vec3) -> Result<()> {
        assert_eq!(self.walk(map, a, b)?, None, "{a} to {b}");
        assert_eq!(self.walk(map, b, a)?, None, "{b} to {a}");
        Ok(())
    }
}

#[test]
fn a_straight_way_has_no_turns() -> Result<()> {
    let mut world = World::floor(20.0, 20.0)?;
    let map = world.map()?;
    let (mut search, mut route) = (Search::default(), Route::default());
    let from = map.place(Vec3::new(-15.0, 0.0, -12.0)).context("start")?;
    let to = map.place(Vec3::new(14.0, 0.0, 13.0)).context("goal")?;
    assert!(search.find(&map, from, to, &mut route));
    assert_eq!(route.corners().len(), 2);
    Ok(())
}

#[test]
fn the_way_around_a_wall_and_a_corner_is_short() -> Result<()> {
    let mut world = World::floor(12.0, 12.0)?;
    // An L: 8 m along X, then 6 m along Z.
    world.block([0.0, 1.0, 0.0], [4.0, 1.0, 0.1])?;
    world.block([4.0, 1.0, 3.0], [0.1, 1.0, 3.0])?;
    let map = world.map()?;
    let (a, b) = (Vec3::new(0.0, 0.0, -1.0), Vec3::new(3.0, 0.0, 1.0));
    let length = world.round_trip(&map, a, b)?;
    // Past the free end at x = -4, a radius away from it.
    let end = Vec2::new(-4.3, 0.0);
    let best = a.xz().distance(end) + end.distance(b.xz());
    assert!(length < best + 0.6, "{length} instead of {best}");

    let (a, b) = (Vec3::new(3.5, 0.0, 5.0), Vec3::new(4.5, 0.0, 5.0));
    let length = world.round_trip(&map, a, b)?;
    assert!(length < 4.4, "{length}");
    Ok(())
}

#[test]
fn a_passage_must_be_wider_than_the_character() -> Result<()> {
    for (gap, open) in [(0.55, false), (0.9, true)] {
        let mut world = World::floor(6.0, 3.0)?;
        for side in [-1.0, 1.0] {
            let z = side * (gap * 0.5 + 1.5);
            world.block([0.13, 1.0, z], [0.2, 1.0, 1.5])?;
        }
        let map = world.map()?;
        let (a, b) = (Vec3::new(-3.0, 0.0, 1.0), Vec3::new(3.0, 0.0, -1.0));
        if open {
            world.round_trip(&map, a, b)?;
        } else {
            world.refuses(&map, a, b)?;
        }
    }
    Ok(())
}

#[test]
fn a_low_ceiling_stops_the_character() -> Result<()> {
    for (ceiling, open) in [(1.75, false), (2.0, true)] {
        let mut world = World::floor(5.0, 2.0)?;
        world.block([0.0, ceiling + 0.5, 0.0], [1.0, 0.5, 2.0])?;
        let map = world.map()?;
        let (a, b) = (Vec3::new(-3.0, 0.0, 0.0), Vec3::new(3.0, 0.0, 0.0));
        if open {
            world.round_trip(&map, a, b)?;
        } else {
            world.refuses(&map, a, b)?;
        }
    }
    Ok(())
}

#[test]
fn a_step_is_climbed_only_up_to_the_step_height() -> Result<()> {
    for (step, open) in [(0.27, true), (0.37, false)] {
        let mut world = World::floor(5.0, 2.0)?;
        world.block([3.0, step * 0.5, 0.0], [2.0, step * 0.5, 2.0])?;
        let map = world.map()?;
        let (a, b) = (Vec3::new(-2.0, 0.0, 0.0), Vec3::new(3.0, step, 0.0));
        if open {
            world.round_trip(&map, a, b)?;
        } else {
            world.refuses(&map, a, b)?;
        }
    }
    Ok(())
}

#[test]
fn a_slope_is_climbed_only_up_to_the_limit() -> Result<()> {
    for (degrees, open) in [(40.0_f32, true), (50.0, false)] {
        let mut world = World::floor(6.0, 2.0)?;
        let angle = degrees.to_radians();
        // The ramp rises along +X from zero to a platform at 2 m.
        let run = 2.0 / angle.tan();
        let half = 1.0 / angle.sin();
        let normal = Vec2::new(-angle.sin(), angle.cos());
        let middle = Vec2::new(run * 0.5, 1.0) - normal * 0.1;
        world.solid(
            ColliderShape::Cuboid {
                half_extents: Vec3::new(half, 0.1, 2.0),
            },
            Transform {
                position: middle.extend(0.0),
                rotation: Quat::from_rotation_z(angle),
                ..Default::default()
            },
        )?;
        world.block([run + 1.5, 1.0, 0.0], [1.5, 1.0, 2.0])?;
        let map = world.map()?;
        let (a, b) = (Vec3::new(-3.0, 0.0, 0.0), Vec3::new(run + 1.5, 2.0, 0.0));
        if open {
            world.round_trip(&map, a, b)?;
        } else {
            world.refuses(&map, a, b)?;
        }
    }
    Ok(())
}

/// Two banks at 3 m, a stream bed at 0, a bridge along X across the stream.
fn bridge() -> Result<World> {
    let mut world = World::floor(12.0, 8.0)?;
    for side in [-1.0, 1.0] {
        world.block([side * 8.0, 1.5, 0.0], [4.0, 1.5, 8.0])?;
    }
    world.block([0.0, 2.9, 0.0], [4.2, 0.1, 0.7])?;
    Ok(world)
}

#[test]
fn a_bridge_and_the_passage_under_it_are_different_places() -> Result<()> {
    let mut world = bridge()?;
    let map = world.map()?;
    // Over the stream, from bank to bank.
    let (west, east) = (Vec3::new(-7.0, 3.0, 5.0), Vec3::new(7.0, 3.0, -5.0));
    world.round_trip(&map, west, east)?;
    // Along the stream, under the bridge.
    let (up, down) = (Vec3::new(0.0, 0.0, -6.0), Vec3::new(0.0, 0.0, 6.0));
    let length = world.round_trip(&map, up, down)?;
    assert!(length < 12.5, "{length}");
    world.refuses(&map, up, west)?;
    // The same point of the plan on the bridge and below it.
    let over = map.place(Vec3::new(0.0, 3.0, 0.0)).context("bridge")?;
    let under = map.place(Vec3::new(0.0, 0.0, 0.0)).context("stream")?;
    assert!((over.position.y - 3.0).abs() < 0.1 && under.position.y.abs() < 0.1);
    assert!(!map.connected(over, under));
    Ok(())
}

#[test]
fn a_goal_in_the_air_is_the_place_below_it() -> Result<()> {
    let mut world = bridge()?;
    let map = world.map()?;
    let place = map.place(Vec3::new(-7.0, 4.2, 0.0)).context("a jump")?;
    assert!((place.position - Vec3::new(-7.0, 3.0, 0.0)).length() < 0.1);
    // At the edge of the bridge the bridge is nearer than the stream below.
    let place = map.place(Vec3::new(0.0, 3.3, 0.65)).context("the edge")?;
    assert!((place.position.y - 3.0).abs() < 0.1, "{place:?}");
    // The middle of a character beside a crate is not a place on the crate.
    let mut world = World::floor(6.0, 6.0)?;
    world.block([0.0, 0.45, 0.0], [1.0, 0.45, 1.0])?;
    let map = world.map()?;
    let beside = map.place(Vec3::new(1.35, 0.92, 0.0)).context("beside")?;
    assert!(beside.position.y < 0.1, "{beside:?}");
    Ok(())
}

#[test]
fn closed_rooms_islands_and_the_inside_of_solids_are_apart() -> Result<()> {
    let mut world = World::floor(20.0, 10.0)?;
    for side in [-1.0, 1.0] {
        world.block([-6.0 + side * 3.0, 1.5, 0.0], [0.1, 1.5, 3.1])?;
        world.block([-6.0, 1.5, side * 3.0], [3.1, 1.5, 0.1])?;
    }
    world.block([6.0, 2.0, 0.0], [2.0, 2.0, 2.0])?;
    let map = world.map()?;
    let outside = Vec3::new(0.0, 0.0, 6.0);
    let room = Vec3::new(-6.0, 0.0, 0.0);
    world.refuses(&map, outside, room)?;
    let top = Vec3::new(6.0, 4.0, 0.0);
    world.refuses(&map, outside, top)?;
    assert_eq!(map.place(Vec3::new(6.0, 0.0, 0.0)), None);
    // Within a meter of the floor a point stands for the nearest place.
    let near = map.place(Vec3::new(3.6, 0.0, 0.0)).context("near")?;
    assert!((3.5..3.7).contains(&near.position.x), "{near:?}");
    let near = map
        .place(Vec3::new(20.4, 0.0, 0.0))
        .context("past the edge")?;
    assert!((19.4..19.8).contains(&near.position.x), "{near:?}");
    assert_eq!(map.place(Vec3::new(21.5, 0.0, 0.0)), None);
    assert_eq!(map.place(Vec3::NAN), None);
    Ok(())
}

#[test]
fn every_shape_of_collider_is_avoided_or_climbed() -> Result<()> {
    let mut world = World::floor(15.0, 6.0)?;
    let at = |x: f32, y: f32, z: f32| Transform {
        position: Vec3::new(x, y, z),
        ..Default::default()
    };
    for z in [-4.5, -3.0, -1.5, 0.0, 1.5, 3.0, 4.5] {
        world.solid(ColliderShape::Ball { radius: 0.6 }, at(-9.0, 0.5, z))?;
        world.solid(
            ColliderShape::Capsule {
                half_height: 0.8,
                radius: 0.3,
            },
            at(-6.0, 1.0, z + 0.4),
        )?;
        world.solid(
            ColliderShape::Cuboid {
                half_extents: Vec3::new(0.4, 1.0, 0.4),
            },
            Transform {
                rotation: Quat::from_rotation_y(0.6),
                ..at(-3.0, 1.0, z)
            },
        )?;
    }
    // A low log lies across the whole floor.
    world.solid(
        ColliderShape::Capsule {
            half_height: 6.0,
            radius: 0.5,
        },
        Transform {
            rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            ..at(0.0, -0.25, 0.0)
        },
    )?;
    let mesh = world.assets.mesh_handle(&"builtin://plane".parse()?)?;
    // A gentle mesh ramp up to a deck.
    world.solid(
        ColliderShape::TriMesh {
            mesh,
            source_mesh_path: None,
        },
        Transform {
            rotation: Quat::from_rotation_z(0.4),
            scale: Vec3::new(5.0, 1.0, 12.0),
            ..at(5.0, 0.95, 0.0)
        },
    )?;
    world.block([10.0, 0.95, 0.0], [2.72, 0.97, 6.0])?;
    let map = world.map()?;
    let (a, b) = (Vec3::new(-12.0, 0.0, 0.3), Vec3::new(10.0, 1.92, -0.4));
    let length = world.round_trip(&map, a, b)?;
    // Around the ends of the two dense rows it cannot be shorter than 26.2 m.
    assert!(length < 27.0, "{length}");
    Ok(())
}

#[test]
fn a_moving_goal_is_followed_and_a_lost_one_is_tried_twice_a_second() -> Result<()> {
    let mut world = World::floor(12.0, 12.0)?;
    world.block([0.0, 1.0, 0.0], [4.0, 1.0, 0.1])?;
    world.block([8.0, 1.5, 8.0], [1.5, 1.5, 1.5])?;
    let map = world.map()?;
    let (mut guide, mut search) = (Guide::default(), Search::default());
    let feet = Vec3::new(0.0, 0.0, -1.0);
    let goal = Vec3::new(0.3, 0.0, 6.0);
    let first = guide
        .lead(&map, &mut search, feet, goal, 0.0)
        .context("way")?;
    assert_eq!(search.explorations(), 1);
    assert!((first.direction.length() - 1.0).abs() < 1e-4);
    // Small steps of the goal and of the character keep the route.
    let near = goal + Vec3::X * 0.3;
    guide
        .lead(&map, &mut search, feet, near, 0.1)
        .context("way")?;
    assert_eq!(search.explorations(), 1);
    let far = goal + Vec3::X * 1.5;
    guide
        .lead(&map, &mut search, feet, far, 0.2)
        .context("way")?;
    assert_eq!(search.explorations(), 2);
    // Pushed off the route.
    let pushed = feet - Vec3::Z * 3.0;
    guide
        .lead(&map, &mut search, pushed, far, 0.3)
        .context("way")?;
    assert_eq!(search.explorations(), 3);

    // On top of the block nobody can be reached, but the way to a place at its
    // foot stays, however old it is.
    let (top, foot) = (Vec3::new(7.2, 3.0, 7.2), Vec3::new(6.0, 0.0, 6.0));
    assert!(guide.lead(&map, &mut search, pushed, foot, 0.4).is_some());
    assert_eq!(search.explorations(), 4);
    for tick in 0..180 {
        let now = 0.4 + f64::from(tick) / 60.0;
        assert_eq!(guide.lead(&map, &mut search, pushed, top, now), None);
        assert!(guide.lead(&map, &mut search, pushed, foot, now).is_some());
    }
    // In three seconds it was checked once.
    assert_eq!(search.explorations(), 5);
    Ok(())
}

#[test]
fn an_old_route_does_not_lead_to_a_goal_that_is_out_of_reach_now() -> Result<()> {
    let mut world = World::floor(12.0, 12.0)?;
    world.block([8.0, 0.25, 8.0], [1.5, 0.25, 1.5])?;
    let map = world.map()?;
    let (mut guide, mut search) = (Guide::default(), Search::default());
    let feet = Vec3::new(-8.0, 0.0, 8.0);
    // The goal climbs the block, less than a tenth of the way from its foot.
    let (foot, top) = (Vec3::new(6.1, 0.0, 8.0), Vec3::new(6.9, 0.5, 8.0));
    assert!(guide.lead(&map, &mut search, feet, foot, 0.0).is_some());
    for tick in 0..60 {
        let now = 2.0 + f64::from(tick) / 60.0;
        assert_eq!(guide.lead(&map, &mut search, feet, top, now), None, "{now}");
    }
    assert!(guide.lead(&map, &mut search, feet, foot, 3.0).is_some());
    Ok(())
}

#[test]
fn a_huge_maze_is_searched_within_the_limit() -> Result<()> {
    let mut world = World::floor(60.0, 60.0)?;
    // Walls with a gap at alternate ends: the way is as long as it gets.
    for index in 0..19 {
        let side = if index % 2 == 0 { 1.0 } else { -1.0 };
        let z = -54.0 + index as f32 * 6.0;
        world.block([side * 1.5, 1.0, z], [58.5, 1.0, 0.2])?;
    }
    world.block([0.0, 2.0, 57.0], [2.0, 2.0, 2.0])?;
    let map = world.map()?;
    let (mut search, mut route) = (Search::default(), Route::default());
    let from = map.place(Vec3::new(0.0, 0.0, -57.0)).context("start")?;
    let to = map.place(Vec3::new(5.0, 0.0, 57.0)).context("goal")?;
    assert!(search.find(&map, from, to, &mut route));
    let length: f32 = route
        .corners()
        .windows(2)
        .map(|leg| leg[0].distance(leg[1]))
        .sum();
    assert!((2100.0..2400.0).contains(&length), "{length}");
    let explored = search.explorations();
    // The top of the block is known to be out of reach without a search.
    let top = map.place(Vec3::new(0.0, 4.0, 57.0)).context("top")?;
    assert!(!search.find(&map, from, top, &mut route));
    assert_eq!(search.explorations(), explored);
    Ok(())
}

#[test]
fn the_drawn_map_lies_on_the_ground_and_leaves_out_the_obstacles() -> Result<()> {
    let mut world = World::floor(10.0, 6.0)?;
    world.block([0.0, 1.0, 0.0], [1.0, 1.0, 2.0])?;
    // A ramp along one side.
    let slope = Quat::from_rotation_z(0.35);
    world.solid(
        ColliderShape::Cuboid {
            half_extents: Vec3::new(3.0, 0.25, 1.0),
        },
        Transform {
            position: Vec3::new(6.0, 0.5, 4.0),
            rotation: slope,
            ..Default::default()
        },
    )?;
    let map = world.map()?;
    let mut physics = PhysicsWorld::new();
    physics.sync_in(&mut world.scene, &world.assets)?;
    let (mut area, mut highest) = (0.0, 0.0_f32);
    let mut result = Ok(());
    map.drape(|_, [a, b, c]| {
        area += 0.5 * (b - a).cross(c - a).length();
        highest = highest.max(a.y);
        let middle = (a + b + c) / 3.0;
        let ground = physics
            .raycast(middle + Vec3::Y * 0.5, Vec3::NEG_Y, 2.0)
            .map(|hit| hit.position.y);
        if ground.is_none_or(|ground| (ground - middle.y).abs() > 0.2) && result.is_ok() {
            result = Err(anyhow::anyhow!("{middle} is not on the ground {ground:?}"));
        }
        assert!(middle.x.abs() > 1.2 || middle.z.abs() > 2.2 || middle.y > 1.9);
    });
    result?;
    // The floor without its rim, the ramp and what stands on it.
    assert!((180.0..222.0).contains(&area), "{area}");
    assert!(highest > 1.2, "{highest}");
    Ok(())
}

#[test]
fn the_shortest_way_is_as_long_as_the_way_back_and_stays_on_the_map() -> Result<()> {
    let mut world = World::floor(20.0, 20.0)?;
    // Blocks of different sizes and turns; some of them touch.
    let mut seed = 7_u32;
    let mut random = move |low: f32, high: f32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        low + (high - low) * (seed >> 8) as f32 / (1 << 24) as f32
    };
    for _ in 0..40 {
        let half_extents = Vec3::new(random(0.2, 2.5), 1.0, random(0.2, 1.0));
        let position = Vec3::new(random(-18.0, 18.0), 1.0, random(-18.0, 18.0));
        world.solid(
            ColliderShape::Cuboid { half_extents },
            Transform {
                position,
                rotation: Quat::from_rotation_y(random(0.0, 3.0)),
                ..Default::default()
            },
        )?;
    }
    let map = world.map()?;
    let (mut search, mut route) = (Search::default(), Route::default());
    let mut found = 0;
    while found < 200 {
        let mut place = || map.place(Vec3::new(random(-19.0, 19.0), 0.0, random(-19.0, 19.0)));
        let (Some(a), Some(b)) = (place(), place()) else {
            continue;
        };
        if !map.connected(a, b) {
            continue;
        }
        found += 1;
        let mut lengths = [0.0; 2];
        for (length, (from, to)) in lengths.iter_mut().zip([(a, b), (b, a)]) {
            assert!(
                search.find(&map, from, to, &mut route),
                "{from:?} to {to:?}"
            );
            let corners = route.corners();
            assert_eq!(corners[0], from.position.xz());
            assert_eq!(corners[corners.len() - 1], to.position.xz());
            for leg in corners.windows(2) {
                let steps = (leg[0].distance(leg[1]) / 0.25).ceil() as u32;
                *length += leg[0].distance(leg[1]);
                for step in 0..=steps {
                    let point = leg[0].lerp(leg[1], step as f32 / steps.max(1) as f32);
                    let on_map = map.place(point.extend(0.0).xzy()).context("a place")?;
                    let aside = on_map.position.xz().distance(point);
                    // The outline of a polygon may leave a cell out.
                    assert!(
                        aside < 0.15,
                        "{point} is {aside} m off the map: {corners:?}"
                    );
                }
            }
        }
        let [there, back] = lengths;
        assert!(
            (there - back).abs() < 0.01,
            "{there} and {back}: {a:?} {b:?}"
        );
    }
    Ok(())
}
