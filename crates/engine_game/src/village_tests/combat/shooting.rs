//! Fights from afar: with the bow, against it, and with magic.
use engine_scene::ItemStack;

use super::*;

const ARCHER: &str = "Bandit archer";
const SENSITIVITY: f32 = 0.002 * 0.125;
const GEAR: (&str, &str) = ("player-inventory", "equipment");

impl Run {
    /// From the mill chest: the bow in the hand, the arrows in the pack.
    fn take_the_bow(&mut self) -> Result<()> {
        self.use_target("Mill entrance", 1.2)?;
        self.use_target("Supply chest", 1.30)?;
        let chest = ("chest-inventory", "chest");
        self.transfer(chest, GEAR, "bow", 5, 1)?;
        self.transfer(chest, ("player-inventory", "player"), "arrow", 5, 24)?;
        self.click("player-inventory", "close-inventory")?;
        self.use_target("Mill exit", -1.32)?;
        assert_eq!(self.player_items("arrow"), 24);
        assert!(self.shows("Arrows: 24"));
        Ok(())
    }

    fn shows(&self, text: &str) -> bool {
        self.sim.presentation().model.panels().iter().any(|panel| {
            panel
                .widgets()
                .iter()
                .any(|widget| format!("{widget:?}").contains(text))
        })
    }

    fn mana(&self) -> Result<f64> {
        let state = self.sim.game_state_snapshot()?;
        Ok(number(field(&state, "player_mana")).unwrap_or(FULL))
    }

    /// Bring the middle of the screen to a point, as far as one frame does.
    fn aim_at(&mut self, point: Vec3) -> Result<()> {
        let camera = self.entity("Chase camera")?;
        let pose = *self
            .scene()
            .component::<Transform>(camera)
            .context("camera transform")?;
        let (yaw, pitch, _) = pose.rotation.to_euler(EulerRot::YXZ);
        let to = point - pose.position;
        let turn = (yaw - (-to.x).atan2(-to.z) + TAU * 1.5).rem_euclid(TAU) - TAU / 2.0;
        let rise = pitch - to.y.atan2(to.x.hypot(to.z));
        self.input
            .add_mouse_delta(Vec2::new(turn, rise) / SENSITIVITY);
        Ok(())
    }

    /// Draw, keep the crosshair on a point that may move, and let go.
    fn shoot_at(&mut self, seconds: f32, point: impl Fn(&Self) -> Result<Vec3>) -> Result<()> {
        self.until(3.0, "lowering the bow", |run| {
            Ok(run.overlay("Player")?.is_none())
        })?;
        self.input.press_mouse(MouseButton::Left);
        for _ in 0..(seconds * 60.0) as usize {
            let point = point(self)?;
            self.aim_at(point)?;
            self.tick()?;
        }
        self.input.release_mouse(MouseButton::Left);
        self.tick()
    }

    fn throw_fire_at(&mut self, point: impl Fn(&Self) -> Result<Vec3>) -> Result<()> {
        self.until(3.0, "lowering the hand", |run| {
            Ok(run.overlay("Player")?.is_none())
        })?;
        self.input.press(Key::Q);
        for _ in 0..30 {
            let point = point(self)?;
            self.aim_at(point)?;
            self.tick()?;
        }
        self.input.release(Key::Q);
        self.tick()
    }

    fn named(&self, name: &str) -> Vec<Entity> {
        let scene = self.scene();
        let named = |&entity: &Entity| {
            scene
                .component::<Tag>(entity)
                .is_some_and(|tag| tag.0 == name)
        };
        scene.roots().iter().copied().filter(named).collect()
    }

    fn check_fallen(&self, name: &str) -> Result<()> {
        let entity = self.entity(name)?;
        let scene = self.scene();
        let controller = scene.component::<CharacterController>(entity);
        assert!(controller.is_some_and(|controller| !controller.enabled));
        let target = scene.component::<Interactable>(entity);
        assert!(target.is_some_and(|target| target.enabled));
        assert_eq!(self.clip(name)?.0, "death");
        let uuid = scene.uuid(entity).context("UUID")?;
        assert!(!self.sim.is_script_faulted(uuid), "{name} script faulted");
        Ok(())
    }

    fn check_player(&self) -> Result<()> {
        for name in ["Player", "Chase camera", "Alderbrook HUD"] {
            let uuid = self.scene().uuid(self.entity(name)?).context("UUID")?;
            assert!(!self.sim.is_script_faulted(uuid), "{name} script faulted");
        }
        Ok(())
    }
}

#[test]
fn village_archer_falls_to_his_own_weapon_and_is_searched() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    run.take_the_bow()?;
    run.stand(-7.0, -13.0)?;
    let home = run.position(ARCHER)?;
    run.until(3.0, "the draw of the archer", |run| {
        Ok(run.overlay(ARCHER)?.as_deref() == Some("draw"))
    })?;
    // It takes him more than a second: a sign to step aside.
    let mut warned = 0;
    run.until(4.0, "his shot", |run| {
        warned += 1;
        Ok(!run.named("Arrow").is_empty())
    })?;
    assert!(warned > 60, "{warned}");
    // Saved while his arrow is in the air.
    run.tap(Key::F5)?;
    assert_eq!(run.health()?, FULL);
    let wound = |run: &mut Run| -> Result<f64> {
        let before = run.health()?;
        run.until(6.0, "a hit of the archer", |run| Ok(run.health()? < before))?;
        Ok(before - run.health()?)
    };
    let open_shot = wound(&mut run)?;
    assert!((open_shot - 17.6).abs() < 0.1, "{open_shot}");
    run.tap(Key::F9)?;
    assert_eq!((run.health()?, run.named("Arrow").len()), (FULL, 1));
    let again = wound(&mut run)?;
    assert!((again - open_shot).abs() < 1e-3, "{again}");

    // The bow itself stops a part of it from the front.
    run.look_at(ARCHER)?;
    run.input.press_mouse(MouseButton::Right);
    let blocked = wound(&mut run)?;
    assert!((blocked - open_shot * 0.7).abs() < 0.1, "{blocked}");
    run.input.release_mouse(MouseButton::Right);
    run.tick()?;

    // Full shots: two and a bit for his health of 45.
    let mut shots = 0;
    while run.foe()? != Some(0.0) {
        shots += 1;
        assert!(shots <= 6, "he does not fall: {:?}", run.foe()?);
        run.shoot_at(1.0, |run| Ok(run.position(ARCHER)? + Vec3::Y * 0.3))?;
        for _ in 0..40 {
            run.tick()?;
        }
        if shots == 1 {
            let left = run.foe()?.context("the first shot hits")?;
            assert!((left - (1.0 - 22.0 / 45.0)).abs() < 1e-3, "{left}");
            assert!(run.shows("let go to shoot"));
        }
    }
    assert!(run.health()? > 0.0);
    assert_eq!(run.player_items("arrow"), 24 - shots);
    assert!(run.position(ARCHER)?.distance(home) < 9.0);
    run.check_fallen(ARCHER)?;

    run.use_target(ARCHER, 1.1)?;
    let bag = run.entity(ARCHER)?;
    let things = |run: &Run, id: &str| -> Result<u32> {
        let bag = run.scene().component::<Inventory>(bag);
        Ok(item_count(&*bag.context("his things")?, id))
    };
    assert_eq!(things(&run, "bow")?, 1);
    let left = things(&run, "arrow")?;
    assert!((1..12).contains(&left), "{left} arrows left");
    let (chest, pack) = (("chest-inventory", "chest"), ("player-inventory", "player"));
    run.transfer(chest, pack, "arrow", 0, left)?;
    assert_eq!(things(&run, "arrow")?, 0);
    run.click("player-inventory", "close-inventory")?;
    run.tap(Key::F5)?;
    let health = run.health()?;
    run.check_player()?;
    drop(run);

    let (mut run, _) = open(&slots)?;
    run.tap(Key::F9)?;
    run.check_fallen(ARCHER)?;
    assert_eq!(run.health()?, health);
    assert_eq!(run.player_items("arrow"), 24 - shots + left);
    run.check_player()
}

#[test]
fn village_archer_goes_home_and_shoots_neither_through_walls_nor_neighbors() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    let home = run.position(ARCHER)?;
    run.stand(-7.0, -13.0)?;
    run.until(3.0, "the draw of the archer", |run| {
        Ok(run.overlay(ARCHER)?.as_deref() == Some("draw"))
    })?;
    // A wall between them before he shoots: the arrow stays with him.
    let wall = run.sim.scene_mut().spawn()?;
    let (archer, player) = (run.position(ARCHER)?, run.position("Player")?);
    let way = player - archer;
    let scene = run.sim.scene_mut();
    scene.set_collider(wall, ColliderComponent::default())?;
    scene.set_transform(
        wall,
        Transform {
            position: 0.5 * (archer + player),
            rotation: glam::Quat::from_rotation_y(way.x.atan2(way.z)),
            scale: Vec3::new(6.0, 5.0, 0.2),
        },
    )?;
    for _ in 0..90 {
        run.tick()?;
        assert!(run.named("Arrow").is_empty(), "he shot at the wall");
    }
    run.sim.scene_mut().despawn_recursive(wall)?;

    // Out of his reach he loses interest and comes back to his place.
    run.stand(20.0, 30.0)?;
    run.until(30.0, "his way home", |run| {
        let (there, mode) = (run.position(ARCHER)?, run.archer_mode()?);
        Ok(mode == "guard" && there.distance(home) < 0.6)
    })?;
    assert_eq!(run.health()?, FULL);
    run.check_player()
}

impl Run {
    fn archer_mode(&self) -> Result<String> {
        let uuid = self.scene().uuid(self.entity(ARCHER)?).context("UUID")?;
        let state = self.sim.script_state(uuid).context("his state")?;
        match field(&state, "mode") {
            Some(StateValue::String(mode)) => Ok(mode.clone()),
            other => anyhow::bail!("unexpected mode {other:?}"),
        }
    }
}

#[test]
fn village_fire_beats_the_bandit_and_healing_costs_mana() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    // Behind his back.
    run.stand(15.0, -9.0)?;
    // At full health nothing is healed and nothing is spent.
    run.tap(Key::R)?;
    assert_eq!((run.overlay("Player")?, run.mana()?), (None, FULL));

    // A block does not stop the fire: he burns however he stands.
    run.throw_fire_at(|run| run.position(BANDIT))?;
    run.until(2.0, "the fire", |run| Ok(run.foe()?.is_some()))?;
    assert_eq!(run.foe()?, Some(0.5));
    let mana = run.mana()?;
    assert!((75.0..79.0).contains(&mana), "{mana}");
    assert_eq!(run.health()?, FULL, "far enough from the flames");

    // He comes; the wound is healed for more mana.
    run.next_blow()?;
    let (health, mana) = (run.health()?, run.mana()?);
    run.until(2.0, "a moment to heal", |run| {
        Ok(run.overlay("Player")?.is_none())
    })?;
    run.tap(Key::R)?;
    run.until(2.0, "the healing", |run| Ok(run.mana()? < mana - 30.0))?;
    assert!(run.health()? > health - 16.1 && run.health()? > health);
    let spent = mana + 4.0 * 1.0 - run.mana()?;
    assert!((36.0..44.5).contains(&spent), "{spent}");
    // The state survives a slot; an older slot starts with all the mana.
    run.tap(Key::F5)?;
    let mana = run.mana()?;
    run.tap(Key::F9)?;
    assert!((run.mana()? - mana).abs() < 0.2);

    // From a distance again. Now he falls.
    run.stand(15.0, -9.0)?;
    run.until(20.0, "his fall", |run| {
        if run.foe()? != Some(0.0) && run.overlay("Player")?.is_none() && run.mana()? >= 25.0 {
            run.throw_fire_at(|run| run.position(BANDIT))?;
        }
        Ok(run.foe()? == Some(0.0))
    })?;
    run.check_fallen_bandit()?;

    run.tap(Key::F5)?;
    let mut saved = store.load("quick")?;
    if let StateValue::Table(rows) = &mut saved.game_state {
        rows.retain(|(name, _)| *name != StateValue::String("player_mana".into()));
    }
    store.save("quick", None, &saved)?;
    run.tap(Key::F9)?;
    assert_eq!(run.mana()?, FULL);
    run.check_player()
}

#[test]
fn village_fire_stops_at_a_wall_and_needs_mana() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    // A wall one meter in front of the bandit, whom nobody has met yet.
    let bandit = run.position(BANDIT)?;
    let wall = run.sim.scene_mut().spawn()?;
    let scene = run.sim.scene_mut();
    scene.set_collider(wall, ColliderComponent::default())?;
    let place = Transform {
        position: bandit + Vec3::Z,
        scale: Vec3::new(4.0, 6.0, 0.2),
        ..Default::default()
    };
    scene.set_transform(wall, place)?;
    run.stand(bandit.x, bandit.z + 7.0)?;
    let mana = |run: &Run| run.mana();
    for left in [75.0, 50.0, 25.0, 0.0] {
        if left == 50.0 {
            // Pressed and let go between two frames.
            run.input.press(Key::Q);
            run.input.release(Key::Q);
            run.until(1.0, "the throw", |run| Ok(run.mana()? < 75.0))?;
        } else {
            run.throw_fire_at(|_| Ok(bandit))?;
        }
        let next = mana(&run)?;
        assert!(next >= left, "{next}");
        run.until(2.0, "the flash", |run| {
            Ok(!run.named("Fire burst").is_empty())
        })?;
        run.until(3.0, "the end of the flash", |run| {
            Ok(run.named("Fire burst").is_empty())
        })?;
    }
    assert_eq!(run.foe()?, None, "the wall keeps the fire away");
    // The mana came back a little, but not enough for one more.
    run.until(1.0, "an empty hand", |run| {
        Ok(run.overlay("Player")?.is_none())
    })?;
    let empty = run.mana()?;
    assert!(empty > 5.0);
    if empty < 25.0 {
        run.input.press(Key::Q);
        run.tick()?;
        run.tick()?;
        assert_eq!(run.overlay("Player")?, None);
        assert!(run.shows("Not enough mana"));
        run.input.release(Key::Q);
        run.tick()?;
        assert!(run.mana()? >= empty);
    }
    run.check_player()
}

#[test]
fn village_shots_leave_from_the_hands_of_a_walking_player() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    run.take_the_bow()?;
    run.stand(-4.0, 14.0)?;
    for name in ["Arrow", "Fire"] {
        let before = run.position("Player")?;
        run.input.press(Key::W);
        match name {
            "Arrow" => run.input.press_mouse(MouseButton::Left),
            _ => run.input.press(Key::Q),
        }
        for _ in 0..90 {
            run.tick()?;
        }
        run.input.release_mouse(MouseButton::Left);
        run.input.release(Key::Q);
        run.until(0.5, "the shot", |run| Ok(!run.named(name).is_empty()))?;
        run.input.release(Key::W);
        let player = run.position("Player")?;
        assert!(player.distance(before) > 1.5, "{player} {before}");

        // Its script starts in the next frame.
        run.tick()?;
        let shot = run.named(name)[0];
        let uuid = run.scene().uuid(shot).context("UUID")?;
        let state = run.sim.script_state(uuid).context("its state")?;
        let flight = field(&state, "flight").context("in flight")?;
        let [x, y, z] = ["x", "y", "z"].map(|axis| number(field(flight, axis)));
        let from = Vec3::new(
            x.context("x")? as f32,
            y.context("y")? as f32,
            z.context("z")? as f32,
        );
        let hands = from - player;
        assert!(hands.length() < 0.8 && hands.y > 0.2, "{name}: {hands}");
        run.until(3.0, "the end of the shot", |run| {
            Ok(run.overlay("Player")?.is_none())
        })?;
    }
    run.check_player()
}

#[test]
fn village_arrow_flies_between_the_rails_of_the_fence_and_sticks_in_them() -> Result<()> {
    const FENCE: f32 = 11.4;
    let slots = tempfile::tempdir()?;
    let (mut run, _) = open(&slots)?;
    run.take_the_bow()?;
    // From the bridge, with the bandit out of the way.
    let bandit = run.entity(BANDIT)?;
    run.sim.scene_mut().despawn_recursive(bandit)?;
    run.stand(9.0, -7.0)?;
    let mut landed = Vec::new();
    for height in [0.43, 0.59] {
        run.shoot_at(1.0, |_| Ok(Vec3::new(FENCE, height, -7.35)))?;
        run.until(3.0, "the landing", |run| {
            Ok(run.named("Arrow").len() > landed.len())
        })?;
        for _ in 0..60 {
            run.tick()?;
        }
        let arrow = *run.named("Arrow").last().context("the arrow")?;
        landed.push(run.scene().world_position_now(arrow).context("its place")?);
    }
    assert!(landed[0].x > FENCE + 0.3 && landed[0].y < 0.2, "{landed:?}");
    assert!((landed[1].x - FENCE).abs() < 0.08, "{landed:?}");
    assert!((0.53..0.65).contains(&landed[1].y), "{landed:?}");
    run.check_player()
}

#[test]
fn village_bow_shoots_only_what_the_player_lets_go() -> Result<()> {
    let slots = tempfile::tempdir()?;
    let (mut run, store) = open(&slots)?;
    run.take_the_bow()?;
    // The far end of the meadow, away from everybody.
    run.stand(12.0, 6.0)?;
    let ground = |run: &Run| Ok(run.position("Player")? + Vec3::new(0.0, -0.9, 8.0));
    let drawn = |run: &mut Run| -> Result<()> {
        run.until(2.0, "a lowered bow", |run| {
            Ok(run.overlay("Player")?.is_none())
        })?;
        run.input.press_mouse(MouseButton::Left);
        run.until(2.0, "a full draw", |run| {
            Ok(run.overlay("Player")?.as_deref() == Some("shoot"))
        })?;
        assert_eq!(run.named("Nocked arrow").len(), 1);
        assert!(run.widget_image("ui/crosshair.png"));
        Ok(())
    };
    let nothing = |run: &mut Run| -> Result<()> {
        for _ in 0..40 {
            run.tick()?;
        }
        assert_eq!(run.overlay("Player")?, None);
        assert_eq!(run.player_items("arrow"), 24);
        assert!(run.named("Arrow").is_empty() && run.named("Nocked arrow").is_empty());
        assert!(!run.widget_image("ui/crosshair.png"));
        Ok(())
    };
    // Cancelled with the other button.
    drawn(&mut run)?;
    run.input.press_mouse(MouseButton::Right);
    run.tick()?;
    run.input.release_mouse(MouseButton::Left);
    run.tick()?;
    run.input.release_mouse(MouseButton::Right);
    nothing(&mut run)?;
    // A click so quick that it begins and ends between two frames.
    drawn(&mut run)?;
    run.input.press_mouse(MouseButton::Right);
    run.input.release_mouse(MouseButton::Right);
    run.tick()?;
    run.input.release_mouse(MouseButton::Left);
    nothing(&mut run)?;
    // Let go in the menu, in the inventory, and in another window.
    drawn(&mut run)?;
    run.tap(Key::Escape)?;
    run.input.release_mouse(MouseButton::Left);
    run.tick()?;
    run.click("pause", "continue")?;
    nothing(&mut run)?;
    drawn(&mut run)?;
    run.tap(Key::I)?;
    run.input.release_mouse(MouseButton::Left);
    run.tick()?;
    run.click("player-inventory", "close-inventory")?;
    nothing(&mut run)?;
    drawn(&mut run)?;
    run.sim.presentation_mut().focus_lost = true;
    run.input.reset();
    run.tick()?;
    run.click("pause", "continue")?;
    nothing(&mut run)?;
    // Hardly drawn.
    run.shoot_at(0.12, ground)?;
    nothing(&mut run)?;

    // A slower arrow for a weaker draw: it falls nearer.
    run.shoot_at(0.45, |run| Ok(run.position("Player")? + Vec3::Z * 30.0))?;
    run.shoot_at(1.0, |run| Ok(run.position("Player")? + Vec3::Z * 30.0))?;
    assert_eq!(run.player_items("arrow"), 22);

    // An arrow in the ground is taken back.
    run.shoot_at(1.0, ground)?;
    for _ in 0..200 {
        run.tick()?;
    }
    let count = run.named("Arrow").len();
    assert_eq!((count, run.player_items("arrow")), (3, 21));
    let near = |run: &Run, entity: &Entity| -> Result<f32> {
        let place = run
            .scene()
            .world_position_now(*entity)
            .context("an arrow")?;
        Ok(place.distance(ground(run)?))
    };
    for arrow in run.named("Arrow") {
        if near(&run, &arrow)? > 1.0 {
            run.sim.scene_mut().despawn_recursive(arrow)?;
        }
    }
    assert_eq!(run.named("Arrow").len(), 1, "one is where the player aimed");
    run.use_target("Arrow", 1.2)?;
    assert_eq!(
        (run.named("Arrow").len(), run.player_items("arrow")),
        (0, 22)
    );

    // Many arrows later: the oldest one is gone, and then the quiver is empty.
    run.tap(Key::F5)?;
    let mut saved = store.load("quick")?;
    let pack = saved.inventories.get_mut("player").context("the pack")?;
    pack.stacks.retain(|stack| stack.id != "arrow");
    for count in [30, 2] {
        pack.stacks.push(ItemStack {
            id: "arrow".into(),
            count,
            state: None,
        });
    }
    store.save("quick", None, &saved)?;
    run.tap(Key::F9)?;
    let mut first = None;
    for shot in 0..32 {
        run.shoot_at(0.4, ground)?;
        run.until(3.0, "the landing", |run| {
            Ok(run.named("Arrow").len() >= (shot + 1).min(30))
        })?;
        first = first.or_else(|| run.named("Arrow").first().copied());
    }
    for _ in 0..60 {
        run.tick()?;
    }
    assert_eq!(run.named("Arrow").len(), 30);
    assert!(
        !run.named("Arrow")
            .contains(&first.context("the first arrow")?)
    );
    assert!(run.shows("Arrows: 0"));
    run.click_mouse(MouseButton::Left)?;
    assert_eq!(run.overlay("Player")?, None, "nothing to draw the bow for");
    run.check_player()
}

impl Run {
    fn widget_image(&self, path: &str) -> bool {
        self.shows(path)
    }
}
