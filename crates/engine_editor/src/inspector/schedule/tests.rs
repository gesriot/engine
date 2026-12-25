use std::fs;

use engine_core::logging::LogBuffer;

use crate::state::EditorState;

use super::*;

const PATH: &str = "schedules/town.schedule.ron";

struct Fixture {
    temp: tempfile::TempDir,
    schedules: Schedules,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("schedules"))?;
        let source = Schedule::new(vec![entry(480, "well"), entry(1200, "home")])?.to_ron()?;
        fs::write(temp.path().join(PATH), source)?;
        Ok(Self {
            temp,
            schedules: Schedules::default(),
        })
    }

    /// One finished edit, as the rows of the Inspector make it.
    fn edit(&mut self, change: impl FnOnce(&mut Vec<ScheduleEntry>)) -> Result<()> {
        self.edit_file(PATH, 1, change)
    }

    fn edit_file(
        &mut self,
        path: &str,
        number: u64,
        change: impl FnOnce(&mut Vec<ScheduleEntry>),
    ) -> Result<()> {
        let document = self.schedules.follow_file(self.temp.path(), path)?;
        document.editing = Some(Step {
            at: Moment {
                scene_edits: 7,
                number,
            },
            entries: document.draft.clone(),
        });
        change(&mut document.draft);
        document.flush();
        assert!(document.editing.is_none() && !document.undo.is_empty());
        Ok(())
    }

    fn draft(&mut self) -> Result<Vec<(u16, String)>> {
        let document = self.schedules.follow_file(self.temp.path(), PATH)?;
        let entries = document.draft.iter();
        Ok(entries.map(|line| (line.at, line.point.clone())).collect())
    }

    fn on_disk(&self) -> Result<Vec<ScheduleEntry>> {
        Ok(Schedule::read(self.temp.path(), PATH)?.entries().to_vec())
    }
}

fn entry(at: u16, point: &str) -> ScheduleEntry {
    ScheduleEntry {
        at,
        point: point.into(),
        activity: "rest".into(),
    }
}

#[test]
fn edits_are_sorted_undone_and_saved() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let before = fixture.on_disk()?;
    fixture.edit(|entries| entries[0].at = 1300)?;
    assert_eq!(
        fixture.draft()?,
        [(1200, "home".into()), (1300, "well".into())]
    );
    assert!(fixture.schedules.is_dirty());
    assert_eq!(fixture.on_disk()?, before);

    // Another edit of the scene came later: Undo is about that one.
    assert_eq!(fixture.schedules.history_available(8), (false, false));
    assert!(!fixture.schedules.history(false, 8));
    assert_eq!(fixture.schedules.history_available(7), (true, false));
    assert!(fixture.schedules.history(false, 7));
    assert!(!fixture.schedules.is_dirty());
    assert!(!fixture.schedules.history(false, 7));
    assert!(fixture.schedules.history(true, 7));
    fixture.schedules.save(fixture.temp.path());
    assert!(!fixture.schedules.is_dirty());
    assert_eq!(fixture.on_disk()?[1], entry(1300, "well"));
    Ok(())
}

#[test]
fn undo_goes_back_through_the_edits_of_several_schedules() -> Result<()> {
    const OTHER: &str = "schedules/mill.schedule.ron";
    let mut fixture = Fixture::new()?;
    let root = fixture.temp.path().to_owned();
    fs::copy(root.join(PATH), root.join(OTHER))?;
    let remove = |entries: &mut Vec<ScheduleEntry>| {
        entries.pop();
    };
    fixture.edit_file(PATH, 1, |entries| entries[0].at = 60)?;
    fixture.edit_file(OTHER, 2, remove)?;
    fixture.edit_file(PATH, 3, remove)?;
    let state = |schedules: &Schedules| {
        [PATH, OTHER].map(|path| {
            let draft = &schedules.open[path].draft;
            (draft[0].at, draft.len())
        })
    };
    let steps = [
        [(480, 2), (480, 2)],
        [(60, 2), (480, 2)],
        [(60, 2), (480, 1)],
        [(60, 1), (480, 1)],
    ];
    let schedules = &mut fixture.schedules;
    for step in steps[..3].iter().rev() {
        assert!(schedules.history(false, 7));
        assert_eq!(state(schedules), *step);
    }
    assert_eq!(schedules.history_available(7), (false, true));
    for step in &steps[1..] {
        assert!(schedules.history(true, 7));
        assert_eq!(state(schedules), *step);
    }
    assert_eq!(schedules.history_available(7), (true, false));

    // The buttons of one schedule leave the others alone.
    let document = schedules.open.get_mut(OTHER).context("the other file")?;
    assert!(document.history(false));
    assert!(schedules.history(false, 7) && schedules.history(false, 7));
    assert_eq!(state(schedules), steps[0]);

    // Nothing is redone over a newer edit.
    fixture.edit_file(OTHER, 4, remove)?;
    assert_eq!(fixture.schedules.history_available(7), (true, false));
    Ok(())
}

#[test]
fn what_cannot_be_saved_stays_in_the_editor() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let root = fixture.temp.path().to_owned();
    let before = fixture.on_disk()?;
    fixture.edit(|entries| entries[1].at = 480)?;
    fixture.schedules.save(&root);
    let document = &fixture.schedules.open[PATH];
    let error = document.error.as_deref().context("an error")?;
    assert!(error.contains(PATH) && error.contains("08:00"), "{error}");
    assert!(fixture.schedules.is_dirty());
    assert_eq!(fixture.on_disk()?, before);

    // Somebody else wrote the file meanwhile.
    fixture.edit(|entries| entries[1].at = 600)?;
    let other = Schedule::new(vec![entry(60, "mill")])?.to_ron()?;
    fs::write(root.join(PATH), &other)?;
    fixture.schedules.save(&root);
    assert!(fixture.schedules.is_dirty());
    assert_eq!(fs::read_to_string(root.join(PATH))?, other);
    Ok(())
}

#[test]
fn an_unedited_schedule_follows_its_file() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let path = fixture.temp.path().join(PATH);
    assert_eq!(fixture.draft()?.len(), 2);
    let mut write = |source: &str| -> Result<()> {
        fs::write(&path, source)?;
        let document = fixture.schedules.open.get_mut(PATH);
        if let Some(document) = document {
            document.checked -= DISK_CHECK;
        }
        Ok(())
    };
    write("(version: 1, entries: [")?;
    assert!(fixture.draft().is_err());
    let write = |source: &str| fs::write(&path, source);
    write(&Schedule::new(vec![entry(60, "mill")])?.to_ron()?)?;
    assert_eq!(fixture.draft()?, [(60, "mill".into())]);
    Ok(())
}

#[test]
fn a_new_entry_gets_a_free_time() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let document = fixture.schedules.follow_file(fixture.temp.path(), PATH)?;
    assert_eq!(document.free_time(), Some(1260));
    document.draft.push(entry(1439, "home"));
    assert_eq!(document.free_time(), Some(59));
    document.draft = (0..DAY).map(|at| entry(at, "home")).collect();
    assert_eq!(document.free_time(), None);
    assert_eq!(parse_time("8:05"), Some(485));
    assert_eq!(parse_time("08:05"), Some(485));
    assert_eq!(parse_time("24:00"), None);
    Ok(())
}

/// The rows of the Inspector: a point of another scene is marked and kept.
#[test]
fn the_rows_offer_the_points_of_the_scene_and_keep_others() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let mut state = EditorState::with_root(fixture.temp.path(), LogBuffer::new(8))?;
    let point = state.scene_mut().spawn()?;
    let waypoint = engine_scene::Waypoint {
        name: "well".into(),
    };
    state.scene_mut().set_waypoint(point, waypoint)?;
    let ctx = egui::Context::default();
    let root = fixture.temp.path().to_owned();
    let texts = |schedules: &mut Schedules, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(320.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            schedules.show(ui, &root, state.scene(), PATH, 3);
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    texts(&mut fixture.schedules, vec![]);
    let shown = texts(&mut fixture.schedules, vec![]);
    let has = |shown: &[(String, egui::Pos2)], text: &str| {
        shown.iter().any(|(label, _)| label.contains(text))
    };
    assert!(has(&shown, "08:00") && has(&shown, "20:00"));
    assert!(has(&shown, "No waypoint \"home\" in this scene."));
    assert!(!has(&shown, "\"well\""));
    assert!(!fixture.schedules.is_dirty());

    let (_, pos) = shown
        .iter()
        .find(|(label, _)| label == "Add Entry")
        .context("the button")?;
    let button = |pressed| egui::Event::PointerButton {
        pos: *pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    texts(
        &mut fixture.schedules,
        vec![egui::Event::PointerMoved(*pos), button(true)],
    );
    texts(&mut fixture.schedules, vec![button(false)]);
    assert_eq!(fixture.draft()?.len(), 3);
    assert_eq!(fixture.schedules.history_available(3), (true, false));
    assert!(has(
        &texts(&mut fixture.schedules, vec![]),
        "Unsaved changes"
    ));
    Ok(())
}

#[test]
fn an_activity_is_typed_to_its_end_in_an_unedited_schedule() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let root = fixture.temp.path().to_owned();
    let mut schedules = std::mem::take(&mut fixture.schedules);
    crate::typing::type_over("rest", "sleep", |ui| {
        schedules.show(ui, &root, &Scene::new(), PATH, 0);
    })?;
    assert_eq!(schedules.open[PATH].draft[0].activity, "sleep");
    Ok(())
}
