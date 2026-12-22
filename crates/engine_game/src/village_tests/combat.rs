//! A fight in the published village, from both ends of the club.
use engine_core::MouseButton;
use engine_gameplay::StateValue;
use engine_scene::{
    CharacterController, ColliderComponent, ColliderShape, Equipment, Interactable,
};

use super::*;

mod chase;

const BANDIT: &str = "Meadow bandit";
const FULL: f64 = 100.0;

fn field<'a>(table: &'a StateValue, key: &str) -> Option<&'a StateValue> {
    let StateValue::Table(rows) = table else {
        return None;
    };
    rows.iter()
        .find_map(|(name, value)| (*name == StateValue::String(key.into())).then_some(value))
}

fn number(value: Option<&StateValue>) -> Option<f64> {
    match value {
        Some(StateValue::Number(value)) => Some(*value),
        _ => None,
    }
}

impl Run {
    fn health(&self) -> Result<f64> {
        let state = self.sim.game_state_snapshot()?;
        Ok(number(field(&state, "player_health")).unwrap_or(FULL))
    }

    /// What is left of the bandit, from 1 to 0, once he was hit.
    fn foe(&self) -> Result<Option<f64>> {
        let state = self.sim.game_state_snapshot()?;
        Ok(field(&state, "foe").and_then(|foe| number(field(foe, "health"))))
    }

    fn position(&self, name: &str) -> Result<Vec3> {
        self.scene()
            .world_position_now(self.entity(name)?)
            .with_context(|| format!("position of {name}"))
    }

    fn stand(&mut self, x: f32, z: f32) -> Result<()> {
        let player = self.entity("Player")?;
        let pose = *self
            .scene()
            .component::<Transform>(player)
            .context("player transform")?;
        let position = Vec3::new(x, 0.91, z);
        self.sim
            .scene_mut()
            .set_transform(player, Transform { position, ..pose })?;
        self.sim.scene_mut().mark_physics_teleport(player)?;
        Ok(())
    }

    fn look_at(&mut self, name: &str) -> Result<()> {
        self.look_along(self.position(name)? - self.position("Player")?)
    }

    /// Turn the camera as the mouse does.
    fn look_along(&mut self, to: Vec3) -> Result<()> {
        let camera = self.entity("Chase camera")?;
        let (yaw, _, _) = self
            .scene()
            .component::<Transform>(camera)
            .context("camera transform")?
            .rotation
            .to_euler(EulerRot::YXZ);
        let delta = (yaw - (-to.x).atan2(-to.z)) / (0.002 * 0.125);
        self.input.add_mouse_delta(Vec2::new(delta, 0.0));
        Ok(())
    }

    fn click_mouse(&mut self, button: MouseButton) -> Result<()> {
        self.input.press_mouse(button);
        self.tick()?;
        self.input.release_mouse(button);
        self.tick()
    }

    /// What the bandit is doing, by his own words.
    fn mode(&self) -> Result<String> {
        let uuid = self.scene().uuid(self.entity(BANDIT)?).context("UUID")?;
        let state = self.sim.script_state(uuid).context("his state")?;
        match field(&state, "mode") {
            Some(StateValue::String(mode)) => Ok(mode.clone()),
            other => anyhow::bail!("unexpected mode {other:?}"),
        }
    }

    fn overlay(&self, name: &str) -> Result<Option<String>> {
        let playback = self.scene().animation_overlay(self.entity(name)?);
        Ok(playback.map(|playback| playback.name.clone()))
    }

    fn clip(&self, name: &str) -> Result<(String, f32)> {
        let playback = self
            .scene()
            .animation(self.entity(name)?)
            .with_context(|| format!("clip of {name}"))?;
        Ok((playback.name.clone(), playback.time))
    }

    /// Ticks until `done`, for at most `seconds` of game time.
    fn until(
        &mut self,
        seconds: f32,
        what: &str,
        mut done: impl FnMut(&mut Self) -> Result<bool>,
    ) -> Result<()> {
        for _ in 0..(seconds * 60.0) as usize {
            if done(self)? {
                return Ok(());
            }
            self.tick()?;
        }
        anyhow::bail!("{what} did not happen in {seconds} s")
    }

    /// The health lost by the next blow of the bandit.
    fn next_blow(&mut self) -> Result<f64> {
        let before = self.health()?;
        self.until(8.0, "a blow of the bandit", |run| {
            run.look_at(BANDIT)?;
            Ok(run.health()? < before)
        })?;
        Ok(before - self.health()?)
    }

    fn strike_until_he_falls(&mut self) -> Result<()> {
        self.until(20.0, "the fall of the bandit", |run| {
            if run.overlay("Player")?.as_deref() != Some("attack") {
                run.look_at(BANDIT)?;
                run.click_mouse(MouseButton::Left)?;
            }
            Ok(run.foe()? == Some(0.0))
        })
    }

    fn check_scripts(&self) -> Result<()> {
        for name in ["Player", "Chase camera", "Alderbrook HUD"] {
            let uuid = self
                .scene()
                .uuid(self.entity(name)?)
                .context("script UUID")?;
            assert!(!self.sim.is_script_faulted(uuid), "{name} script faulted");
        }
        if let Ok(bandit) = self.entity(BANDIT) {
            let uuid = self.scene().uuid(bandit).context("bandit UUID")?;
            assert!(!self.sim.is_script_faulted(uuid), "bandit script faulted");
        }
        Ok(())
    }

    fn check_fallen_bandit(&self) -> Result<()> {
        let bandit = self.entity(BANDIT)?;
        let scene = self.scene();
        assert!(
            scene
                .component::<CharacterController>(bandit)
                .is_some_and(|controller| !controller.enabled)
        );
        assert!(
            scene
                .component::<Interactable>(bandit)
                .is_some_and(|target| target.enabled)
        );
        assert_eq!(self.clip(BANDIT)?.0, "death");
        Ok(())
    }
}

fn open(slots: &tempfile::TempDir) -> Result<(Run, SlotStore)> {
    let project = Project::open(root())?;
    let store = SlotStore::new(slots.path().into(), project.id().into());
    Ok((Run::open(&project, store.clone())?, store))
}

/// A slot of a game at the bandit's meadow with some health left.
fn weakened(run: &mut Run, store: &SlotStore, health: f64) -> Result<()> {
    run.tap(Key::F5)?;
    let mut saved = store.load("quick")?;
    let StateValue::Table(rows) = &mut saved.game_state else {
        anyhow::bail!("Game.state is a table");
    };
    let key = StateValue::String("player_health".into());
    rows.retain(|(name, _)| *name != key);
    rows.push((key, StateValue::Number(health)));
    store.save("quick", None, &saved)?;
    run.tap(Key::F9)?;
    assert_eq!(run.health()?, health);
    Ok(())
}

#[test]
fn village_fight_runs_from_the_club_to_the_search_and_survives_a_slot() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    run.use_target("Mill entrance", 1.2)?;
    run.use_target("Supply chest", 1.30)?;
    let gear = ("player-inventory", "equipment");
    run.transfer(("chest-inventory", "chest"), gear, "club", 4, 1)?;
    run.click("player-inventory", "close-inventory")?;
    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    assert_eq!(run.health()?, FULL);

    // He looks toward the bridge, sees the player and comes.
    run.stand(10.5, -1.0)?;
    let home = run.position(BANDIT)?;
    run.until(4.0, "the chase", |run| {
        Ok(run.position(BANDIT)?.distance(home) > 1.5)
    })?;
    let open_blow = run.next_blow()?;
    assert!((open_blow - 16.0).abs() < 1e-3, "{open_blow}");

    // The club stops most of a blow from the front.
    run.input.press_mouse(MouseButton::Right);
    run.until(2.0, "the block", |run| {
        Ok(run.overlay("Player")?.as_deref() == Some("block"))
    })?;
    let blocked = run.next_blow()?;
    assert!((blocked - open_blow * 0.3).abs() < 1e-3, "{blocked}");
    run.input.release_mouse(MouseButton::Right);
    run.tick()?;
    assert_eq!(run.overlay("Player")?, None);

    // Saved in the middle of the fight: both keep their health, he goes on.
    run.look_at(BANDIT)?;
    run.click_mouse(MouseButton::Left)?;
    run.until(2.0, "a hit", |run| Ok(run.foe()?.is_some()))?;
    let (health, foe) = (run.health()?, run.foe()?);
    assert!(foe.is_some_and(|foe| (foe - (1.0 - 14.0 / 60.0)).abs() < 1e-3));
    run.tap(Key::F5)?;
    drop(run);
    let (mut run, _) = open(&slots)?;
    run.tap(Key::F9)?;
    assert_eq!((run.health()?, run.foe()?), (health, foe));
    assert!(run.next_blow()? > 1.0);

    run.strike_until_he_falls()?;
    run.check_fallen_bandit()?;
    let body = run.position(BANDIT)?;
    let left = run.health()?;
    for _ in 0..120 {
        run.tick()?;
    }
    assert_eq!(run.health()?, left, "the fallen do not strike");
    assert_eq!(run.position(BANDIT)?, body, "the body stays");
    // Nothing is left to bump into.
    let through = Vec3::new(body.x - 1.0, 0.9, body.z);
    let hit = run.sim.physics().raycast(through, Vec3::X, 2.0);
    assert!(hit.is_none(), "{hit:?}");

    run.use_target(BANDIT, 1.1)?;
    assert!(run.widget("chest-inventory", "chest"));
    let bag = run.entity(BANDIT)?;
    let things = |run: &Run| -> Result<Vec<String>> {
        let bag = run
            .scene()
            .component::<Inventory>(bag)
            .context("his things")?;
        Ok(bag.stacks.iter().map(|stack| stack.id.clone()).collect())
    };
    assert_eq!(things(&run)?, ["apple", "ribbon", "short_sword"]);
    run.transfer(("chest-inventory", "chest"), gear, "short_sword", 2, 1)?;
    assert_eq!(things(&run)?, ["apple", "ribbon", "club"]);
    run.click("player-inventory", "close-inventory")?;
    run.tap(Key::F5)?;
    run.check_scripts()?;

    // The state outlives another scene and a new process, without a new fall.
    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    assert_eq!(run.health()?, left);
    run.use_target("Mill exit", -1.32)?;
    run.check_fallen_bandit()?;
    assert!((run.clip(BANDIT)?.1 - 1.2).abs() < 1e-3);
    drop(run);
    let (mut run, _) = open(&slots)?;
    run.tap(Key::F9)?;
    run.check_fallen_bandit()?;
    assert!((run.clip(BANDIT)?.1 - 1.2).abs() < 1e-3);
    assert_eq!(run.health()?, left);
    assert_eq!(
        store.load("quick")?.equipment["player"]["hand_right"].id,
        "short_sword"
    );
    assert!(
        run.scene()
            .component::<Equipment>(run.entity(BANDIT)?)
            .is_some_and(|equipment| equipment.slots.is_empty())
    );
    run.check_scripts()
}

#[test]
fn village_player_falls_and_loads_the_newest_of_all_slots() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    run.stand(10.5, -1.0)?;
    weakened(&mut run, &store, 20.0)?;
    std::thread::sleep(Duration::from_millis(5));
    store.save("later", None, &store.load("quick")?)?;
    // Open panels do not outlive the player.
    run.tap(Key::I)?;
    assert!(run.widget("player-inventory", "player"));
    run.until(20.0, "the fall of the player", |run| {
        Ok(run.health()? == 0.0)
    })?;
    assert_eq!(run.clip("Player")?.0, "death");
    assert_eq!(run.overlay("Player")?, None);
    run.until(3.0, "the last screen", |run| {
        Ok(run.widget("fallen", "load-last"))
    })?;
    assert!(run.widget("fallen", "new-game") && !run.widget("player-inventory", "player"));

    // He has nothing to do with the fallen, and neither walks nor saves.
    let place = run.position("Player")?;
    let before = store.list()?.len();
    run.input.press(Key::W);
    for _ in 0..240 {
        run.tick()?;
        assert_ne!(run.overlay(BANDIT)?.as_deref(), Some("attack"));
    }
    run.input.release(Key::W);
    for key in [Key::Escape, Key::I, Key::Tab, Key::F5] {
        run.tap(key)?;
    }
    run.click_mouse(MouseButton::Left)?;
    assert_eq!(run.overlay("Player")?, None);
    assert!(run.position("Player")?.distance(place) < 0.02);
    assert_eq!(store.list()?.len(), before);
    assert_eq!(store.list()?[0].slot, "later");
    assert!(run.widget("fallen", "load-last"));

    run.click("fallen", "load-last")?;
    assert_eq!(run.health()?, 20.0);
    assert_eq!(run.clip("Player")?.0, "idle");
    assert!(!run.widget("fallen", "load-last"));
    run.check_scripts()?;

    // A new game starts whole.
    run.until(20.0, "another fall", |run| {
        Ok(run.widget("fallen", "new-game"))
    })?;
    run.click("fallen", "new-game")?;
    assert_eq!(run.health()?, FULL);
    assert!(!run.widget("fallen", "new-game"));
    run.check_scripts()
}

#[test]
fn village_clicks_in_panels_do_not_strike_and_controls_come_back() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let quiet = |run: &mut Run| -> Result<()> {
        for button in [MouseButton::Left, MouseButton::Right] {
            run.click_mouse(button)?;
            assert_eq!(run.overlay("Player")?, None);
        }
        Ok(())
    };
    let strikes = |run: &mut Run| -> Result<()> {
        run.tick()?;
        run.click_mouse(MouseButton::Left)?;
        assert_eq!(run.overlay("Player")?.as_deref(), Some("attack"));
        run.until(2.0, "the end of the swing", |run| {
            Ok(run.overlay("Player")?.is_none())
        })
    };
    strikes(&mut run)?;

    run.tap(Key::I)?;
    quiet(&mut run)?;
    run.click("player-inventory", "close-inventory")?;
    strikes(&mut run)?;
    run.tap(Key::Tab)?;
    quiet(&mut run)?;
    run.click("journal", "close-journal")?;
    strikes(&mut run)?;
    run.tap(Key::Escape)?;
    quiet(&mut run)?;
    // The press that chooses Continue is still held when the menu closes.
    run.input.press_mouse(MouseButton::Left);
    run.tick()?;
    run.click("pause", "continue")?;
    run.input.release_mouse(MouseButton::Left);
    for _ in 0..3 {
        run.tick()?;
        assert_eq!(run.overlay("Player")?, None);
    }
    strikes(&mut run)?;
    run.use_target("Elin", 1.05)?;
    quiet(&mut run)?;
    run.tap(Key::Escape)?;
    assert!(run.sim.dialogue().is_none());
    strikes(&mut run)?;

    // An open pack beside the bandit: blows land, and the controls return.
    run.stand(10.5, -1.0)?;
    run.tap(Key::I)?;
    assert!(run.next_blow()? > 1.0);
    assert!(run.widget("player-inventory", "player"));
    run.tap(Key::I)?;
    run.until(2.0, "the flinch to pass", |run| {
        Ok(run.overlay("Player")?.is_none())
    })?;
    let place = run.position("Player")?;
    run.input.press(Key::S);
    for _ in 0..30 {
        run.tick()?;
    }
    run.input.release(Key::S);
    assert!(run.position("Player")?.distance(place) > 0.8);
    strikes(&mut run)?;
    run.check_scripts()
}

#[test]
fn village_player_strikes_on_the_move_and_steps_slower_behind_a_block() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    // The far end of the meadow, out of the bandit's sight.
    run.stand(12.0, 5.0)?;
    let ticks = |run: &mut Run, count: usize| -> Result<f32> {
        let from = run.position("Player")?;
        for _ in 0..count {
            run.tick()?;
        }
        Ok(run.position("Player")?.distance(from))
    };
    run.input.press(Key::S);
    ticks(&mut run, 10)?;
    let free = ticks(&mut run, 20)?;
    run.click_mouse(MouseButton::Left)?;
    let striking = ticks(&mut run, 20)?;
    assert_eq!(run.overlay("Player")?.as_deref(), Some("attack"));
    assert_eq!(run.clip("Player")?.0, "walk", "the legs go on");
    assert!((striking / free - 1.0).abs() < 0.02, "{striking} {free}");
    run.until(2.0, "the end of the swing", |run| {
        Ok(run.overlay("Player")?.is_none())
    })?;
    run.input.press_mouse(MouseButton::Right);
    ticks(&mut run, 10)?;
    let guarding = ticks(&mut run, 20)?;
    assert_eq!(run.overlay("Player")?.as_deref(), Some("block"));
    assert!(guarding < 0.6 * free, "{guarding} {free}");
    run.input.release_mouse(MouseButton::Right);
    run.input.release(Key::S);
    run.check_scripts()
}

#[test]
fn village_blows_stop_at_a_wall_behind_the_back_and_with_the_fighter() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    let home = run.position(BANDIT)?;
    // Behind his back, where he notices nobody.
    let (x, z) = (home.x + 0.8, home.z - 0.8);
    run.stand(x, z)?;
    let wall = run.sim.scene_mut().spawn()?;
    run.sim.scene_mut().set_transform(
        wall,
        Transform {
            position: Vec3::new(home.x + 0.4, 1.0, home.z - 0.4),
            rotation: glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4 * 3.0),
            ..Default::default()
        },
    )?;
    run.sim.scene_mut().set_collider(
        wall,
        ColliderComponent {
            shape: ColliderShape::Cuboid {
                half_extents: Vec3::new(1.5, 1.0, 0.02),
            },
            ..Default::default()
        },
    )?;
    run.tick()?;
    let swing = |run: &mut Run| -> Result<()> {
        run.click_mouse(MouseButton::Left)?;
        assert_eq!(run.overlay("Player")?.as_deref(), Some("attack"));
        run.until(2.0, "the end of the swing", |run| {
            Ok(run.overlay("Player")?.is_none())
        })
    };
    run.look_at(BANDIT)?;
    run.tick()?;
    swing(&mut run)?;
    assert_eq!(run.foe()?, None, "a wall is between them");
    run.sim.scene_mut().despawn_recursive(wall)?;
    // Near enough, but not in front.
    let aside = home - run.position("Player")?;
    run.look_along(Vec3::new(aside.z, 0.0, -aside.x))?;
    run.tick()?;
    swing(&mut run)?;
    assert_eq!(run.foe()?, None, "he is at the side");
    // A fist from behind lands once and wakes him.
    run.look_at(BANDIT)?;
    run.tick()?;
    swing(&mut run)?;
    let foe = run.foe()?.context("the blow landed")?;
    assert!((foe - (1.0 - 5.0 / 60.0)).abs() < 1e-3, "{foe}");
    run.until(2.0, "the bandit turning around", |run| {
        Ok(run.overlay(BANDIT)?.as_deref() == Some("attack"))
    })?;

    // One blow away from falling: the player swings first and falls first.
    weakened(&mut run, &store, 1.0)?;
    run.until(8.0, "his swing", |run| {
        run.look_at(BANDIT)?;
        let time = run.scene().animation_overlay(run.entity(BANDIT)?);
        Ok(time.is_some_and(|now| now.name == "attack" && now.time > 0.3))
    })?;
    let untouched = run.foe()?;
    run.click_mouse(MouseButton::Left)?;
    assert_eq!(run.overlay("Player")?.as_deref(), Some("attack"));
    run.until(
        1.0,
        "the fall of the player",
        |run| Ok(run.health()? == 0.0),
    )?;
    assert_eq!(run.overlay("Player")?, None);
    for _ in 0..60 {
        run.tick()?;
    }
    assert_eq!(run.foe()?, untouched, "the fallen do not finish their blow");
    run.check_scripts()
}

#[test]
fn village_bandit_turns_back_at_the_bridge_and_forgets_a_player_in_the_mill() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.position(BANDIT)?;
    run.stand(9.6, -1.5)?;
    run.until(4.0, "the chase", |run| {
        Ok(run.position(BANDIT)?.distance(home) > 1.5)
    })?;
    // Across the brook: he comes over the bridge, but not far from his place.
    run.stand(4.6, -1.5)?;
    let (mut lowest, mut farthest) = (f32::MAX, f32::MAX);
    run.until(20.0, "the way back", |run| {
        let at = run.position(BANDIT)?;
        lowest = lowest.min(at.y);
        farthest = farthest.min(at.x);
        Ok(run.mode()? == "return")
    })?;
    assert!(farthest < 9.0, "he has not reached the bridge: {farthest}");
    assert!(farthest > 5.0, "he went too far: {farthest}");
    assert!(lowest > 0.8, "he stays out of the water: {lowest}");

    // A door in the middle of a chase.
    run.stand(10.5, -1.0)?;
    run.until(12.0, "another chase", |run| {
        Ok(run.position(BANDIT)?.distance(run.position("Player")?) < 3.0)
    })?;
    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    for _ in 0..30 {
        run.tick()?;
    }
    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    run.until(20.0, "his return", |run| {
        Ok(run.position(BANDIT)?.distance(home) < 0.4 && run.clip(BANDIT)?.0 == "idle")
    })?;
    assert_eq!(run.health()?, FULL);
    run.check_scripts()
}
