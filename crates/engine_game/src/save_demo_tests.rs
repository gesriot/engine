use std::{fs, path::Path, sync::Mutex, time::Duration};

use anyhow::{Context, Result};
use engine_assets::{AssetPath, AssetServer};
use engine_core::{InputState, Key, logging::LogBuffer};
use engine_gameplay::{Fact, SlotStore, StateValue};
use engine_project::Project;
use engine_scene::{ComponentRegistry, DeserializeContext, Entity, Scene, SceneFile, Transform};
use glam::{EulerRot, Vec2, Vec3, Vec3Swizzles};
use tracing::Level;
use tracing_subscriber::prelude::*;

use crate::Simulation;

const STREET: &str = "scenes/save_demo.ron";
const HOUSE: &str = "scenes/save_demo_house.ron";
const TICK: Duration = Duration::from_nanos(16_666_667);

// Both demos execute the same Lua log callsites. Keep scoped tracing
// capture isolated from the other demo run's concurrent registration.
static DEMO_TEST: Mutex<()> = Mutex::new(());

struct DemoRun {
    simulation: Simulation,
    assets: AssetServer,
    input: InputState<Key>,
}

impl DemoRun {
    fn start(project: &Project, store: SlotStore) -> Result<Self> {
        Self::start_at(project, store, STREET)
    }

    fn start_at(project: &Project, store: SlotStore, path: &str) -> Result<Self> {
        let mut assets = AssetServer::with_root(project.assets_root())?;
        let scene_path: AssetPath = path.parse()?;
        let scene = SceneFile::read(&assets.root().join(path))?.into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )?;
        Ok(Self {
            simulation: Simulation::for_project_with_slots(scene, project, Some(scene_path), store),
            assets,
            input: InputState::default(),
        })
    }

    fn scene(&self) -> &Scene {
        self.simulation.scene()
    }

    fn tick(&mut self) -> Result<()> {
        self.simulation
            .tick_project_with_input(TICK, &mut self.assets, &mut self.input)?;
        Ok(())
    }

    fn tap(&mut self, key: Key) -> Result<()> {
        self.input.press(key);
        self.tick()?;
        self.input.release(key);
        Ok(())
    }

    fn entity(&self, name: &str) -> Result<Entity> {
        self.scene()
            .find_by_name(name)
            .and_then(|uuid| self.scene().entity_by_uuid(uuid))
            .with_context(|| format!("{name} is missing"))
    }

    fn position(&self, name: &str) -> Result<Vec3> {
        Ok(self
            .scene()
            .component::<Transform>(self.entity(name)?)
            .context("demo entity has no transform")?
            .position)
    }

    fn move_body(&mut self, name: &str, position: Vec3) -> Result<()> {
        let entity = self.entity(name)?;
        let old = *self
            .scene()
            .component::<Transform>(entity)
            .context("demo entity has no transform")?;
        self.simulation
            .scene_mut()
            .set_transform(entity, Transform { position, ..old })?;
        self.simulation.scene_mut().mark_physics_teleport(entity)?;
        Ok(())
    }

    fn check_scene(&self, path: &str) -> Result<()> {
        let path: AssetPath = path.parse()?;
        assert_eq!(self.simulation.active_scene(), Some(&path));
        Ok(())
    }

    fn use_target(&mut self, name: &str) -> Result<()> {
        let target = self.position(name)?;
        // Approach from the visible side of the door/token and use the real
        // third-person look action to face it, rather than bypassing the cone.
        let from_z = if name == "House door" { -1.1 } else { 1.1 };
        self.move_body("Player", Vec3::new(target.x, 0.9, target.z + from_z))?;
        let camera = self.entity("Chase camera")?;
        let (yaw, _, _) = self
            .scene()
            .component::<Transform>(camera)
            .context("camera transform")?
            .rotation
            .to_euler(EulerRot::YXZ);
        let desired_yaw = if from_z < 0.0 {
            std::f32::consts::PI
        } else {
            0.0
        };
        self.input
            .add_mouse_delta(Vec2::new((yaw - desired_yaw) / (0.002 * 0.125), 0.0));
        self.tick()?;
        assert_eq!(
            self.simulation
                .interaction_target()
                .map(|selected| selected.target),
            self.scene().uuid(self.entity(name)?),
            "active interaction target should be {name}"
        );
        self.tap(Key::E)
    }

    fn cross_door(&mut self, door: &str, destination: &str) -> Result<()> {
        self.use_target(door)?;
        self.check_scene(destination)?;
        self.tick()?;
        self.check_arrival()
    }

    fn check_arrival(&self) -> Result<()> {
        let player = self.position("Player")?;
        let marker = self.position("Arrival")?;
        assert!(player.xz().distance(marker.xz()) < 1e-4);
        assert!((player.y - marker.y).abs() < 0.02);
        Ok(())
    }

    fn check_player_visible(&self) -> Result<()> {
        let player = self.entity("Player")?;
        let camera = self
            .scene()
            .first_render_camera()
            .context("demo chase camera is missing")?
            .0;
        let camera_position = camera.0.w_axis.truncate();
        let render_position = self
            .scene()
            .component::<engine_scene::RenderGlobalTransform>(player)
            .context("player render transform is missing")?
            .0
            .w_axis
            .truncate();
        let door_front = self.position("House door")?.z - 0.08;
        assert!(
            camera_position.z < door_front,
            "chase camera starts behind the house door: z = {} vs {door_front}",
            camera_position.z
        );
        let to_player = render_position - camera_position;
        let forward = -camera.0.z_axis.truncate();
        assert!(
            forward.dot(to_player.normalize()) > 0.9,
            "camera must face the player"
        );
        assert!(
            self.simulation
                .physics()
                .raycast_where(
                    camera_position,
                    to_player,
                    to_player.length(),
                    |entity, _| { entity != player }
                )
                .is_none(),
            "an authored collider blocks the view of the player"
        );
        Ok(())
    }

    fn check_inventory(&self) -> Result<()> {
        assert!(self.scene().find_by_name("House item").is_none());
        assert_eq!(
            self.simulation.facts().get("house.item_taken")?,
            Some(&Fact::Bool(true))
        );
        assert_eq!(
            self.simulation.game_state_snapshot()?,
            StateValue::Table(vec![(
                StateValue::String("inventory".into()),
                StateValue::Table(vec![(
                    StateValue::Number(1.0),
                    StateValue::String("brass_token".into()),
                )]),
            )])
        );
        Ok(())
    }
}

#[test]
fn shipped_save_demo_keeps_the_token_and_both_scenes_across_a_fresh_run() -> Result<()> {
    let _demo = DEMO_TEST
        .lock()
        .expect("demo test lock must not be poisoned");
    let logs = LogBuffer::new(256);
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(logs.clone()));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = Project::open(root)?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());

    let originals = [STREET, HOUSE]
        .map(|path| fs::read(project.assets_root().join(path)))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    // The chase camera must show the player both when the house is the
    // initial scene and on the first rendered frame after entering its door.
    let mut direct_house = DemoRun::start_at(&project, store.clone(), HOUSE)?;
    direct_house.check_player_visible()?;
    direct_house.tick()?;
    direct_house.check_player_visible()?;
    drop(direct_house);

    let mut first_run = DemoRun::start(&project, store.clone())?;
    first_run.tick()?;
    let street_music: AssetPath = "audio/save_demo/street.ogg".parse()?;
    let house_music: AssetPath = "audio/save_demo/house.ogg".parse()?;
    assert_eq!(first_run.simulation.current_music(), Some(&street_music));
    let changed_cube = Vec3::new(-2.8, 0.8, 0.25);
    first_run.move_body("Street cube 1", changed_cube)?;
    first_run.use_target("Street door")?;
    first_run.check_scene(HOUSE)?;
    first_run.check_player_visible()?;
    first_run.tick()?;
    first_run.check_arrival()?;
    first_run.check_player_visible()?;
    assert_eq!(first_run.simulation.current_music(), Some(&house_music));
    first_run.use_target("House item")?;
    first_run.check_inventory()?;

    first_run.cross_door("House door", STREET)?;
    assert_eq!(first_run.simulation.current_music(), Some(&street_music));
    assert!((first_run.position("Street cube 1")?.x - changed_cube.x).abs() < 1e-4);
    first_run.cross_door("Street door", HOUSE)?;
    first_run.check_inventory()?;
    first_run.tap(Key::F5)?;

    let quick = store.list()?.into_iter().next().context("no quick slot")?;
    assert_eq!(quick.slot, "quick");
    assert!(matches!(
        quick.label.as_deref(),
        Some("Quick save" | "Быстрое сохранение")
    ));
    assert_eq!(quick.scene, HOUSE);
    let snapshot = store.load("quick")?;
    assert_eq!(snapshot.scenes.len(), 2);
    assert_eq!(snapshot.music, Some(house_music.to_string()));
    let size = fs::metadata(temp.path().join("slot-quick.ron"))?.len();
    println!("V2-2 demo quick slot with both scenes: {size} bytes");
    drop(first_run);

    let mut second_run = DemoRun::start(&project, store)?;
    second_run.tap(Key::F9)?;
    second_run.check_scene(HOUSE)?;
    assert_eq!(second_run.simulation.current_music(), Some(&house_music));
    second_run.tick()?;
    second_run.check_inventory()?;
    assert!(second_run.scene().first_render_camera().is_some());
    second_run.cross_door("House door", STREET)?;
    assert!((second_run.position("Street cube 1")?.x - changed_cube.x).abs() < 1e-4);

    for (path, original) in [STREET, HOUSE].into_iter().zip(originals) {
        assert_eq!(fs::read(project.assets_root().join(path))?, original);
    }
    let entries = logs.snapshot();
    let errors: Vec<_> = entries
        .iter()
        .filter(|entry| entry.level == Level::ERROR)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    for event in [
        "Transition requested: street → house",
        "Transition requested: house → street",
        "Picked up the brass token",
        "Game.state.inventory = [brass_token]",
        "State.house.item_taken = true",
    ] {
        assert!(
            entries
                .iter()
                .any(|entry| entry.level == Level::INFO && entry.message.contains(event)),
            "missing developer log: {event}"
        );
    }
    Ok(())
}

#[test]
fn save_demo_pause_menu_accepts_cyrillic_and_saves_with_physics_frozen() -> Result<()> {
    use engine_core::AudioBus;
    use engine_project::PlayerSettings;
    use engine_ui::UiEvent;

    let _demo = DEMO_TEST
        .lock()
        .expect("demo test lock must not be poisoned");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = Project::open(root)?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());
    let mut demo = DemoRun::start(&project, store.clone())?;
    let settings_path = temp.path().join("settings.ron");
    demo.simulation
        .presentation_mut()
        .set_player_settings(PlayerSettings::load_at(&project, settings_path.clone()));
    demo.tick()?;
    assert!(
        demo.simulation
            .presentation()
            .model
            .panels()
            .iter()
            .any(|panel| panel.id == "counters"),
        "the shipped scene must show its HUD before pausing"
    );
    demo.tap(Key::Escape)?;
    let paused_position = demo.position("Street cube 1")?;
    for _ in 0..30 {
        demo.tick()?;
    }
    assert_eq!(demo.position("Street cube 1")?, paused_position);

    let send = |demo: &mut DemoRun, widget, event| -> Result<()> {
        let id = demo
            .simulation
            .presentation()
            .model
            .panels()
            .iter()
            .find(|panel| panel.id == "pause")
            .context("game pause menu was not built")?
            .widget_id(widget);
        demo.simulation.presentation_mut().events.insert(id, event);
        demo.tick()
    };
    send(&mut demo, "name", UiEvent::Text("Алёна".into()))?;
    send(&mut demo, "volume_music", UiEvent::Number(0.35))?;
    let changed = PlayerSettings::load_at(&project, settings_path);
    assert_eq!(changed.volume(AudioBus::Music), 0.35);
    assert_eq!(changed.volume(AudioBus::Sfx), 1.0);
    send(&mut demo, "save", UiEvent::Click)?;
    let slot = store.load("quick")?;
    assert_eq!(
        slot.game_state,
        StateValue::Table(vec![(
            StateValue::String("character_name".into()),
            StateValue::String("Алёна".into())
        )])
    );
    assert_eq!(demo.position("Street cube 1")?, paused_position);

    send(&mut demo, "continue", UiEvent::Click)?;
    for _ in 0..5 {
        demo.tick()?;
    }
    assert!(demo.position("Street cube 1")?.y < paused_position.y);
    Ok(())
}

#[test]
fn escape_resumes_save_demo_but_only_cancels_during_rebind() -> Result<()> {
    use engine_core::ButtonBinding;
    use engine_ui::UiEvent;

    let project = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());
    let mut demo = DemoRun::start(&project, store)?;
    demo.tick()?;
    demo.tap(Key::Escape)?;
    assert!(demo.simulation.presentation().paused);

    let rebind = demo
        .simulation
        .presentation()
        .model
        .panels()
        .iter()
        .find(|panel| panel.id == "pause")
        .context("game pause menu was not built")?
        .widget_id("bind_jump");
    demo.simulation
        .presentation_mut()
        .events
        .insert(rebind, UiEvent::Click);
    demo.tick()?;
    // The host intercepts this press rather than forwarding it to the input snapshot.
    assert!(
        demo.simulation
            .capture_player_binding(ButtonBinding::Key(Key::Escape))
    );
    demo.tick()?;
    assert!(demo.simulation.presentation().paused);
    assert!(
        !demo
            .simulation
            .capture_player_binding(ButtonBinding::Key(Key::Escape))
    );
    demo.tap(Key::Escape)?;
    assert!(!demo.simulation.presentation().paused);
    Ok(())
}

#[test]
fn shipped_dialogue_repeats_separately_and_restores_an_edited_journal() -> Result<()> {
    use engine_scripting::GameUiMode;
    use engine_ui::{Panel, UiEvent, Widget};

    let _demo = DEMO_TEST
        .lock()
        .expect("demo test lock must not be poisoned");
    let project = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());

    fn is_dialogue(panel: &Panel) -> bool {
        panel.id.starts_with("dialogue:")
    }

    fn send(demo: &mut DemoRun, panel: &str, widget: &str, event: UiEvent) -> Result<()> {
        let model = &demo.simulation.presentation().model;
        let panel = model
            .panels()
            .iter()
            .find(|candidate| {
                candidate.id == panel || (panel == "dialogue" && is_dialogue(candidate))
            })
            .with_context(|| format!("demo did not render {panel}"))?;
        anyhow::ensure!(
            panel
                .widgets()
                .iter()
                .any(|entry| entry.id() == Some(widget)),
            "demo did not render {}::{widget}",
            panel.id,
        );
        let id = panel.widget_id(widget);
        demo.simulation.presentation_mut().events.insert(id, event);
        demo.tick()?;
        // A dialogue command becomes visible on the next UI frame.
        demo.tick()
    }

    fn has_choice(demo: &DemoRun, id: &str) -> bool {
        demo.simulation
            .presentation()
            .model
            .panels()
            .iter()
            .filter(|panel| is_dialogue(panel))
            .flat_map(|panel| panel.widgets())
            .any(|widget| widget.id() == Some(id))
    }

    fn text_contains(demo: &DemoRun, needle: &str) -> bool {
        demo.simulation
            .presentation()
            .model
            .panels()
            .iter()
            .filter(|panel| is_dialogue(panel))
            .flat_map(|panel| panel.widgets())
            .any(|widget| matches!(widget, Widget::Text(value) if value.contains(needle)))
    }

    fn journal_fields(demo: &DemoRun) -> Result<Vec<(String, String)>> {
        Ok(demo
            .simulation
            .presentation()
            .model
            .panels()
            .iter()
            .find(|panel| panel.id == "journal")
            .context("journal panel not found")?
            .widgets()
            .iter()
            .filter_map(|widget| match widget {
                Widget::TextArea { id, value, .. } if id.starts_with("entry-") => {
                    Some((id.clone(), value.clone()))
                }
                _ => None,
            })
            .collect())
    }

    fn journal_has_status(demo: &DemoRun, status: &str, russian: &str) -> bool {
        demo.simulation
            .presentation()
            .model
            .panels()
            .iter()
            .filter(|panel| panel.id == "journal")
            .flat_map(|panel| panel.widgets())
            .any(|widget| {
                matches!(widget, Widget::Button { id, label }
                if id == "group-token" && (label.contains(status) || label.contains(russian)))
            })
    }

    let click = |demo: &mut DemoRun, id| send(demo, "dialogue", id, UiEvent::Click);
    let talk = |demo: &mut DemoRun, target| {
        demo.use_target(target)?;
        demo.tick()?;
        assert_eq!(demo.simulation.presentation().mode, GameUiMode::Menu);
        click(demo, "next")
    };
    let edited_note = "Ж\n".repeat(21_845) + "\n";
    assert_eq!(edited_note.len(), 65_536);

    let mut before_save = DemoRun::start(&project, store.clone())?;
    before_save.tick()?;
    talk(&mut before_save, "Town guard")?;
    assert!(has_choice(&before_save, "choice-guard"));
    click(&mut before_save, "choice-affairs")?;
    click(&mut before_save, "choice-token")?;
    assert!(text_contains(&before_save, "pedestal") || text_contains(&before_save, "подставке"));

    assert!(
        before_save
            .simulation
            .presentation()
            .model
            .panels()
            .iter()
            .any(|panel| panel.id == "journal-badge"),
        "an automatic game entry should be unread before opening the journal",
    );
    before_save.tap(Key::Tab)?;
    let fields = journal_fields(&before_save)?;
    let [(entry, original)] = fields.as_slice() else {
        anyhow::bail!("expected exactly one game entry");
    };
    assert!(!original.contains("pedestal") && !original.contains("подставке"));
    assert!(journal_has_status(&before_save, "Active", "Активно"));
    send(
        &mut before_save,
        "journal",
        entry,
        UiEvent::Text(edited_note.clone()),
    )?;
    let player = before_save.position("Player")?.xz();
    before_save.input.press(Key::W);
    for _ in 0..10 {
        before_save.tick()?;
    }
    before_save.input.release(Key::W);
    // Allow the solver's micrometre-scale contact correction, not movement.
    assert!(before_save.position("Player")?.xz().distance(player) < 1e-4);
    click(&mut before_save, "save_dialogue")?;
    let saved = store.load("quick")?;
    assert_eq!(
        saved.game_state,
        StateValue::Table(Vec::new()),
        "edited journal entries live in the journal, not Game.state",
    );
    drop(before_save);

    let mut demo = DemoRun::start(&project, store)?;
    demo.tap(Key::F9)?;
    demo.tick()?;
    assert_eq!(demo.simulation.game_state_snapshot()?, saved.game_state);
    assert!(text_contains(&demo, "pedestal") || text_contains(&demo, "подставке"));
    assert!(has_choice(&demo, "next"));
    assert_eq!(
        journal_fields(&demo)?,
        vec![(entry.clone(), edited_note)],
        "slot must restore the same ID and exact 64 KiB of text",
    );
    let entry_id = entry
        .strip_prefix("entry-")
        .context("journal entry widget prefix")?;
    send(
        &mut demo,
        "journal",
        &format!("revert-{entry_id}"),
        UiEvent::Click,
    )?;
    assert_eq!(journal_fields(&demo)?, fields);
    let own_note = "Своя заметка\nв две строки";
    send(
        &mut demo,
        "journal",
        "new-note",
        UiEvent::Text(own_note.into()),
    )?;
    send(&mut demo, "journal", "add-note", UiEvent::Click)?;
    let entries = journal_fields(&demo)?;
    let own_id = entries
        .iter()
        .find(|(_, value)| value == own_note)
        .and_then(|(id, _)| id.strip_prefix("entry-"))
        .context("personal entry id")?;
    send(
        &mut demo,
        "journal",
        &format!("remove-{own_id}"),
        UiEvent::Click,
    )?;
    assert_eq!(journal_fields(&demo)?, fields);
    send(&mut demo, "journal", "close-journal", UiEvent::Click)?;
    assert!(
        !demo
            .simulation
            .presentation()
            .model
            .panels()
            .iter()
            .any(|panel| panel.id == "journal-badge")
    );
    click(&mut demo, "next")?;
    click(&mut demo, "choice-token")?;
    click(&mut demo, "choice-repeat")?;
    assert!(text_contains(&demo, "40: failure") || text_contains(&demo, "40: провал"));
    click(&mut demo, "next")?;
    assert!(!has_choice(&demo, "choice-token"));
    click(&mut demo, "choice-back")?;
    click(&mut demo, "choice-relations")?;
    assert!(text_contains(&demo, "40"));
    demo.tap(Key::Escape)?;
    demo.tick()?;

    demo.cross_door("Street door", HOUSE)?;
    demo.use_target("House item")?;
    demo.use_target("Eloquence book")?;
    assert_eq!(
        demo.simulation.facts().get("player.eloquence")?,
        Some(&Fact::Number(50.0)),
    );
    demo.use_target("Eloquence book")?;
    assert_eq!(
        demo.simulation.facts().get("player.eloquence")?,
        Some(&Fact::Number(50.0)),
        "reading the book twice must not raise the fact again",
    );
    demo.cross_door("House door", STREET)?;
    talk(&mut demo, "Town citizen")?;
    assert!(!has_choice(&demo, "choice-guard"));
    click(&mut demo, "choice-affairs")?;
    click(&mut demo, "choice-token")?;
    click(&mut demo, "next")?;
    click(&mut demo, "choice-token")?;
    click(&mut demo, "choice-repeat")?;
    assert!(text_contains(&demo, "40: success") || text_contains(&demo, "40: успех"));
    demo.tap(Key::Tab)?;
    let final_fields = journal_fields(&demo)?;
    assert_eq!(
        final_fields.len(),
        2,
        "one hint plus the pickup, no repeated hint"
    );
    assert_eq!(&final_fields[0], &fields[0]);
    assert!(journal_has_status(&demo, "Done", "Завершено"));
    Ok(())
}

#[test]
fn shipped_demo_bracket_advances_hud_and_night_changes_guard_chatter() -> Result<()> {
    use engine_ui::{UiEvent, Widget};

    let _demo = DEMO_TEST
        .lock()
        .expect("demo test lock must not be poisoned");
    let project = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());
    let mut demo = DemoRun::start(&project, store)?;

    let displays = |demo: &DemoRun, panel_prefix: &str, phrase: &str| {
        demo.simulation
            .presentation()
            .model
            .panels()
            .iter()
            .filter(|panel| panel.id.starts_with(panel_prefix))
            .flat_map(|panel| panel.widgets())
            .any(|widget| matches!(widget, Widget::Text(value) if value.contains(phrase)))
    };

    demo.tick()?;
    assert!(displays(&demo, "counters", "Day 1, 08:00"));
    for _ in 0..12 {
        demo.tap(Key::BracketRight)?;
        demo.tick()?;
    }
    assert!(displays(&demo, "counters", "Day 1, 20:00"));
    demo.use_target("Town guard")?;
    demo.tick()?;
    for button in ["next", "choice-chatter"] {
        let panel = demo
            .simulation
            .presentation()
            .model
            .panels()
            .iter()
            .find(|panel| panel.id.starts_with("dialogue:"))
            .context("dialogue panel missing")?;
        let widget = panel.widget_id(button);
        demo.simulation
            .presentation_mut()
            .events
            .insert(widget, UiEvent::Click);
        demo.tick()?;
        demo.tick()?;
    }
    assert!(displays(&demo, "dialogue:", "On the night watch"));
    Ok(())
}

#[test]
fn shipped_morning_routes_reach_opposite_ends_and_return_to_idle() -> Result<()> {
    let _demo = DEMO_TEST
        .lock()
        .expect("demo test lock must not be poisoned");
    let project = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let temp = tempfile::tempdir()?;
    let store = SlotStore::new(temp.path().into(), project.id().into());
    let mut demo = DemoRun::start(&project, store)?;
    for _ in 0..540 {
        demo.tick()?;
    }
    for (name, point, goal) in [
        ("Town guard", "square", Vec2::new(2.1, 1.5)),
        ("Town citizen", "fountain", Vec2::new(-3.1, 0.25)),
    ] {
        let entity = demo.entity(name)?;
        let uuid = demo.scene().uuid(entity).context("resident UUID")?;
        let state = demo
            .simulation
            .resident(uuid)
            .context("resident progress")?;
        let position = demo.position(name)?.xz();
        assert_eq!(state.point, Some(point));
        assert!(
            !state.moving && position.distance(goal) < 0.22,
            "{name} stopped at {position:?}, expected {goal:?}"
        );
        let visual = demo.entity(&format!("{name} model"))?;
        assert_eq!(
            demo.scene()
                .animation(visual)
                .context("visual playback")?
                .name,
            "idle"
        );
    }
    Ok(())
}
