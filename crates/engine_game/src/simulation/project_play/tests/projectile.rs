//! The standard projectile: where it hits does not depend on the computer.

use super::*;

const SHOT: &str = "prefabs/shot.prefab.ron";

/// Shoots in the first frame. Whatever is hit tells the place through the mark.
fn shooter(from: Vec3, velocity: Vec3) -> String {
    let ([x, y, z], [vx, vy, vz]) = (from.to_array(), velocity.to_array());
    format!(
        r#"return {{
            on_start = function(self)
                local shot = Scene.spawn_prefab("{SHOT}", {x}, {y}, {z})
                shot:send("launch", {{ velocity = {{ {vx}, {vy}, {vz} }} }})
            end,
            on_message = function() error("the shooter was hit") end,
        }}"#
    )
}

const TARGET: &str = r#"return {
    on_message = function(self, name, data, sender)
        assert(name == "hit" and data.entity == self.entity)
        assert(data.shooter == Scene.find_by_name("shooter"))
        assert(Game.state.point == nil, "hit twice")
        Game.state.point = { data.point.x, data.point.y, data.point.z }
        Game.state.wall = self.entity == Scene.find_by_name("wall")
        Game.state.normal = data.normal.z
        local v = data.velocity
        Game.state.velocity = { v[1], v[2], v[3] }
    end,
}"#;

struct Range {
    f: Fixture,
    scene: Scene,
}

impl Range {
    fn new(from: Vec3, velocity: Vec3) -> Result<Self> {
        let f = Fixture::new()?;
        let scripts = f.assets.root().join("scripts");
        fs::create_dir_all(&scripts)?;
        fs::create_dir_all(f.assets.root().join("prefabs"))?;
        for (name, source) in [
            (
                "shot.luau",
                include_str!("../../../../../../assets/scripts/std/projectile.luau"),
            ),
            (
                "shot.props.ron",
                include_str!("../../../../../../assets/scripts/std/projectile.props.ron"),
            ),
        ] {
            fs::write(scripts.join(name), source)?;
        }
        let mut shot = Scene::new();
        let entity = tagged(&mut shot, "Shot")?;
        shot.set_script(
            entity,
            engine_scene::ScriptComponent::new("scripts/shot.luau"),
        )?;
        f.write_scene(SHOT, &shot)?;

        let mut scene = Scene::new();
        let id = scripted(&f, &mut scene, "shooter", &shooter(from, velocity))?;
        let entity = scene.entity_by_uuid(id).context("the shooter")?;
        // It stands in the way of everything it shoots from its own center.
        scene.set_collider(entity, ColliderComponent::default())?;
        Ok(Self { f, scene })
    }

    /// Something solid, or a character without a size.
    fn stand(&mut self, name: &str, position: Vec3, size: Option<Vec3>) -> Result<()> {
        let id = scripted(&self.f, &mut self.scene, name, TARGET)?;
        let entity = self.scene.entity_by_uuid(id).context("a target")?;
        if size.is_some() {
            self.scene
                .set_collider(entity, ColliderComponent::default())?;
        } else {
            let body = engine_scene::CharacterController::default();
            self.scene.set_character_controller(entity, body)?;
        }
        let transform = Transform {
            position,
            scale: size.unwrap_or(Vec3::ONE),
            ..Default::default()
        };
        self.scene.set_transform(entity, transform)?;
        Ok(())
    }

    fn play(self) -> (Fixture, Simulation) {
        let sim = self.f.simulation(self.scene);
        (self.f, sim)
    }
}

fn run(f: &mut Fixture, sim: &mut Simulation, seconds: f64, fps: f64) -> Result<()> {
    let mut input = InputState::default();
    for _ in 0..(seconds * fps).round() as usize {
        let dt = Duration::from_secs_f64(1.0 / fps);
        sim.tick_project_with_input(dt, &mut f.assets, &mut input)?;
    }
    let scene = sim.scene();
    for &root in scene.roots() {
        let uuid = scene.uuid(root).context("a UUID")?;
        assert!(
            !sim.is_script_faulted(uuid),
            "{:?}",
            scene.component::<Tag>(root)
        );
    }
    Ok(())
}

fn number(sim: &Simulation, name: &str, index: f64) -> Result<Option<f32>> {
    let StateValue::Table(state) = sim.game_state_snapshot()? else {
        anyhow::bail!("Game.state is a table");
    };
    let find = |table: &[(StateValue, StateValue)], key: &StateValue| {
        table.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    };
    let field = find(&state, &StateValue::String(name.into()));
    Ok(match field {
        Some(StateValue::Table(list)) => match find(&list, &StateValue::Number(index)) {
            Some(StateValue::Number(value)) => Some(value as f32),
            _ => None,
        },
        Some(StateValue::Number(value)) => Some(value as f32),
        _ => None,
    })
}

fn point(sim: &Simulation) -> Result<Option<Vec3>> {
    let mut axes = [0.0; 3];
    for (index, axis) in (1..).zip(&mut axes) {
        match number(sim, "point", f64::from(index))? {
            Some(value) => *axis = value,
            None => return Ok(None),
        }
    }
    Ok(Some(axes.into()))
}

fn shots(sim: &Simulation) -> usize {
    let scene = sim.scene();
    let named = |&&root: &&Entity| {
        scene
            .component::<Tag>(root)
            .is_some_and(|tag| tag.0 == "Shot")
    };
    scene.roots().iter().filter(named).count()
}

#[test]
fn a_shot_meets_a_thin_wall_at_the_same_place_at_any_frame_rate() -> Result<()> {
    let velocity = Vec3::new(1.5, 4.0, -40.0);
    // The wall of 5 cm is 24 m away: the shot covers 2.7 m in a slow frame.
    let front = -24.0 + 0.025 + 0.05;
    let time = front / velocity.z;
    let expected = Vec3::new(1.5 * time, 4.0 * time - 4.9 * time * time, front);
    for fps in [15.0, 60.0, 240.0] {
        let mut range = Range::new(Vec3::ZERO, velocity)?;
        range.stand(
            "wall",
            Vec3::NEG_Z * 24.0,
            Some(Vec3::new(20.0, 20.0, 0.05)),
        )?;
        let (mut f, mut sim) = range.play();
        run(&mut f, &mut sim, 1.2, fps)?;
        let found = point(&sim)?.with_context(|| format!("the wall is missed at {fps}"))?;
        assert!(found.distance(expected) < 0.02, "{fps}: {found} {expected}");
        let falling = number(&sim, "velocity", 2.0)?.context("a velocity")?;
        assert!(
            (falling - (4.0 - 9.8 * time)).abs() < 0.2,
            "{fps}: {falling}"
        );
        assert_eq!(number(&sim, "normal", 0.0)?, Some(1.0));
        assert_eq!(shots(&sim), 0, "the shot is spent");
    }
    Ok(())
}

#[test]
fn a_shot_starts_neither_behind_a_wall_nor_inside_its_target() -> Result<()> {
    // The hands are 0.9 m ahead. The wall is nearer than they are, and
    // somebody behind it is not to be hit.
    let mut range = Range::new(Vec3::NEG_Z * 0.9, Vec3::NEG_Z * 40.0)?;
    range.stand("wall", Vec3::NEG_Z * 0.7, Some(Vec3::new(4.0, 4.0, 0.05)))?;
    range.stand("behind", Vec3::NEG_Z * 3.0, Some(Vec3::ONE))?;
    let (mut f, mut sim) = range.play();
    run(&mut f, &mut sim, 0.5, 60.0)?;
    let found = point(&sim)?.context("the wall is hit")?;
    // Its center stops a radius before the surface.
    assert!((found.z + 0.625).abs() < 0.01, "{found}");
    assert!(game_text(&sim)?.contains("(String(\"wall\"), Bool(true))"));

    let mut range = Range::new(Vec3::NEG_Z * 0.9, Vec3::NEG_Z * 40.0)?;
    range.stand("foe", Vec3::NEG_Z * 1.2, None)?;
    let (mut f, mut sim) = range.play();
    run(&mut f, &mut sim, 0.5, 60.0)?;
    let found = point(&sim)?.context("the foe is hit point-blank")?;
    assert!((-1.2..-0.5).contains(&found.z), "{found}");
    Ok(())
}

#[test]
fn a_shot_saved_in_flight_goes_on_to_the_same_place() -> Result<()> {
    let velocity = Vec3::new(0.0, 6.0, -20.0);
    let make = || -> Result<(Fixture, Simulation)> {
        let mut range = Range::new(Vec3::ZERO, velocity)?;
        range.stand(
            "wall",
            Vec3::NEG_Z * 20.0,
            Some(Vec3::new(20.0, 20.0, 0.05)),
        )?;
        Ok(range.play())
    };
    let (mut f, mut sim) = make()?;
    run(&mut f, &mut sim, 1.2, 60.0)?;
    let whole = point(&sim)?.context("the wall is hit")?;

    let (mut f, mut sim) = make()?;
    run(&mut f, &mut sim, 0.5, 60.0)?;
    sim.apply_game_command(save("flight"), &mut f.assets)?;
    run(&mut f, &mut sim, 0.7, 60.0)?;
    assert!(point(&sim)?.is_some());
    sim.apply_game_command(load("flight"), &mut f.assets)?;
    assert_eq!((point(&sim)?, shots(&sim)), (None, 1));
    run(&mut f, &mut sim, 0.7, 60.0)?;
    let resumed = point(&sim)?.context("the wall is hit after loading")?;
    assert!(resumed.distance(whole) < 0.001, "{resumed} {whole}");
    assert_eq!(shots(&sim), 0);
    Ok(())
}

#[test]
fn a_shot_into_the_sky_does_not_stay_forever() -> Result<()> {
    let (mut f, mut sim) = Range::new(Vec3::Y, Vec3::Y * 90.0)?.play();
    run(&mut f, &mut sim, 4.8, 60.0)?;
    assert_eq!(shots(&sim), 1);
    run(&mut f, &mut sim, 0.4, 60.0)?;
    assert_eq!((shots(&sim), point(&sim)?), (0, None));
    Ok(())
}
