//! Shooting with the bow.
use engine_scene::ItemStack;

use super::*;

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

    fn named(&self, name: &str) -> Vec<Entity> {
        let scene = self.scene();
        let named = |&entity: &Entity| {
            scene
                .component::<Tag>(entity)
                .is_some_and(|tag| tag.0 == name)
        };
        scene.roots().iter().copied().filter(named).collect()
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
