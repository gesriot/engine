use std::ops::RangeInclusive;

use anyhow::{Context, Result};
use egui::{DragValue, Slider, TextEdit, Ui};
use engine_core::parse_time_of_day;
use engine_scene::{DayCycle, DayCycleKey, Uuid};

use crate::state::{EditorMode, EditorState};

use super::{Edit, Update};

const MINUTES_PER_DAY: u16 = 24 * 60;
const NOON: u16 = 12 * 60;

pub(super) struct Draft {
    uuid: Uuid,
    committed: DayCycle,
    pending: DayCycle,
    error: Option<String>,
}

pub(super) fn draw(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    if state.mode() != EditorMode::Edit {
        ui.weak("DayCycle follows the game clock. Stop Play to edit.");
        return Ok(Edit::default());
    }

    draw_preview(ui, state, uuid);
    let entity = state.resolve(uuid)?;
    let mut cached = state.inspector_session.day_cycle.take();
    let current = state
        .scene()
        .day_cycle(entity)
        .context("registered DayCycle is present")?;
    if cached
        .as_ref()
        .is_none_or(|draft| draft.uuid != uuid || draft.committed != *current)
    {
        cached = Some(Draft {
            uuid,
            committed: (*current).clone(),
            pending: (*current).clone(),
            error: None,
        });
    }
    drop(current);
    let edit = draw_fields(ui, cached.as_mut().expect("DayCycle draft was initialized"));
    state.inspector_session.day_cycle = cached;
    Ok(edit)
}

fn draw_preview(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) {
    if !state.can_preview_day_cycle(uuid) {
        ui.weak("Preview uses only the first directional light in the scene.");
        return;
    }
    let previous = state
        .day_cycle_preview()
        .and_then(|(owner, minute)| (owner == uuid).then_some(minute));
    let mut enabled = previous.is_some();
    let mut minute = previous.unwrap_or(NOON);
    let toggled = ui.checkbox(&mut enabled, "Preview").changed();
    let changed = ui
        .add_enabled(
            enabled,
            Slider::new(&mut minute, 0..=MINUTES_PER_DAY - 1)
                .text("Preview time")
                .custom_formatter(|value, _| format_minutes(value as u16))
                .custom_parser(|text| parse_time_of_day(text).map(f64::from)),
        )
        .on_hover_text("Scrub the editor viewport; does not change the scene or game clock.")
        .changed();
    if toggled || changed {
        state.set_day_cycle_preview(uuid, enabled.then_some(minute));
    }
}

fn draw_fields(ui: &mut Ui, draft: &mut Draft) -> Edit {
    let values = &mut draft.pending;
    let mut edit = Edit::default();
    let mut changed = time_input(ui, "Sunrise", &mut values.sunrise, &mut edit);
    changed |= time_input(ui, "Sunset", &mut values.sunset, &mut edit);
    changed |= number(
        ui,
        "Sunrise azimuth (°)",
        &mut values.sunrise_azimuth,
        DayCycle::AZIMUTH_RANGE,
        0.5,
        &mut edit,
    );
    changed |= number(
        ui,
        "Max sun elevation (°)",
        &mut values.max_sun_elevation,
        DayCycle::ELEVATION_RANGE,
        0.5,
        &mut edit,
    );

    ui.strong("Light keys");
    let mut remove = None;
    let can_remove = values.keys.len() > 1;
    for (index, key) in values.keys.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.separator();
            ui.horizontal(|ui| {
                changed |= time_input(ui, "Time", &mut key.at, &mut edit);
                if ui
                    .add_enabled(can_remove, egui::Button::new("Remove key"))
                    .clicked()
                {
                    remove = Some(index);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Linear RGB");
                for (value, prefix) in [
                    (&mut key.color.x, "R "),
                    (&mut key.color.y, "G "),
                    (&mut key.color.z, "B "),
                ] {
                    changed |= edit.drag(
                        &ui.add(
                            DragValue::new(value)
                                .range(DayCycle::COLOR_RANGE)
                                .speed(0.01)
                                .prefix(prefix),
                        ),
                    );
                }
            });
            changed |= number(
                ui,
                "Illuminance (lx)",
                &mut key.illuminance,
                DayCycle::ILLUMINANCE_RANGE,
                0.1,
                &mut edit,
            );
            changed |= number(
                ui,
                "Environment multiplier",
                &mut key.environment,
                DayCycle::ENVIRONMENT_RANGE,
                0.01,
                &mut edit,
            );
        });
    }
    if let Some(index) = remove {
        values.keys.remove(index);
        changed = true;
    }
    if ui
        .add_enabled(
            values.keys.len() < usize::from(MINUTES_PER_DAY),
            egui::Button::new("Add key"),
        )
        .clicked()
    {
        changed |= add_key(&mut values.keys);
    }

    if changed || edit.finished {
        match values.validate() {
            Ok(()) => {
                // Keep widget row IDs stable while dragging or typing. Commit a
                // chronological order when the gesture ends.
                if !edit.active {
                    values.keys.sort_unstable_by(|a, b| a.at.cmp(&b.at));
                }
                draft.error = None;
                if *values != draft.committed {
                    draft.committed.clone_from(values);
                    edit.update = Some(Update::DayCycle(values.clone()));
                }
            }
            Err(error) => draft.error = Some(error.to_string()),
        }
    }
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
        if ui.button("Discard invalid draft").clicked() {
            values.clone_from(&draft.committed);
            draft.error = None;
        }
    }
    edit
}

fn time_input(ui: &mut Ui, label: &str, value: &mut String, edit: &mut Edit) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        edit.text(
            &ui.add(
                TextEdit::singleline(value)
                    .desired_width(50.0)
                    .hint_text("HH:MM"),
            ),
        )
    })
    .inner
}

fn number(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    bounds: RangeInclusive<f32>,
    speed: f64,
    edit: &mut Edit,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        edit.drag(&ui.add(DragValue::new(value).range(bounds).speed(speed)))
    })
    .inner
}

fn format_minutes(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn add_key(keys: &mut Vec<DayCycleKey>) -> bool {
    let mut taken = [false; MINUTES_PER_DAY as usize];
    for key in keys.iter() {
        if let Some(minute) = parse_time_of_day(&key.at) {
            taken[usize::from(minute)] = true;
        }
    }
    let new_time = (0..24)
        .map(|hour| (NOON + hour * 60) % MINUTES_PER_DAY)
        .chain(0..MINUTES_PER_DAY)
        .find(|&minute| !taken[usize::from(minute)]);
    let Some(new_time) = new_time else {
        return false;
    };
    let source = keys
        .iter()
        .filter_map(|key| {
            let at = parse_time_of_day(&key.at)?;
            let age = (MINUTES_PER_DAY + new_time - at) % MINUTES_PER_DAY;
            Some((age, key))
        })
        .min_by_key(|(age, _)| *age)
        .map(|(_, key)| key)
        .or_else(|| keys.first());
    let Some(mut key) = source.cloned() else {
        return false;
    };
    key.at = format_minutes(new_time);
    keys.push(key);
    true
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use engine_core::logging::LogBuffer;
    use engine_scene::LightComponent;

    use super::*;

    #[test]
    fn authored_fields_and_key_edits_round_trip_in_one_undo_gesture() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let sun = state.scene_mut().spawn()?;
        let uuid = state.scene().uuid(sun).context("Sun UUID")?;
        state
            .scene_mut()
            .set_light(sun, LightComponent::directional())?;
        state.add_component(uuid, "DayCycle")?;
        let old = state.serialize(uuid, "DayCycle")?;
        let mut cycle = (*state.scene().day_cycle(sun).context("DayCycle")?).clone();

        // The same coalescer used during numeric drags and time text edits.
        state.begin_edit(uuid, "DayCycle")?;
        cycle.sunrise_azimuth += 1.0;
        state.scene_mut().set_day_cycle(sun, cycle.clone())?;
        assert!(add_key(&mut cycle.keys));
        state.scene_mut().set_day_cycle(sun, cycle)?;
        state.finish_edit()?;
        let new = state.serialize(uuid, "DayCycle")?;
        assert_ne!(old, new);
        state.undo_or_redo(false)?;
        assert_eq!(old, state.serialize(uuid, "DayCycle")?);
        state.undo_or_redo(true)?;
        assert_eq!(new, state.serialize(uuid, "DayCycle")?);
        Ok(())
    }

    #[test]
    fn preview_time_uses_strict_round_trip_hours_and_minutes() {
        for minute in 0..MINUTES_PER_DAY {
            assert_eq!(parse_time_of_day(&format_minutes(minute)), Some(minute));
        }
        for invalid in ["24:00", "12:60", "1:23", "ab:cd", "12:34:56", " 12:34"] {
            assert_eq!(parse_time_of_day(invalid), None);
        }
    }
}
