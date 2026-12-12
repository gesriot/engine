use std::ops::RangeInclusive;

use anyhow::{Context, Result};
use egui::{DragValue, Ui};
use engine_scene::{Bloom, ColorGrading, Fog, Uuid};

use super::{Edit, Update};
use crate::state::EditorState;

pub(super) fn draw(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut config = state
        .scene()
        .post_process(state.resolve(uuid)?)
        .context("registered PostProcess is present")?;
    ui.weak("Bloom threshold and fog color are in exposed linear HDR.");
    let before = config;
    let mut edit = Edit::default();
    if let Some(bloom) = section(ui, "Bloom", &mut config.bloom) {
        fields(
            ui,
            "Bloom fields",
            &mut edit,
            [
                (
                    "Threshold",
                    &mut bloom.threshold,
                    Bloom::THRESHOLD_RANGE,
                    0.02,
                ),
                ("Soft knee", &mut bloom.knee, Bloom::KNEE_RANGE, 0.01),
                (
                    "Intensity",
                    &mut bloom.intensity,
                    Bloom::INTENSITY_RANGE,
                    0.01,
                ),
                ("Radius", &mut bloom.radius, Bloom::RADIUS_RANGE, 0.02),
            ],
        );
    }
    if let Some(fog) = section(ui, "Fog", &mut config.fog) {
        let [red, green, blue] = &mut fog.color;
        fields(
            ui,
            "Fog fields",
            &mut edit,
            [
                ("Linear red", red, Fog::COLOR_RANGE, 0.01),
                ("Linear green", green, Fog::COLOR_RANGE, 0.01),
                ("Linear blue", blue, Fog::COLOR_RANGE, 0.01),
                ("Density (1/m)", &mut fog.density, Fog::DENSITY_RANGE, 0.001),
                ("Start (m)", &mut fog.start, Fog::START_RANGE, 0.1),
            ],
        );
    }
    if let Some(grading) = section(ui, "Color grading", &mut config.grading) {
        fields(
            ui,
            "Color grading fields",
            &mut edit,
            [
                (
                    "Temperature",
                    &mut grading.temperature,
                    ColorGrading::TEMPERATURE_RANGE,
                    0.01,
                ),
                ("Tint", &mut grading.tint, ColorGrading::TINT_RANGE, 0.01),
                (
                    "Saturation",
                    &mut grading.saturation,
                    ColorGrading::SATURATION_RANGE,
                    0.01,
                ),
                (
                    "Contrast",
                    &mut grading.contrast,
                    ColorGrading::CONTRAST_RANGE,
                    0.01,
                ),
            ],
        );
    }
    if config != before {
        edit.update = Some(Update::PostProcess(config));
    }
    Ok(edit)
}

fn section<'a, T: Default>(
    ui: &mut Ui,
    label: &str,
    config: &'a mut Option<T>,
) -> Option<&'a mut T> {
    let mut enabled = config.is_some();
    if ui
        .push_id(label, |ui| ui.checkbox(&mut enabled, label))
        .inner
        .changed()
    {
        *config = enabled.then(T::default);
    }
    config.as_mut()
}

fn fields<'a>(
    ui: &mut Ui,
    label: &str,
    edit: &mut Edit,
    fields: impl IntoIterator<Item = (&'static str, &'a mut f32, RangeInclusive<f32>, f64)>,
) {
    ui.indent(label, |ui| {
        for (name, value, range, speed) in fields {
            ui.horizontal(|ui| {
                ui.label(name);
                edit.drag(&ui.add(DragValue::new(value).range(range).speed(speed)));
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use engine_core::logging::LogBuffer;
    use engine_scene::{Fog, PostProcess};

    use super::*;

    #[test]
    fn post_process_inspector_add_edit_and_remove_use_undo() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let uuid = Uuid::new_v4();
        let entity = state.scene_mut().spawn_with_uuid(uuid)?;
        state.scene_mut().set_camera(entity, Default::default())?;
        state.add_component(uuid, "PostProcess")?;
        assert_eq!(
            state.scene().post_process(entity),
            Some(PostProcess::default())
        );

        let mut config = PostProcess {
            fog: Some(Fog::default()),
            ..PostProcess::default()
        };
        state.begin_edit(uuid, "PostProcess")?;
        state.scene_mut().set_post_process(entity, config)?;
        config.fog = Some(Fog {
            density: 0.02,
            ..Fog::default()
        });
        state.scene_mut().set_post_process(entity, config)?;
        state.finish_edit()?;
        state.undo_or_redo(false)?;
        assert_eq!(
            state.scene().post_process(entity),
            Some(PostProcess::default())
        );
        state.undo_or_redo(true)?;
        assert_eq!(state.scene().post_process(entity), Some(config));

        state.remove_component(uuid, "PostProcess")?;
        assert_eq!(state.scene().post_process(entity), None);
        state.undo_or_redo(false)?;
        assert_eq!(state.scene().post_process(entity), Some(config));
        Ok(())
    }
}
