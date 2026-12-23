use anyhow::{Context, Result};
use egui::{DragValue, Ui};
use engine_assets::AssetPath;
use engine_scene::{Resident, Uuid, Waypoint};

use crate::{
    asset_browser::AssetDrag,
    new_file::FileKind,
    picker::{Fits, asset_button},
    state::{EditorMode, EditorState},
};

use super::{Edit, Update};

pub(super) fn draw_waypoint(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let point = (*state
        .scene()
        .component::<Waypoint>(state.resolve(uuid)?)
        .context("registered Waypoint is present")?)
    .clone();
    let mut others = Vec::new();
    state.scene().visit_waypoints(|_, id, other, _| {
        if id != uuid {
            others.push(other.name.clone());
        }
    });
    let editing = state.mode() == EditorMode::Edit;
    let fields = &mut state.inspector_session.waypoint_name;
    let draft = draft_text(fields, uuid, &point.name);
    let mut edit = Edit::default();
    let name = ui
        .horizontal(|ui| {
            ui.label("Name");
            ui.add_enabled(editing, egui::TextEdit::singleline(draft))
        })
        .inner;
    let changed = edit.text(&name);
    let unique = !draft.trim().is_empty() && others.iter().all(|other| other != draft);
    if !unique {
        ui.colored_label(ui.visuals().error_fg_color, "Enter a unique waypoint name.");
    } else if draft != &point.name && changed {
        edit.update = Some(Update::WaypointName(draft.clone()));
    }
    Ok(edit)
}

pub(super) fn draw_resident(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut resident = (*state
        .scene()
        .component::<Resident>(state.resolve(uuid)?)
        .context("registered Resident is present")?)
    .clone();
    Ok(ui
        .add_enabled_ui(state.mode() == EditorMode::Edit, |ui| {
            let mut edit = Edit::default();
            let draft = draft_text(
                &mut state.inspector_session.resident_schedule,
                uuid,
                &resident.schedule,
            );
            let (response, picked) = ui
                .horizontal(|ui| {
                    ui.label("Schedule");
                    let picked =
                        asset_button(ui, &state.asset_browser, Fits::Schedule, &resident.schedule);
                    (ui.text_edit_singleline(draft), picked)
                })
                .inner;
            let dropped = response.dnd_release_payload::<AssetDrag>();
            if let Some(path) = picked.or_else(|| dropped.map(|asset| asset.0.to_string())) {
                *draft = path;
                edit.finished = true;
            }
            let valid_schedule = |source: &str| {
                source.parse::<AssetPath>().is_ok_and(|path| {
                    !path.is_builtin() && !source.contains('#') && source.ends_with(".schedule.ron")
                })
            };
            let mut changed = false;
            edit.text(&response);
            if *draft != resident.schedule && valid_schedule(draft) {
                resident.schedule.clone_from(draft);
                changed = true;
            }
            if !valid_schedule(draft) {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    if draft.is_empty() {
                        "Choose a schedule or make a new one."
                    } else {
                        "Choose an asset ending in .schedule.ron."
                    },
                );
            }
            if ui.button("New Schedule…").clicked() {
                state.queue_new_file(FileKind::Schedule, uuid);
            }
            if valid_schedule(&resident.schedule) {
                let mut schedules = std::mem::take(&mut state.schedules);
                schedules.show(
                    ui,
                    state.assets.root(),
                    state.scene(),
                    &resident.schedule,
                    state.scene_edits(),
                );
                state.schedules = schedules;
            }
            ui.horizontal(|ui| {
                ui.label("Walk speed");
                changed |= edit.drag(
                    &ui.add(
                        DragValue::new(&mut resident.speed)
                            .speed(0.05)
                            .range(0.01..=100.0)
                            .suffix(" m/s"),
                    ),
                );
            });
            ui.horizontal(|ui| {
                ui.label("Arrival radius");
                changed |= edit.drag(
                    &ui.add(
                        DragValue::new(&mut resident.arrival_radius)
                            .speed(0.01)
                            .range(0.01..=100.0)
                            .suffix(" m"),
                    ),
                );
            });
            let mut walk_clip = resident.walk_clip.clone().unwrap_or_default();
            let clip = ui
                .horizontal(|ui| {
                    ui.label("Walk clip");
                    ui.add(egui::TextEdit::singleline(&mut walk_clip).hint_text("None"))
                })
                .inner;
            if edit.text(&clip) {
                resident.walk_clip = (!walk_clip.is_empty()).then_some(walk_clip);
                changed = true;
            }
            if changed {
                edit.update = Some(Update::Resident(resident));
            }
            edit
        })
        .inner)
}

fn draft_text<'a>(
    cache: &'a mut Option<(Uuid, String, String)>,
    uuid: Uuid,
    current: &str,
) -> &'a mut String {
    if cache
        .as_ref()
        .is_none_or(|(id, committed, _)| *id != uuid || committed != current)
    {
        *cache = Some((uuid, current.to_owned(), current.to_owned()));
    }
    &mut cache.as_mut().expect("draft is initialized").2
}
