use std::ops::RangeInclusive;

use anyhow::{Context, Result};
use egui::{ComboBox, DragValue, Ui};
use engine_assets::AssetPath;
use engine_scene::{MAX_PARTICLES, ParticleBlend, ParticleEmitter, Uuid};
use glam::Vec4;

use super::{Edit, Update, asset_path_field, field_label};
use crate::{
    picker::Fits,
    state::{EditorMode, EditorState},
};

pub(super) fn draw(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    type Emitter = ParticleEmitter;
    let entity = state.resolve(uuid)?;
    let before = (*state
        .scene()
        .component::<ParticleEmitter>(entity)
        .context("registered ParticleEmitter is present")?)
    .clone();
    let mut emitter = before.clone();
    let mut edit = Edit::default();
    ui.weak("Throws along the green Y arrow of its object.");
    number(
        ui,
        "Rate (1/s)",
        &mut emitter.rate,
        (Emitter::RATE_RANGE, 1.0),
        &mut edit,
    );
    row(ui, "Burst at start", |ui, size| {
        let field = DragValue::new(&mut emitter.burst).range(Emitter::BURST_RANGE);
        edit.drag(&ui.add_sized(size, field));
    });
    for (label, value, range, speed) in [
        (
            "Lifetime (s)",
            &mut emitter.lifetime,
            Emitter::LIFETIME_RANGE,
            0.02,
        ),
        (
            "Speed (m/s)",
            &mut emitter.speed,
            Emitter::SPEED_RANGE,
            0.05,
        ),
        (
            "Spread (°)",
            &mut emitter.spread,
            Emitter::SPREAD_RANGE,
            0.5,
        ),
        (
            "Gravity (m/s²)",
            &mut emitter.gravity,
            Emitter::GRAVITY_RANGE,
            0.05,
        ),
        (
            "Start size (m)",
            &mut emitter.start_size,
            Emitter::SIZE_RANGE,
            0.005,
        ),
        (
            "End size (m)",
            &mut emitter.end_size,
            Emitter::SIZE_RANGE,
            0.005,
        ),
    ] {
        number(ui, label, value, (range, speed), &mut edit);
    }
    for (label, color) in [
        ("Start color (RGBA)", &mut emitter.start_color),
        ("End color (RGBA)", &mut emitter.end_color),
    ] {
        drag_color(ui, label, color, &mut edit);
    }
    number(
        ui,
        "Brightness",
        &mut emitter.brightness,
        (Emitter::BRIGHTNESS_RANGE, 0.05),
        &mut edit,
    );
    row(ui, "Blending", |ui, _| {
        ComboBox::from_id_salt("particle-blend")
            .selected_text(blend_name(emitter.blend))
            .show_ui(ui, |ui| {
                for blend in [ParticleBlend::Normal, ParticleBlend::Glowing] {
                    ui.selectable_value(&mut emitter.blend, blend, blend_name(blend));
                }
            });
    });
    draw_picture(ui, state, uuid, &mut emitter, &mut edit);

    if state.mode() == EditorMode::Edit {
        let shown = state.scene().particle_preview() == Some(entity);
        let caption = if shown {
            "Stop Preview"
        } else {
            "Preview Particles"
        };
        let button = ui
            .button(caption)
            .on_hover_text(format!("A scene shows up to {MAX_PARTICLES} particles."));
        if button.clicked() {
            let next = (!shown).then_some(entity);
            state.scene_mut().set_particle_preview(next);
        }
    }
    if emitter != before {
        edit.update = Some(Update::Particles(emitter));
    }
    Ok(edit)
}

fn blend_name(blend: ParticleBlend) -> &'static str {
    match blend {
        ParticleBlend::Normal => "Normal",
        ParticleBlend::Glowing => "Glowing",
    }
}

/// The optional picture. A typed path counts once it is complete.
fn draw_picture(
    ui: &mut Ui,
    state: &mut EditorState,
    uuid: Uuid,
    emitter: &mut ParticleEmitter,
    edit: &mut Edit,
) {
    let current = emitter
        .texture
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let draft = super::navigation::draft_text(
        &mut state.inspector_session.particle_texture,
        uuid,
        &current,
    );
    let done = asset_path_field(
        ui,
        "Picture",
        draft,
        &state.asset_browser,
        Fits::Picture,
        edit,
    );
    let path = match draft.as_str() {
        "" => Ok(None),
        text => text.parse::<AssetPath>().map(Some),
    };
    match path {
        Ok(path) if done && path != emitter.texture => {
            if let Some(path) = &path
                && let Err(error) = state.assets.load_picture(path)
            {
                tracing::error!(%path, %error, "Particle picture unavailable; round dots are shown");
            }
            emitter.texture = path;
        }
        Ok(_) => {}
        Err(_) => {
            ui.colored_label(ui.visuals().error_fg_color, "Use a PNG or JPEG asset path.");
        }
    }
}

fn row(ui: &mut Ui, label: &str, draw: impl FnOnce(&mut Ui, egui::Vec2)) {
    ui.horizontal(|ui| {
        field_label(ui, label);
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        draw(ui, size);
    });
}

fn number(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    (range, speed): (RangeInclusive<f32>, f64),
    edit: &mut Edit,
) {
    row(ui, label, |ui, size| {
        let field = DragValue::new(value).range(range).speed(speed);
        edit.drag(&ui.add_sized(size, field));
    });
}

fn drag_color(ui: &mut Ui, label: &str, color: &mut Vec4, edit: &mut Edit) {
    row(ui, label, |ui, size| {
        ui.spacing_mut().button_padding.x = 2.0;
        ui.spacing_mut().item_spacing.x = 3.0;
        let size = egui::vec2(((size.x - 9.0) / 4.0).max(32.0), size.y);
        let mut parts = color.to_array();
        for part in &mut parts {
            let field = DragValue::new(part)
                .range(ParticleEmitter::COLOR_RANGE)
                .speed(0.005)
                .max_decimals(2);
            edit.drag(&ui.add_sized(size, field));
        }
        *color = parts.into();
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use engine_core::{InputState, logging::LogBuffer};

    use super::*;

    #[test]
    fn a_preview_changes_neither_the_scene_nor_the_undo_history() -> Result<()> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let uuid = Uuid::new_v4();
        let entity = state.scene_mut().spawn_with_uuid(uuid)?;
        state.add_component(uuid, "ParticleEmitter")?;
        let first = state.scene().component::<ParticleEmitter>(entity);
        let first = (*first.context("a new emitter")?).clone();
        assert_eq!(first, ParticleEmitter::default());

        // One drag of a number is one step of Undo.
        state.begin_edit(uuid, "ParticleEmitter")?;
        for rate in [100.0, 150.0, 200.0] {
            let next = ParticleEmitter {
                rate,
                ..first.clone()
            };
            state.scene_mut().set_particle_emitter(entity, next)?;
        }
        state.finish_edit()?;
        let rate = |state: &EditorState| {
            let emitter = state.scene().component::<ParticleEmitter>(entity);
            emitter.map(|emitter| emitter.rate)
        };
        state.undo_or_redo(false)?;
        assert_eq!(rate(&state), Some(first.rate));
        state.undo_or_redo(true)?;
        assert_eq!(rate(&state), Some(200.0));

        let (authored, edits) = (
            state.serialize(uuid, "ParticleEmitter")?,
            state.scene_edits(),
        );
        let title = state.title();
        let mut input = InputState::default();
        let mut run = |state: &mut EditorState| -> Result<usize> {
            for _ in 0..30 {
                state.update_scene(Duration::from_millis(16), &mut input)?;
            }
            Ok(state.scene().particles().len())
        };
        assert_eq!(run(&mut state)?, 0, "nothing is thrown without a preview");
        state.scene_mut().set_particle_preview(Some(entity));
        assert!((94..=97).contains(&run(&mut state)?));
        state.scene_mut().set_particle_preview(None);
        assert_eq!(run(&mut state)?, 0);
        assert_eq!(state.serialize(uuid, "ParticleEmitter")?, authored);
        assert_eq!((state.scene_edits(), state.title()), (edits, title));

        // Play has particles of its own and leaves none behind.
        state.play()?;
        assert!(run(&mut state)? > 90);
        state.stop();
        assert_eq!(run(&mut state)?, 0);
        Ok(())
    }
}
