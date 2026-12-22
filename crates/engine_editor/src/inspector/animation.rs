use anyhow::{Context, Result};
use egui::{ComboBox, Slider, Ui};
use engine_assets::{AnimationClip, AssetServer, ClipMarker, SkinData};
use engine_scene::{AnimationPreview, Animator, BoneAttachment, Scene, Uuid};

use crate::{hierarchy::HierarchyDrag, state::EditorMode};

use super::{Edit, EditorState, Update, drag_float, drag_vec3, script_props::entity_label};

pub(super) fn draw_animator(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let entity = state.resolve(uuid)?;
    let mut animator = (*state
        .scene()
        .component::<Animator>(entity)
        .context("registered Animator is present")?)
    .clone();
    if animator.is_skin_follower() {
        ui.weak(
            "This primitive shares the parent node's Animator. Edit the parent to change playback.",
        );
        return Ok(Edit::default());
    }
    let Some(handle) = animator.model() else {
        ui.weak("Import a skinned glTF model to bind a skeleton.");
        return Ok(Edit::default());
    };
    let Some(model) = state.assets.gltf_model(handle) else {
        ui.weak("The bound glTF model is not available.");
        return Ok(Edit::default());
    };
    if let Some(path) = state.assets.gltf_model_path(handle) {
        ui.weak(path.to_string());
    }

    let mut edit = Edit::default();
    let mut changed = false;
    let unset = model.clips().first().map_or_else(
        || "Bind pose".to_owned(),
        |first| format!("First clip ({})", first.name()),
    );
    ui.horizontal(|ui| {
        ui.label("Default clip");
        let caption = if animator.clip.is_empty() {
            &unset
        } else {
            &animator.clip
        };
        ComboBox::from_id_salt("default-clip")
            .selected_text(caption)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(animator.clip.is_empty(), unset.as_str())
                    .clicked()
                    && !animator.clip.is_empty()
                {
                    animator.clip.clear();
                    changed = true;
                }
                for clip in model.clips() {
                    if ui
                        .selectable_label(animator.clip == clip.name(), clip.name())
                        .clicked()
                        && animator.clip != clip.name()
                    {
                        clip.name().clone_into(&mut animator.clip);
                        changed = true;
                    }
                }
            });
    });
    if !animator.clip.is_empty() && model.clip(&animator.clip).is_none() {
        ui.colored_label(ui.visuals().error_fg_color, "The default clip is missing.");
    }
    let mut speed = animator.speed;
    if drag_float(ui, "Speed", &mut speed, 0.02, &mut edit) && speed.is_finite() {
        animator.speed = speed;
        changed = true;
    }
    let mut phase = animator.start_time;
    if drag_float(ui, "Start time (s)", &mut phase, 0.01, &mut edit) && phase.is_finite() {
        animator.start_time = phase.max(0.0);
        changed = true;
    }
    changed |= ui.checkbox(&mut animator.looping, "Loop").changed();
    changed |= ui
        .checkbox(&mut animator.autoplay, "Autoplay in Play")
        .changed();

    if state.mode() == EditorMode::Edit {
        if model.clips().is_empty() {
            ui.weak("This model has no clips to preview.");
        } else {
            let mut clip = state
                .scene()
                .animation_preview_clip(entity)
                .filter(|&clip| clip < model.clips().len())
                .or_else(|| {
                    let mut clips = model.clips().iter();
                    clips.position(|clip| clip.name() == animator.clip)
                })
                .unwrap_or(0);
            let names = model.clips().iter().map(AnimationClip::name);
            let picked = draw_preview_clip(ui, &mut clip, names);
            let preview = state.scene().animation_preview(entity);
            let time = state
                .scene()
                .animation(entity)
                .map_or(0.0, |playback| playback.time);
            let duration = model.clips()[clip].duration();
            let markers = state.assets.clip_markers(handle, clip);
            let next = draw_preview(ui, preview, time, duration, markers);
            let scene = state.scene_mut();
            if picked {
                scene.set_animation_preview_clip(entity, Some(clip))?;
                scene.set_animation_preview(entity, AnimationPreview::Playing)?;
            } else if let Some(preview) = next {
                scene.set_animation_preview(entity, preview)?;
            }
        }
    } else if let Some(playback) = state.scene().animation(entity) {
        ui.weak(format!("{} · {:.2} s", playback.name, playback.time));
    }
    if changed {
        edit.update = Some(Update::Animator(animator));
    }
    Ok(edit)
}

/// The preview has its own choice of clip and leaves the default one alone.
fn draw_preview_clip<'a>(
    ui: &mut Ui,
    clip: &mut usize,
    names: impl ExactSizeIterator<Item = &'a str> + Clone,
) -> bool {
    let mut picked = false;
    ui.horizontal(|ui| {
        ui.label("Preview clip");
        ComboBox::from_id_salt("preview-clip")
            .selected_text(names.clone().nth(*clip).unwrap_or_default())
            .show_ui(ui, |ui| {
                for (index, name) in names.enumerate() {
                    picked |= ui.selectable_value(clip, index, name).clicked();
                }
            });
    });
    picked
}

/// Playback, the moment shown and the markers of the previewed clip.
fn draw_preview(
    ui: &mut Ui,
    preview: AnimationPreview,
    mut time: f32,
    duration: f32,
    markers: &[ClipMarker],
) -> Option<AnimationPreview> {
    let mut next = None;
    let playing = preview == AnimationPreview::Playing;
    let caption = if playing {
        "Stop Preview"
    } else {
        "Preview Clip"
    };
    if ui.button(caption).clicked() {
        next = Some(if playing {
            AnimationPreview::Off
        } else {
            AnimationPreview::Playing
        });
    }
    ui.horizontal(|ui| {
        ui.label("Time");
        // Rounding the value itself would count as an edit on every frame
        // and stop the playback, so only the text is rounded.
        let slider = Slider::new(&mut time, 0.0..=duration)
            .custom_formatter(|time, _| format!("{time:.2}"))
            .suffix(" s");
        if ui.add(slider).changed() {
            next = Some(AnimationPreview::Held(time));
        }
    });
    if markers.is_empty() {
        ui.weak("This clip has no markers.");
    }
    for marker in markers {
        let shown = preview == AnimationPreview::Held(marker.time);
        let caption = format!("{} · {:.2} s", marker.name, marker.time);
        if ui.selectable_label(shown, caption).clicked() {
            next = Some(AnimationPreview::Held(marker.time));
        }
    }
    next
}

pub(super) fn draw_bone_attachment(
    ui: &mut Ui,
    state: &mut EditorState,
    uuid: Uuid,
) -> Result<Edit> {
    let entity = state.resolve(uuid)?;
    let mut value = (*state
        .scene()
        .component::<BoneAttachment>(entity)
        .context("registered BoneAttachment is present")?)
    .clone();
    let mut edit = Edit::default();
    let mut changed = false;
    if let Some(owner) = draw_owner(ui, state, uuid, value.owner) {
        value.owner = owner;
        // If both characters use the same named socket, keep it selected.
        match attachment_skin(state.scene(), &state.assets, owner) {
            Some(skin) if skin.joints().iter().any(|joint| joint.name == value.bone) => {}
            Some(skin) => {
                value.bone.clear();
                if let Some(first) = skin.joints().first() {
                    value.bone.clone_from(&first.name);
                }
            }
            None => value.bone.clear(),
        }
        changed = true;
    }
    if let Some(skin) = attachment_skin(state.scene(), &state.assets, value.owner) {
        ui.horizontal(|ui| {
            ui.label("Bone");
            ComboBox::from_id_salt("attachment-bone")
                .selected_text(if value.bone.is_empty() {
                    "Choose bone"
                } else {
                    &value.bone
                })
                .show_ui(ui, |ui| {
                    for joint in skin.joints() {
                        if ui
                            .selectable_label(value.bone == joint.name, &joint.name)
                            .clicked()
                            && value.bone != joint.name
                        {
                            value.bone.clone_from(&joint.name);
                            changed = true;
                        }
                    }
                });
        });
        if !value.bone.is_empty() && !skin.joints().iter().any(|joint| joint.name == value.bone) {
            ui.colored_label(ui.visuals().error_fg_color, "The selected bone is missing.");
        }
    } else if value.owner.is_nil() {
        ui.weak("Choose a skinned owner to select a bone.");
    } else {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "The owner or its skeleton is unavailable.",
        );
    }
    let original = value.offset;
    let cache = &mut state.inspector_session.attachment_euler;
    let mut angles = cache.angles(uuid, value.offset.rotation);
    changed |= drag_vec3(
        ui,
        "Position offset (m)",
        &mut value.offset.position,
        0.01,
        &mut edit,
    );
    if drag_vec3(ui, "Rotation offset (°)", &mut angles, 0.5, &mut edit) && angles.is_finite() {
        value.offset.rotation = cache.set_angles(uuid, angles);
        changed = true;
    }
    changed |= drag_vec3(ui, "Scale offset", &mut value.offset.scale, 0.01, &mut edit);
    if !value.offset.position.is_finite() {
        value.offset.position = original.position;
    }
    if !value.offset.scale.is_finite() {
        value.offset.scale = original.scale;
    }
    if changed {
        edit.update = Some(Update::BoneAttachment(value));
    }
    Ok(edit)
}

pub(super) fn attachment_skin<'a>(
    scene: &Scene,
    assets: &'a AssetServer,
    owner: Uuid,
) -> Option<&'a SkinData> {
    let entity = scene.entity_by_uuid(owner)?;
    let animator = scene.component::<Animator>(entity)?;
    if animator.is_skin_follower() {
        return None;
    }
    assets
        .gltf_model(animator.model()?)?
        .skins()
        .get(animator.skin_index())
}

fn draw_owner(ui: &mut Ui, state: &EditorState, entity: Uuid, selected: Uuid) -> Option<Uuid> {
    let scene = state.scene();
    let mut next = None;
    ui.label("Owner");
    let caption = if selected.is_nil() {
        "None".to_owned()
    } else {
        entity_label(scene, selected)
    };
    let response = ComboBox::from_id_salt("attachment-owner")
        .selected_text(caption)
        .show_ui(ui, |ui| {
            if ui.selectable_label(selected.is_nil(), "None").clicked() {
                next = Some(Uuid::nil());
            }
            let mut nodes = scene.roots().iter().rev().copied().collect::<Vec<_>>();
            while let Some(node) = nodes.pop() {
                if scene.equipment_visual_owner(node).is_some() {
                    continue;
                }
                if let Some(owner) = scene.uuid(node)
                    && owner != entity
                    && attachment_skin(scene, &state.assets, owner).is_some()
                    && ui
                        .push_id(owner, |ui| {
                            ui.selectable_label(selected == owner, entity_label(scene, owner))
                                .on_hover_text(owner.to_string())
                        })
                        .inner
                        .clicked()
                {
                    next = Some(owner);
                }
                if let Some(children) = scene.children(node) {
                    nodes.extend(children.0.iter().rev().copied());
                }
            }
        })
        .response
        .on_hover_text("Choose an entity with a bound Animator or drag it here from Hierarchy.");
    if let Some(HierarchyDrag::Entity(owner)) =
        response.dnd_hover_payload::<HierarchyDrag>().as_deref()
        && *owner != entity
        && attachment_skin(scene, &state.assets, *owner).is_some()
    {
        ui.painter().rect_stroke(
            response.rect,
            ui.visuals().widgets.hovered.corner_radius,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
        if response.dnd_release_payload::<HierarchyDrag>().is_some() {
            next = Some(*owner);
        }
    }
    next.filter(|candidate| *candidate != selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn showing_the_preview_does_not_change_it() {
        let markers = [ClipMarker {
            name: "hit".into(),
            time: 0.325,
        }];
        let ctx = egui::Context::default();
        for (preview, time) in [
            (AnimationPreview::Playing, 0.0213),
            (AnimationPreview::Held(0.325), 0.325),
            (AnimationPreview::Off, 0.0),
        ] {
            let mut next = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                next = draw_preview(ui, preview, time, 0.9, &markers);
            });
            output.textures_delta.clear();
            assert!(next.is_none(), "{preview:?} became {next:?}");
        }
    }
}
