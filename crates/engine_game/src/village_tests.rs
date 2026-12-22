//! Exercise the published project with the same interaction and UI events as a host.
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_core::{InputState, Key};
use engine_gameplay::{Fact, JournalContent, JournalStatus, SlotStore};
use engine_project::Project;
use engine_scene::{
    BoneAttachment, ComponentRegistry, DeserializeContext, Entity, Inventory, Scene, SceneFile,
    Transform,
};
use engine_ui::{EquipmentOrigin, ItemTransfer, UiEvent};
use glam::{EulerRot, Vec2, Vec3};

use crate::Simulation;

mod combat;
#[path = "../examples/support/village.rs"]
mod village;

const TICK: Duration = Duration::from_nanos(16_666_667);
const NOTE: &str = "Верстак слева от мешков.\nBring the weight back to Elin.";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/village")
}

#[test]
fn village_project_is_independent_and_matches_generator() -> Result<()> {
    // Match the exporters' and the --check entry point's project validators.
    let project = Project::open(root())?;
    assert_eq!(project.id(), "village");
    let report = engine_localization::validate_project_ui(
        project.root(),
        project.languages(),
        project.default_language(),
    );
    assert!(report.is_ok(), "{:#?}", report.diagnostics());
    let dialogue = crate::validate_dialogue_project(&project);
    let navigation = crate::validate_navigation_project(&project);
    let terrain = crate::validate_terrain_project(&project);
    let items = crate::validate_item_project(&project);
    assert!(dialogue.is_empty(), "{dialogue:#?}");
    assert!(navigation.is_empty(), "{navigation:#?}");
    assert!(terrain.is_empty(), "{terrain:#?}");
    assert!(items.is_empty(), "{items:#?}");
    for (path, scene) in village::build(project.assets_root())? {
        assert_eq!(
            scene.to_ron()?.as_bytes(),
            fs::read(project.assets_root().join(path))?,
            "regenerate {path} with write_village",
        );
    }
    Ok(())
}

#[test]
fn village_terrain_is_flat_along_resident_routes() -> Result<()> {
    let project = Project::open(root())?;
    let mut assets = AssetServer::with_root(project.assets_root())?;
    let scene = SceneFile::read(&assets.root().join(village::STREET))?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    let terrain = assets
        .terrain(&"terrains/alderbrook.terrain.ron".parse()?)
        .context("Alderbrook terrain must be loaded with the street")?;
    assert_eq!(terrain.info.size, 513);
    assert!((terrain.info.step - 0.5).abs() < f32::EPSILON);
    assert_eq!(terrain.info.layers.len(), 4);
    let mut checked_edges = 0;
    scene.visit_waypoints(|_, _, waypoint, p| {
        for &link in &waypoint.links {
            let neighbor = scene.entity_by_uuid(link).expect("validated waypoint link");
            let q = scene
                .world_position_now(neighbor)
                .expect("waypoint has a transform");
            checked_edges += 1;
            for step in 0..=8 {
                let point = p.lerp(q, step as f32 / 8.0);
                let height = terrain
                    .height_at(point.x, point.z)
                    .expect("resident route is within the terrain");
                assert!(height.abs() < 1e-4, "{}: {point:?}", waypoint.name);
            }
        }
    });
    assert!(checked_edges >= 10);
    assert!(terrain.height_at(7.6, 8.0).context("brook bed")? < -0.75);
    assert!(terrain.height_at(-32.0, -25.0).context("western hill")? > 6.0);
    Ok(())
}

struct Run {
    sim: Simulation,
    assets: AssetServer,
    input: InputState<Key>,
}

impl Run {
    fn open(project: &Project, store: SlotStore) -> Result<Self> {
        let mut assets = AssetServer::with_root(project.assets_root())?;
        let path = project.startup_scene().clone();
        let scene = SceneFile::read(&assets.root().join(path.to_string()))?.into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )?;
        let mut sim = Simulation::for_project_with_slots(scene, project, Some(path), store);
        sim.require_runtime_camera();
        let mut run = Self {
            sim,
            assets,
            input: InputState::default(),
        };
        run.tick()?;
        Ok(run)
    }

    fn tick(&mut self) -> Result<()> {
        self.sim
            .tick_project_with_input(TICK, &mut self.assets, &mut self.input)?;
        Ok(())
    }

    fn tap(&mut self, key: Key) -> Result<()> {
        self.input.press(key);
        self.tick()?;
        self.input.release(key);
        self.tick()
    }

    fn scene(&self) -> &Scene {
        self.sim.scene()
    }

    fn entity(&self, name: &str) -> Result<Entity> {
        self.scene()
            .find_by_name(name)
            .and_then(|uuid| self.scene().entity_by_uuid(uuid))
            .with_context(|| format!("No village entity {name}"))
    }

    fn use_target(&mut self, name: &str, from_z: f32) -> Result<()> {
        let target = self
            .scene()
            .world_position_now(self.entity(name)?)
            .context("target position")?;
        let player = self.entity("Player")?;
        let pose = *self
            .scene()
            .component::<Transform>(player)
            .context("player transform")?;
        self.sim.scene_mut().set_transform(
            player,
            Transform {
                position: Vec3::new(target.x, 0.91, target.z + from_z),
                ..pose
            },
        )?;
        self.sim.scene_mut().mark_physics_teleport(player)?;
        let camera = self.entity("Chase camera")?;
        let (yaw, _, _) = self
            .scene()
            .component::<Transform>(camera)
            .context("camera transform")?
            .rotation
            .to_euler(EulerRot::YXZ);
        let forward = if from_z < 0.0 {
            std::f32::consts::PI
        } else {
            0.0
        };
        self.input
            .add_mouse_delta(Vec2::new((yaw - forward) / (0.002 * 0.125), 0.0));
        self.tick()?;
        assert_eq!(
            self.sim
                .interaction_target()
                .map(|selected| selected.target),
            self.scene().uuid(self.entity(name)?),
            "camera must be able to target {name}",
        );
        self.tap(Key::E)?;
        Ok(())
    }

    fn widget(&self, panel_id: &str, widget: &str) -> bool {
        self.sim.presentation().model.panels().iter().any(|panel| {
            panel.id == panel_id && panel.widgets().iter().any(|w| w.id() == Some(widget))
        })
    }

    fn ui(&mut self, panel_id: &str, widget: &str, event: UiEvent) -> Result<()> {
        assert!(self.widget(panel_id, widget), "missing {panel_id}/{widget}");
        let panel = self
            .sim
            .presentation()
            .model
            .panels()
            .iter()
            .find(|panel| panel.id == panel_id)
            .context("visible village panel")?;
        let id = panel.widget_id(widget);
        self.sim.presentation_mut().events.insert(id, event);
        self.tick()?;
        self.tick()
    }

    fn click(&mut self, panel: &str, widget: &str) -> Result<()> {
        self.ui(panel, widget, UiEvent::Click)
    }

    fn player_items(&self, id: &str) -> u32 {
        self.sim
            .game_inventory("player")
            .map_or(0, |inventory| item_count(inventory, id))
    }

    fn chest_items(&self, id: &str) -> Result<u32> {
        let chest = self
            .scene()
            .component::<Inventory>(self.entity("Supply chest")?)
            .context("authored chest inventory")?;
        Ok(item_count(&chest, id))
    }

    fn transfer(
        &mut self,
        from: (&str, &str),
        to: (&str, &str),
        id: &str,
        index: usize,
        count: u32,
    ) -> Result<()> {
        let find = |(panel_id, widget_id)| {
            self.sim
                .presentation()
                .model
                .panels()
                .iter()
                .find(|panel| panel.id == panel_id)
                .map(|panel| panel.widget_id(widget_id))
                .context("visible inventory grid")
        };
        let slot = || match id {
            "straw_hat" => Ok("head".to_owned()),
            "lantern" | "club" | "short_sword" => Ok("hand_right".to_owned()),
            "satchel" => Ok("back".to_owned()),
            _ => anyhow::bail!("no equipment slot for {id}"),
        };
        let equipment_source = if from.1 == "equipment" {
            Some(EquipmentOrigin {
                entity: self
                    .scene()
                    .uuid(self.entity("Player")?)
                    .context("player UUID")?,
                slot: slot()?,
            })
        } else {
            None
        };
        let equipment_target = (to.1 == "equipment").then(slot).transpose()?;
        let event = UiEvent::ItemTransfer(Box::new(ItemTransfer {
            from: find(from)?,
            to: find(to)?,
            item_id: id.into(),
            index,
            count,
            equipment_source,
            equipment_target,
        }));
        self.ui(from.0, from.1, event)
    }

    fn check_node(&self, node: &str) {
        assert_eq!(
            self.sim.dialogue().map(|state| state.node.as_str()),
            Some(node)
        );
    }

    fn check_scene(&self, path: &str) {
        assert_eq!(
            self.sim.active_scene().map(ToString::to_string).as_deref(),
            Some(path)
        );
    }

    fn fact(&self, key: &str, value: &Fact) -> Result<()> {
        assert_eq!(self.sim.facts().get(key)?, Some(value), "{key}");
        Ok(())
    }

    fn journal(&self, keys: &[&str], status: JournalStatus) {
        assert_eq!(
            self.sim.journal().groups().collect::<Vec<_>>(),
            [("mill-bell", status)]
        );
        let entries = self
            .sim
            .journal()
            .entries(Some("mill-bell"))
            .collect::<Vec<_>>();
        let actual_keys = entries
            .iter()
            .filter_map(|entry| match &entry.content {
                JournalContent::Game { key, .. } => Some(key.as_str()),
                JournalContent::Note(_) => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actual_keys.as_slice(), keys);
    }

    fn check_note(&self) {
        assert!(matches!(
            &self.sim.journal().all_entries()[0].content,
            JournalContent::Game { edited: Some(edit), .. } if edit == NOTE
        ));
    }
}

fn item_count(inventory: &Inventory, id: &str) -> u32 {
    inventory
        .stacks
        .iter()
        .filter(|stack| stack.id == id)
        .map(|stack| stack.count)
        .sum()
}

#[test]
fn village_quest_restores_reputation_journal_dialogue_and_interior() -> Result<()> {
    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let store = SlotStore::new(slots.path().into(), project.id().into());
    let mut run = Run::open(&project, store.clone())?;
    assert_eq!(run.sim.presentation().game_title(), Some("Alderbrook"));
    assert!(run.sim.journal().all_entries().is_empty());

    run.use_target("Elin", 1.05)?;
    run.check_node("greet");
    run.click("dialogue:greet", "next")?;
    run.click("dialogue:hub", "choice-insult")?;
    run.fact("village.reputation", &Fact::Number(-1.0))?;
    run.click("dialogue:insult", "next")?;
    assert!(!run.widget("dialogue:hub", "choice-bell"));
    assert!(run.widget("dialogue:hub", "choice-refusal"));
    run.click("dialogue:hub", "choice-goodbye")?;

    run.use_target("Repair the sign", 1.10)?;
    run.fact("village.reputation", &Fact::Number(1.0))?;
    assert!(run.scene().find_by_name("Repair the sign").is_none());
    run.use_target("Elin", 1.05)?;
    run.check_node("greet_again");
    run.click("dialogue:greet_again", "next")?;
    run.click("dialogue:hub", "choice-bell")?;
    run.check_node("briefing");
    run.fact("bell.briefed", &Fact::Bool(true))?;
    let briefing = "journal-bell-briefing";
    let pickup = "journal-bell-weight";
    let ending = "journal-bell-restored";
    run.journal(&[briefing], JournalStatus::Active);

    // In the dialogue, edit the existing game entry using the actual journal
    // text-area, then load the live conversation in a fresh Simulation.
    run.tap(Key::Tab)?;
    run.ui("journal", "entry-1", UiEvent::Text(NOTE.into()))?;
    run.check_note();
    run.tap(Key::F5)?;
    let saved = store.load("quick")?;
    assert_eq!(saved.active_scene, village::STREET);
    assert_eq!(saved.journal.all_entries(), run.sim.journal().all_entries());
    drop(run);

    let mut run = Run::open(&project, store.clone())?;
    run.tap(Key::F9)?;
    run.check_node("briefing");
    run.check_note();
    run.fact("village.reputation", &Fact::Number(1.0))?;
    run.click("dialogue:briefing", "next")?;
    run.click("dialogue:hub", "choice-goodbye")?;
    if run.widget("journal", "close-journal") {
        run.click("journal", "close-journal")?;
    }

    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    run.use_target("Brass counterweight", 1.35)?;
    assert_eq!(run.player_items("counterweight"), 1);
    assert!(run.scene().find_by_name("Brass counterweight").is_none());
    run.journal(&[briefing, pickup], JournalStatus::Active);
    run.tap(Key::F5)?;
    assert_eq!(store.load("quick")?.active_scene, village::MILL);

    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    run.use_target("Mill entrance", 1.2)?;
    assert!(
        run.scene().find_by_name("Brass counterweight").is_none(),
        "item respawned at scene entry"
    );

    drop(run);
    let mut run = Run::open(&project, store)?;
    run.tap(Key::F9)?;
    run.check_scene(village::MILL);
    assert_eq!(
        run.player_items("counterweight"),
        1,
        "slot lost the player inventory"
    );
    assert!(
        run.scene().find_by_name("Brass counterweight").is_none(),
        "item respawned from slot"
    );
    run.check_note();
    run.journal(&[briefing, pickup], JournalStatus::Active);
    run.use_target("Supply chest", 1.30)?;
    run.transfer(
        ("chest-inventory", "chest"),
        ("player-inventory", "equipment"),
        "straw_hat",
        2,
        1,
    )?;
    run.click("player-inventory", "close-inventory")?;
    run.use_target("Mill exit", -1.32)?;
    run.use_target("Elin", 1.05)?;
    run.check_node("greet_hat");
    run.click("dialogue:greet_hat", "next")?;
    run.click("dialogue:hub", "choice-bell")?;
    run.click("dialogue:offer_return", "choice-return")?;
    run.check_node("restored");
    assert_eq!(
        run.player_items("counterweight"),
        0,
        "dialogue did not take the returned item"
    );
    run.journal(&[briefing, pickup, ending], JournalStatus::Done);
    run.check_note();
    run.fact("bell.restored", &Fact::Bool(true))?;
    run.fact("village.reputation", &Fact::Number(3.0))?;
    for name in [
        "Elin",
        "Rowan",
        "Player",
        "Chase camera",
        "Alderbrook HUD",
        "Working waterwheel",
    ] {
        let uuid = run.scene().uuid(run.entity(name)?).context("script UUID")?;
        assert!(!run.sim.is_script_faulted(uuid), "{name} script faulted");
    }
    Ok(())
}

#[test]
fn village_inventory_hud_and_chest_move_items_both_ways_and_keep_the_contents() -> Result<()> {
    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let store = SlotStore::new(slots.path().into(), project.id().into());
    let mut run = Run::open(&project, store.clone())?;

    run.tap(Key::I)?;
    assert!(run.widget("player-inventory", "player"));
    assert!(!run.widget("chest-inventory", "chest"));
    run.tap(Key::I)?;
    assert!(!run.widget("player-inventory", "player"));
    run.use_target("Orchard apples", 1.15)?;
    assert_eq!(run.player_items("apple"), 2);
    assert!(run.scene().find_by_name("Orchard apples").is_none());

    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    assert_eq!(run.player_items("apple"), 2);
    run.use_target("Supply chest", 1.30)?;
    let player = ("player-inventory", "player");
    let chest = ("chest-inventory", "chest");
    assert!(run.widget(player.0, player.1) && run.widget(chest.0, chest.1));
    assert_eq!(run.chest_items("apple")?, 4);
    run.transfer(player, chest, "apple", 0, 1)?;
    assert_eq!(run.player_items("apple"), 1);
    assert_eq!(run.chest_items("apple")?, 5);
    run.transfer(chest, player, "apple", 0, 2)?;
    assert_eq!(run.player_items("apple"), 3);
    assert_eq!(run.chest_items("apple")?, 3);
    run.click("player-inventory", "close-inventory")?;
    run.tap(Key::F5)?;

    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    assert!(run.scene().find_by_name("Orchard apples").is_none());
    run.use_target("Mill entrance", 1.2)?;
    assert_eq!(run.chest_items("apple")?, 3);
    drop(run);

    let mut run = Run::open(&project, store)?;
    run.tap(Key::F9)?;
    run.check_scene(village::MILL);
    assert_eq!(run.player_items("apple"), 3);
    assert_eq!(run.chest_items("apple")?, 3);
    Ok(())
}

#[test]
fn village_gear_transfers_survives_scenes_and_changes_elins_greeting() -> Result<()> {
    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let store = SlotStore::new(slots.path().into(), project.id().into());
    let mut run = Run::open(&project, store.clone())?;
    let attached = |run: &Run, bone: &str| -> Result<bool> {
        let player = run.entity("Player")?;
        let owner = run.scene().uuid(player).context("player UUID")?;
        Ok(run.scene().children(player).is_some_and(|children| {
            children.0.iter().any(|&child| {
                run.scene()
                    .component::<BoneAttachment>(child)
                    .is_some_and(|attachment| attachment.owner == owner && attachment.bone == bone)
            })
        }))
    };

    run.use_target("Traveler lantern", 1.15)?;
    assert_eq!(run.player_items("lantern"), 1);
    let pack = ("player-inventory", "player");
    let gear = ("player-inventory", "equipment");
    let chest = ("chest-inventory", "chest");
    run.tap(Key::I)?;
    assert!(run.widget(gear.0, gear.1));
    run.transfer(pack, gear, "lantern", 0, 1)?;
    assert_eq!(run.player_items("lantern"), 0);
    assert!(attached(&run, "right.hand")?);
    run.tap(Key::I)?;

    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    assert!(attached(&run, "right.hand")?);
    run.use_target("Supply chest", 1.30)?;
    run.transfer(chest, gear, "straw_hat", 2, 1)?;
    assert_eq!(run.chest_items("straw_hat")?, 0);
    assert!(attached(&run, "head")?);
    run.transfer(chest, gear, "satchel", 2, 1)?;
    assert!(attached(&run, "chest")?);
    run.transfer(gear, pack, "satchel", 2, 1)?;
    assert!(!attached(&run, "chest")?);
    assert_eq!(run.player_items("satchel"), 1);
    run.click(pack.0, "close-inventory")?;
    run.tap(Key::F5)?;

    let snapshot = store.load("quick")?;
    assert_eq!(snapshot.equipment["player"]["head"].id, "straw_hat");
    assert_eq!(snapshot.equipment["player"]["hand_right"].id, "lantern");
    assert!(!snapshot.equipment["player"].contains_key("back"));

    let mut run = Run::open(&project, store)?;
    run.tap(Key::F9)?;
    run.check_scene(village::MILL);
    assert!(attached(&run, "head")?);
    assert!(attached(&run, "right.hand")?);
    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    assert!(attached(&run, "head")?);
    run.use_target("Elin", 1.05)?;
    run.check_node("greet_hat");
    run.click("dialogue:greet_hat", "next")?;
    run.click("dialogue:hub", "choice-goodbye")?;
    run.tap(Key::I)?;
    run.transfer(gear, pack, "straw_hat", 0, 1)?;
    assert_eq!(run.player_items("straw_hat"), 1);
    assert!(!attached(&run, "head")?);
    run.tap(Key::I)?;
    run.use_target("Elin", 1.05)?;
    run.check_node("greet_again");
    Ok(())
}

#[test]
fn village_player_walk_rate_follows_motion_and_returns_to_idle() -> Result<()> {
    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let mut run = Run::open(
        &project,
        SlotStore::new(slots.path().into(), project.id().into()),
    )?;
    let player = run.entity("Player")?;
    assert_eq!(
        run.scene().animation(player).context("idle playback")?.name,
        "idle"
    );
    run.input.press(Key::W);
    for _ in 0..24 {
        run.tick()?;
    }
    {
        let pose = run.scene().animation(player).context("walking playback")?;
        assert_eq!(pose.name, "walk");
        assert!(
            (1.45..=1.8).contains(&pose.speed),
            "walk rate {}",
            pose.speed
        );
    }
    run.input.release(Key::W);
    for _ in 0..24 {
        run.tick()?;
    }
    assert_eq!(
        run.scene()
            .animation(player)
            .context("resting playback")?
            .name,
        "idle"
    );
    Ok(())
}

#[test]
fn village_chatter_changes_after_nightfall() -> Result<()> {
    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let mut run = Run::open(
        &project,
        SlotStore::new(slots.path().into(), project.id().into()),
    )?;

    run.use_target("Elin", 1.05)?;
    run.click("dialogue:greet", "next")?;
    run.click("dialogue:hub", "choice-weather")?;
    run.check_node("day");
    run.tap(Key::Escape)?;
    assert!(run.sim.dialogue().is_none());

    // The sample's wait binding moves from 07:59 to 20:59. Elin has come
    // back to the notice board by this time; the night branch is visible.
    for _ in 0..13 {
        run.tap(Key::BracketRight)?;
    }
    assert_eq!(run.sim.clock().time().hour, 20);
    run.use_target("Elin", 1.05)?;
    run.click("dialogue:greet_again", "next")?;
    run.click("dialogue:hub", "choice-weather")?;
    run.check_node("night");
    Ok(())
}

#[test]
fn village_look_follows_the_clock_and_survives_toggling_scenes_and_slots() -> Result<()> {
    let logs = engine_core::logging::LogBuffer::new(128);
    use tracing_subscriber::layer::SubscriberExt;
    let _log = tracing::subscriber::set_default(tracing_subscriber::registry().with(logs.clone()));

    let project = Project::open(root())?;
    let slots = tempfile::tempdir()?;
    let store = SlotStore::new(slots.path().into(), project.id().into());
    let mut run = Run::open(&project, store.clone())?;
    let look = |r: &Run| Ok::<_, anyhow::Error>(r.scene().post_process(r.entity("Chase camera")?));

    let day = look(&run)?.context("outdoor camera look")?;
    let day_light = run.sim.day_cycle_sample().context("outdoor daylight rig")?;
    let day_grade = day.grading.context("outdoor grading")?;
    let day_fog = day.fog.context("outdoor fog")?;
    assert!(day.bloom.is_some());

    for _ in 0..10 {
        run.tap(Key::BracketRight)?;
    }
    let sunset = look(&run)?.context("sunset camera look")?;
    assert!(sunset.grading.context("sunset grading")?.temperature > day_grade.temperature);
    for _ in 0..5 {
        run.tap(Key::BracketRight)?;
    }
    let night = look(&run)?.context("night camera look")?;
    assert!(
        night.grading.context("night grading")?.temperature < day_grade.temperature,
        "at {:?}: day={day_grade:?}, night={:?}, logs={:?}",
        run.sim.clock().time(),
        night.grading,
        logs.snapshot()
    );
    let night_fog = night.fog.context("night fog")?;
    assert!(night_fog.density > day_fog.density);
    assert!(night_fog.color[0] < day_fog.color[0] * 0.25);
    let moon = run.sim.day_cycle_sample().context("night daylight rig")?;
    assert!(moon.illuminance < day_light.illuminance);
    assert!(moon.environment < day_light.environment);

    run.tap(Key::F6)?;
    assert_eq!(look(&run)?, None);
    assert!(
        run.sim
            .day_cycle_sample()
            .context("F6 only switches post-processing")?
            .illuminance
            < day_light.illuminance
    );
    run.use_target("Mill entrance", 1.2)?;
    run.check_scene(village::MILL);
    assert_eq!(look(&run)?, None, "F6 applies across the door");
    assert!(
        run.sim.day_cycle_sample().is_none(),
        "mill lighting stays authored"
    );
    run.tap(Key::F6)?;
    let inside = look(&run)?.context("mill camera look")?;
    assert!(inside.fog.is_none() && inside.bloom.is_none());
    assert_ne!(inside.grading, night.grading);
    let authored = SceneFile::read(&project.assets_root().join(village::MILL))?.into_scene(
        &mut DeserializeContext::new(&mut run.assets),
        &ComponentRegistry::new(),
    )?;
    let authored_camera = authored
        .find_by_name("Chase camera")
        .context("authored mill camera")?;
    let authored_camera = authored
        .entity_by_uuid(authored_camera)
        .context("authored mill camera entity")?;
    assert_eq!(Some(inside), authored.post_process(authored_camera));
    for _ in 0..24 {
        run.tap(Key::BracketRight)?;
        assert_eq!(
            look(&run)?,
            Some(inside),
            "the mill's authored grade is time-independent"
        );
    }

    run.tap(Key::F5)?;
    run.tap(Key::F6)?;
    assert_eq!(look(&run)?, None);
    drop(run);
    let mut run = Run::open(&project, store)?;
    run.tap(Key::F9)?;
    run.check_scene(village::MILL);
    assert_eq!(look(&run)?, Some(inside));
    run.use_target("Mill exit", -1.32)?;
    run.check_scene(village::STREET);
    assert_eq!(look(&run)?, Some(night));
    Ok(())
}
