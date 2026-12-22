use std::{fs, time::Duration};

use anyhow::{Context, Result};
use engine_scene::{CharacterController, Entity, ScriptComponent, Tag, Transform};
use glam::Vec3;

use super::{
    resident_tests::{corridor, cross_wall, put},
    *,
};

const STEP: Duration = Duration::from_nanos(16_666_667);
const WALKER: &str = "scripts/walker.luau";

/// The corridor of the residents and a character with a script.
struct Walk {
    simulation: Simulation,
    assets: AssetServer,
    walker: Entity,
    goal: Entity,
    _temp: tempfile::TempDir,
}

impl Walk {
    fn new(script: &str, prepare: impl FnOnce(&mut Scene) -> Result<()>) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("scripts"))?;
        fs::write(temp.path().join(WALKER), script)?;
        let assets = AssetServer::with_root(temp.path())?;
        let mut scene = Scene::new();
        corridor(&mut scene)?;
        let (walker, _) = put(&mut scene, Vec3::new(-3.0, 0.91, 0.0))?;
        scene.set_character_controller(walker, CharacterController::default())?;
        scene.set_script(walker, ScriptComponent::new(WALKER))?;
        let (goal, _) = put(&mut scene, Vec3::new(3.0, 0.91, 0.0))?;
        scene.set_tag(goal, Tag("Goal".into()))?;
        prepare(&mut scene)?;
        Ok(Self {
            simulation: Simulation::new(scene),
            assets,
            walker,
            goal,
            _temp: temp,
        })
    }

    fn run(&mut self, ticks: usize) -> Result<()> {
        for _ in 0..ticks {
            self.simulation.tick(STEP, &self.assets)?;
        }
        let uuid = self.simulation.scene().uuid(self.walker);
        let uuid = uuid.context("the walker is alive")?;
        anyhow::ensure!(
            !self.simulation.is_script_faulted(uuid),
            "the script of the walker failed"
        );
        Ok(())
    }

    fn position(&self, entity: Entity) -> Result<Vec3> {
        let scene = self.simulation.scene();
        scene.world_position_now(entity).context("a live entity")
    }

    fn move_goal(&mut self, position: Vec3) -> Result<()> {
        let transform = Transform {
            position,
            ..Default::default()
        };
        let scene = self.simulation.scene_mut();
        Ok(scene.set_transform(self.goal, transform)?)
    }
}

const CHASE: &str = r#"
return { on_update = function(self)
    local x, y, z = Scene.find_by_name("Goal"):get_world_position()
    local dx, dz, left = self.entity:route_to(x, y, z)
    if left == nil then
        assert(dx == nil and dz == nil)
        State.set("left", -1)
        self.entity:set_move_velocity(0, 0)
        return
    end
    assert(left > 0 and math.abs(dx * dx + dz * dz - 1) < 0.001 or dx == 0 and dz == 0)
    State.set("left", left)
    self.entity:set_move_velocity(dx * 3, dz * 3)
end }"#;

fn left(walk: &Walk) -> Result<f64> {
    match walk.simulation.facts().get("left")? {
        Some(engine_gameplay::Fact::Number(left)) => Ok(*left),
        other => anyhow::bail!("unexpected distance {other:?}"),
    }
}

#[test]
fn a_script_follows_a_goal_around_a_wall_and_stops_at_it() -> Result<()> {
    let mut walk = Walk::new(CHASE, |scene| cross_wall(scene).map(drop))?;
    walk.run(1)?;
    // Out of the corridor, along its side and back in.
    let length = left(&walk)?;
    assert!((14.0..18.0).contains(&length), "{length}");
    walk.run(400)?;
    let end = walk.position(walk.walker)?;
    assert!(end.distance(Vec3::new(3.0, 0.91, 0.0)) < 0.15, "{end}");
    assert_eq!(left(&walk)?, 0.0);

    // The goal leaves the corridor by the near end.
    walk.move_goal(Vec3::new(7.0, 0.91, 3.0))?;
    walk.run(150)?;
    let end = walk.position(walk.walker)?;
    assert!(end.distance(Vec3::new(7.0, 0.91, 3.0)) < 0.15, "{end}");
    Ok(())
}

#[test]
fn a_goal_without_a_way_is_nil_until_it_comes_back() -> Result<()> {
    let mut walk = Walk::new(CHASE, |_| Ok(()))?;
    // A wall is too narrow to stand on: its top stands for the floor beside
    // it, as a meter past the edge of the floor still stands for the edge.
    for (goal, reachable) in [
        (Vec3::new(0.0, 0.91, 0.0), true),
        (Vec3::new(0.0, 3.2, 1.25), true),
        (Vec3::new(0.0, 2.4, 0.0), true),
        (Vec3::new(20.0, 0.91, 0.0), false),
        (Vec3::new(10.5, 0.91, 0.0), true),
        (Vec3::new(3.0, -9.0, 0.0), false),
        (Vec3::new(3.0, 0.91, 0.0), true),
    ] {
        walk.move_goal(goal)?;
        // The next try after a failure is half a second later.
        walk.run(32)?;
        assert_eq!(left(&walk)? >= 0.0, reachable, "{goal}");
    }
    Ok(())
}

#[test]
fn route_to_reports_a_wrong_use_and_a_disabled_character() -> Result<()> {
    let script = r##"
    return { on_update = function(self, dt)
        local walker, goal = self.entity, Scene.find_by_name("Goal")
        local rider = Scene.find_by_name("Rider")
        assert(walker:route_to(3, 0, 0))
        assert(not pcall(walker.route_to, walker, 0 / 0, 0, 0))
        assert(not pcall(walker.route_to, walker, 3, 0))
        local ok, message = pcall(goal.route_to, goal, 3, 0, 0)
        assert(not ok and string.find(tostring(message), "CharacterController"))
        assert(not pcall(rider.route_to, rider, 3, 0, 0))
        local sleeper = Scene.find_by_name("Sleeper")
        assert(select("#", sleeper:route_to(3, 0, 0)) >= 1)
        assert(sleeper:route_to(3, 0, 0) == nil)
        State.set("left", 1)
    end }"##;
    let mut walk = Walk::new(script, |scene| {
        let (parent, _) = put(scene, Vec3::new(2.0, 0.0, 3.0))?;
        let (rider, _) = put(scene, Vec3::new(0.0, 0.91, 0.0))?;
        scene.set_tag(rider, Tag("Rider".into()))?;
        scene.set_character_controller(rider, CharacterController::default())?;
        scene.set_parent(rider, Some(parent))?;
        let (sleeper, _) = put(scene, Vec3::new(-2.0, 0.91, 0.0))?;
        scene.set_tag(sleeper, Tag("Sleeper".into()))?;
        scene.set_character_controller(
            sleeper,
            CharacterController {
                enabled: false,
                ..Default::default()
            },
        )?;
        Ok(())
    })?;
    walk.run(2)?;
    assert_eq!(left(&walk)?, 1.0, "the hook reached its end");
    Ok(())
}
