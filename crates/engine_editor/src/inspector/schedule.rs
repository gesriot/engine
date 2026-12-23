//! The schedule of a resident. It is a file with its own Undo history, and
//! several residents, also in different scenes, may share it.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use egui::{Button, ComboBox, DragValue, TextEdit, Ui};
use engine_core::parse_time_of_day;
use engine_gameplay::{Schedule, ScheduleEntry};
use engine_scene::Scene;

use crate::document_files::{contained_file, write_set};

use super::Edit;

const HISTORY: usize = 64;
const DISK_CHECK: Duration = Duration::from_millis(500);
const DAY: u16 = 24 * 60;

#[derive(Default)]
pub(crate) struct Schedules {
    open: BTreeMap<String, Document>,
    /// The file that was edited last, and the state of the scene's history
    /// then: Undo takes back the latest edit, wherever it was made.
    last_edit: Option<(String, u64)>,
}

struct Document {
    /// What the file held when it was read or written.
    source: String,
    saved: Vec<ScheduleEntry>,
    draft: Vec<ScheduleEntry>,
    /// The entries before the drag or the typing that is going on.
    editing: Option<Vec<ScheduleEntry>>,
    undo: Vec<Vec<ScheduleEntry>>,
    redo: Vec<Vec<ScheduleEntry>>,
    error: Option<String>,
    checked: Instant,
}

impl Document {
    fn read(root: &Path, path: &str) -> Result<Self> {
        let source = Schedule::read_source(root, path)?;
        let entries = Schedule::from_ron(&source)?.entries().to_vec();
        Ok(Self {
            source,
            saved: entries.clone(),
            draft: entries,
            editing: None,
            undo: Vec::new(),
            redo: Vec::new(),
            error: None,
            checked: Instant::now(),
        })
    }

    fn dirty(&self) -> bool {
        self.saved != self.draft
    }

    /// Finish one edit: the entries go back into the order of the day.
    fn flush(&mut self) -> bool {
        self.draft.sort_by_key(|entry| entry.at);
        let Some(before) = self.editing.take().filter(|before| *before != self.draft) else {
            return false;
        };
        if self.undo.len() == HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(before);
        self.redo.clear();
        self.error = None;
        true
    }

    fn history(&mut self, redo: bool) -> bool {
        self.flush();
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(next) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(&mut self.draft, next));
        self.error = None;
        true
    }

    fn save(&mut self, root: &Path, path: &str) -> Result<()> {
        self.flush();
        let source = Schedule::new(self.draft.clone())?.to_ron()?;
        ensure!(
            Schedule::read_source(root, path)? == self.source,
            "the file changed on the disk; discard the edits here to read it again"
        );
        let target = contained_file(root, Path::new(path), false)?;
        write_set(vec![(target, source.clone().into_bytes())])?;
        self.source = source;
        self.saved.clone_from(&self.draft);
        Ok(())
    }

    /// A time that no entry has yet, an hour after the last one if possible.
    fn free_time(&self) -> Option<u16> {
        let taken: BTreeSet<_> = self.draft.iter().map(|entry| entry.at).collect();
        let next = self.draft.last().map_or(8 * 60, |entry| entry.at + 60);
        (0..24)
            .map(|hour| (next + hour * 60) % DAY)
            .chain(0..DAY)
            .find(|at| !taken.contains(at))
    }
}

impl Schedules {
    pub(crate) fn is_dirty(&self) -> bool {
        self.open.values().any(Document::dirty)
    }

    /// Write every changed schedule. A failure is shown at its resident too.
    pub(crate) fn save(&mut self, root: &Path) {
        for (path, document) in &mut self.open {
            if document.dirty()
                && let Err(error) = document.save(root, path)
            {
                let error = format!("Could not save {path}: {error:#}");
                tracing::error!("{error}");
                document.error = Some(error);
            }
        }
    }

    fn latest_edit(&self, scene_edits: u64) -> Option<&str> {
        self.last_edit
            .as_ref()
            .filter(|(_, edits)| *edits == scene_edits)
            .map(|(path, _)| path.as_str())
    }

    /// Whether the latest edit was made here and can be undone and redone.
    pub(crate) fn history_available(&self, scene_edits: u64) -> (bool, bool) {
        self.latest_edit(scene_edits)
            .and_then(|path| self.open.get(path))
            .map_or((false, false), |document| {
                (!document.undo.is_empty(), !document.redo.is_empty())
            })
    }

    /// Returns false when this belongs to the history of the scene.
    pub(crate) fn history(&mut self, redo: bool, scene_edits: u64) -> bool {
        let latest = self.latest_edit(scene_edits).map(str::to_owned);
        latest
            .and_then(|path| self.open.get_mut(&path))
            .is_some_and(|document| document.history(redo))
    }

    /// Unsaved edits stay. Otherwise follow the file, also when it has come
    /// back or was repaired in another program.
    fn follow_file(&mut self, root: &Path, path: &str) -> Result<&mut Document> {
        let now = Instant::now();
        if let Some(document) = self.open.get_mut(path)
            && !document.dirty()
            && document.editing.is_none()
            && now.duration_since(document.checked) >= DISK_CHECK
        {
            document.checked = now;
            if !Schedule::read_source(root, path).is_ok_and(|source| source == document.source) {
                self.open.remove(path);
            }
        }
        if !self.open.contains_key(path) {
            self.open
                .insert(path.to_owned(), Document::read(root, path)?);
        }
        self.open.get_mut(path).context("the schedule is open")
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        root: &Path,
        scene: &Scene,
        path: &str,
        scene_edits: u64,
    ) {
        let document = match self.follow_file(root, path) {
            Ok(document) => document,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let mut discard = false;
        let changed = ui
            .push_id(path, |ui| {
                discard = buttons(ui, document, root, path);
                entries(ui, document, &waypoints(scene))
            })
            .inner;
        if discard {
            self.open.remove(path);
            self.last_edit = None;
        } else if changed {
            self.last_edit = Some((path.to_owned(), scene_edits));
        }
    }
}

fn waypoints(scene: &Scene) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    scene.visit_waypoints(|_, _, point, _| {
        names.insert(point.name.clone());
    });
    names
}

/// Returns true when the edits are thrown away.
fn buttons(ui: &mut Ui, document: &mut Document, root: &Path, path: &str) -> bool {
    let dirty = document.dirty();
    let mut discard = false;
    if dirty || !document.undo.is_empty() || !document.redo.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(dirty, Button::new("Save")).clicked()
                && let Err(error) = document.save(root, path)
            {
                let error = format!("Could not save {path}: {error:#}");
                tracing::error!("{error}");
                document.error = Some(error);
            }
            let undo = !document.undo.is_empty();
            if ui.add_enabled(undo, Button::new("Undo")).clicked() {
                document.history(false);
            }
            let redo = !document.redo.is_empty();
            if ui.add_enabled(redo, Button::new("Redo")).clicked() {
                document.history(true);
            }
            discard = ui.add_enabled(dirty, Button::new("Discard")).clicked();
            if dirty {
                ui.weak("Unsaved changes");
            }
        });
    }
    if let Some(error) = &document.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    discard
}

/// Returns true when an edit is complete.
fn entries(ui: &mut Ui, document: &mut Document, points: &BTreeSet<String>) -> bool {
    let before = document.draft.clone();
    let mut edit = Edit::default();
    let mut remove = None;
    let can_remove = document.draft.len() > 1;
    let mut problems = Vec::new();
    for (index, entry) in document.draft.iter_mut().enumerate() {
        let twice = before
            .iter()
            .enumerate()
            .any(|(other, line)| other != index && line.at == entry.at);
        if twice {
            problems.push(format!("Two entries at {}.", time(entry.at)));
        }
        let unknown = !points.contains(&entry.point);
        if unknown {
            problems.push(format!("No waypoint {:?} in this scene.", entry.point));
        }
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                let warning = ui.visuals().warn_fg_color;
                ui.scope(|ui| {
                    if twice {
                        ui.visuals_mut().override_text_color = Some(warning);
                    }
                    edit.drag(
                        &ui.add(
                            DragValue::new(&mut entry.at)
                                .range(0..=DAY - 1)
                                .custom_formatter(|value, _| time(value as u16))
                                .custom_parser(|text| parse_time(text).map(f64::from)),
                        )
                        .on_hover_text("When the resident sets out"),
                    );
                });
                let gap = ui.spacing().item_spacing.x;
                let width = ((ui.available_width() - 24.0 - 2.0 * gap) / 2.0).max(60.0);
                let shown = egui::RichText::new(&entry.point);
                let combo = ComboBox::from_id_salt("point")
                    .width(width)
                    .truncate()
                    .selected_text(if unknown { shown.color(warning) } else { shown })
                    .show_ui(ui, |ui| {
                        if points.is_empty() {
                            ui.weak("This scene has no waypoints.");
                        }
                        for point in points {
                            ui.selectable_value(&mut entry.point, point.clone(), point);
                        }
                    });
                combo
                    .response
                    .on_hover_text("Where: a waypoint of this scene");
                edit.text(
                    &ui.add(
                        TextEdit::singleline(&mut entry.activity)
                            .hint_text("Activity")
                            .desired_width(width - 8.0),
                    )
                    .on_hover_text("What on_arrive of the script gets"),
                );
                if ui
                    .add_enabled(can_remove, Button::new("🗙").small())
                    .on_hover_text("Remove this entry")
                    .clicked()
                {
                    remove = Some(index);
                }
            });
        });
    }
    if let Some(index) = remove {
        document.draft.remove(index);
    }
    problems.dedup();
    for problem in problems {
        ui.colored_label(ui.visuals().warn_fg_color, problem);
    }
    if ui.button("Add Entry").clicked()
        && let Some(at) = document.free_time()
    {
        let point = document
            .draft
            .last()
            .map(|entry| entry.point.clone())
            .unwrap_or_default();
        document.draft.push(ScheduleEntry {
            at,
            point,
            activity: String::new(),
        });
    }
    if before != document.draft && document.editing.is_none() {
        document.editing = Some(before);
    }
    (edit.finished || !edit.active) && document.flush()
}

fn time(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// `8:05` is typed more often than `08:05`.
fn parse_time(text: &str) -> Option<u16> {
    let text = text.trim();
    parse_time_of_day(text).or_else(|| parse_time_of_day(&format!("0{text}")))
}

#[cfg(test)]
mod tests;
