//! Group placement actions. Prepare whole gestures before recording history.

use std::collections::HashSet;

use anyhow::{Context, Result};
use egui::{DragValue, Key, Modifiers, Ui};
use engine_scene::{Scene, SerializedEntity, Transform, Uuid};
use glam::{Mat4, Quat, Vec3};

use crate::{
    gizmo::{decompose, invert, parent_matrix, same_pose},
    state::EditorState,
    undo::EditorCommand,
};

mod geometry;
pub(crate) use geometry::downward_hit;
mod structural;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct PlacementTools {
    pub(crate) group: Vec<Uuid>,
    pub(crate) range_anchor: Option<Uuid>,
    clipboard: Vec<SerializedEntity>,
    clipboard_roots: Vec<Uuid>,
    clipboard_selection: Vec<Uuid>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct ViewportActions {
    pub(crate) frame: bool,
    pub(crate) drop: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct SnapSettings {
    enabled: bool,
    distance: f32,
    angle: f32,
    scale: f32,
}

impl Default for SnapSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            distance: 0.5,
            angle: 15.0,
            scale: 0.1,
        }
    }
}

impl SnapSettings {
    pub(crate) fn controls(&mut self, ui: &mut Ui) {
        ui.checkbox(&mut self.enabled, "Snap")
            .on_hover_text("Hold Shift during a gizmo drag to temporarily invert snapping.");
        if !self.enabled {
            return;
        }
        for (value, prefix, suffix, range) in [
            (&mut self.distance, "Move ", " m", 0.001..=1000.0),
            (&mut self.angle, "Turn ", "°", 0.1..=180.0),
            (&mut self.scale, "Scale ", "", 0.001..=10.0),
        ] {
            ui.add(
                DragValue::new(value)
                    .range(range)
                    .speed(0.01)
                    .prefix(prefix)
                    .suffix(suffix),
            );
        }
    }

    pub(crate) fn active(self, shift: bool) -> bool {
        self.enabled ^ shift
    }

    pub(crate) fn translate(self, origin: Vec3, delta: Vec3, axes: Option<Quat>) -> Vec3 {
        if let Some(rotation) = axes {
            let local = rotation.inverse() * delta;
            origin + rotation * (local / self.distance).round() * self.distance
        } else {
            // Stay in the axis or plane of the handle, even with an off-grid origin.
            let target = origin + delta;
            let rounded = (target / self.distance).round() * self.distance;
            Vec3::select(delta.abs().cmpgt(Vec3::splat(1e-6)), rounded, origin)
        }
    }

    pub(crate) fn rotate(self, radians: f32) -> f32 {
        let step = self.angle.to_radians();
        (radians / step).round() * step
    }

    pub(crate) fn scale(self, initial: Vec3, factor: Vec3, local: bool) -> Vec3 {
        if local {
            let factor = Vec3::ONE + ((factor - Vec3::ONE) / self.scale).round() * self.scale;
            return factor.max(Vec3::splat(1e-4));
        }
        let rounded = ((initial * factor).abs() / self.scale).round() * self.scale;
        let magnitude = rounded.max(Vec3::splat(self.scale));
        Vec3::select(
            (factor - Vec3::ONE).abs().cmpgt(Vec3::splat(1e-6)),
            magnitude / initial.abs().max(Vec3::splat(1e-6)),
            Vec3::ONE,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TransformChange {
    pub(crate) uuid: Uuid,
    pub(crate) before: Transform,
    pub(crate) after: Transform,
}

pub(crate) fn apply_transforms(
    scene: &mut Scene,
    changes: &[TransformChange],
    forward: bool,
) -> Result<()> {
    let entities = changes
        .iter()
        .map(|change| {
            scene
                .entity_by_uuid(change.uuid)
                .context("an edited entity no longer exists")
        })
        .collect::<Result<Vec<_>>>()?;
    for (entity, change) in entities.into_iter().zip(changes) {
        scene.set_transform(entity, if forward { change.after } else { change.before })?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct StartPose {
    pub(crate) uuid: Uuid,
    pub(crate) local: Transform,
    pub(crate) parent: Mat4,
}

impl StartPose {
    fn capture(scene: &Scene, uuid: Uuid) -> Result<Self> {
        let entity = scene
            .entity_by_uuid(uuid)
            .context("selected entity disappeared")?;
        let local = *scene
            .component::<Transform>(entity)
            .context("entity has no transform")?;
        let parent = parent_matrix(scene, entity)?;
        Ok(Self {
            uuid,
            local,
            parent,
        })
    }

    pub(crate) fn translate(self, world_delta: Vec3) -> Option<Transform> {
        let position = self.local.position + invert(self.parent)?.transform_vector3(world_delta);
        position.is_finite().then_some(Transform {
            position,
            ..self.local
        })
    }

    pub(crate) fn transform(self, world_delta: Mat4) -> Option<Transform> {
        decompose(invert(self.parent)? * world_delta * self.parent * self.local.matrix())
    }
}

impl EditorState {
    pub(crate) fn selection_ids(&self) -> impl DoubleEndedIterator<Item = Uuid> + '_ {
        let group = &self.placement.group;
        let group = if group.last().copied() == self.selected {
            group.as_slice()
        } else {
            &[]
        };
        group
            .iter()
            .copied()
            .chain(self.selected.filter(|_| group.is_empty()))
    }

    pub(crate) fn is_selected(&self, uuid: Uuid) -> bool {
        self.selection_ids().any(|member| member == uuid)
    }

    pub(crate) fn toggle_selection(&mut self, uuid: Uuid) -> Result<()> {
        let mut selection: Vec<_> = self.selection_ids().collect();
        if let Some(index) = selection.iter().position(|&member| member == uuid) {
            selection.remove(index);
        } else {
            selection.push(uuid);
        }
        self.set_selection(selection)
    }

    pub(crate) fn range_selection(&mut self, uuid: Uuid, visible: &[Uuid]) -> Result<()> {
        let anchor = self.placement.range_anchor.or(self.selected);
        let range = anchor
            .and_then(|anchor| visible.iter().position(|&id| id == anchor))
            .zip(visible.iter().position(|&id| id == uuid));
        if let Some((start, end)) = range {
            let mut selection: Vec<_> = visible[start.min(end)..=start.max(end)]
                .iter()
                .copied()
                .filter(|&id| id != uuid)
                .collect();
            selection.push(uuid);
            self.set_selection(selection)?;
            self.placement.range_anchor = anchor;
            Ok(())
        } else {
            self.select(uuid)
        }
    }

    pub(crate) fn set_selection(&mut self, group: Vec<Uuid>) -> Result<()> {
        for &uuid in &group {
            self.resolve(uuid)?;
        }
        self.finish_edit()?;
        self.selected = group.last().copied();
        self.placement.range_anchor = self.selected;
        self.placement.group = group;
        Ok(())
    }

    pub(crate) fn selected_roots(&self) -> Vec<Uuid> {
        let selected: Vec<_> = self.selection_ids().collect();
        let members: HashSet<_> = selected.iter().copied().collect();
        selected
            .into_iter()
            .filter(|&uuid| {
                self.scene().entity_by_uuid(uuid).is_some_and(|entity| {
                    let mut parent = self.scene().parent(entity);
                    while let Some(ancestor) = parent {
                        if self
                            .scene()
                            .uuid(ancestor)
                            .is_some_and(|id| members.contains(&id))
                        {
                            return false;
                        }
                        parent = self.scene().parent(ancestor);
                    }
                    true
                })
            })
            .collect()
    }

    pub(crate) fn selected_poses(&self) -> Result<Vec<StartPose>> {
        self.selected_roots()
            .into_iter()
            .map(|uuid| StartPose::capture(self.scene(), uuid))
            .collect()
    }

    pub(crate) fn record_placement(&mut self, poses: &[StartPose]) -> Result<()> {
        let mut changes = Vec::new();
        for pose in poses {
            let entity = self.resolve(pose.uuid)?;
            let after = *self
                .scene()
                .component::<Transform>(entity)
                .context("transform missing")?;
            if !same_pose(pose.local, after) {
                changes.push(TransformChange {
                    uuid: pose.uuid,
                    before: pose.local,
                    after,
                });
            }
        }
        if !changes.is_empty() {
            self.push(EditorCommand::PlacementTransforms { changes });
        }
        Ok(())
    }

    pub(crate) fn select_viewport(&mut self, uuid: Option<Uuid>, toggle: bool) -> Result<()> {
        if toggle {
            if let Some(uuid) = uuid {
                self.toggle_selection(uuid)?;
            }
            Ok(())
        } else {
            self.select_from_viewport(uuid)
        }
    }
}

pub(crate) fn shortcuts(
    ctx: &egui::Context,
    viewport_focused: bool,
    blocked: bool,
) -> (PlacementShortcut, ViewportActions) {
    let mut structural = PlacementShortcut::None;
    let mut viewport = ViewportActions::default();
    if !blocked && !ctx.text_edit_focused() {
        ctx.input_mut(|input| {
            for (key, action) in [
                (Key::D, PlacementShortcut::Duplicate),
                (Key::C, PlacementShortcut::Copy),
                (Key::V, PlacementShortcut::Paste),
            ] {
                if input.consume_key(Modifiers::COMMAND, key) {
                    structural = action;
                }
            }
            let delete = input.consume_key(Modifiers::NONE, Key::Delete);
            // The key physically labeled Delete sends Backspace on Mac
            // notebooks. Text inputs have already been excluded above.
            #[cfg(target_os = "macos")]
            let delete = delete || input.consume_key(Modifiers::NONE, Key::Backspace);
            if delete {
                structural = PlacementShortcut::Delete;
            }
            if viewport_focused {
                viewport.frame = input.consume_key(Modifiers::NONE, Key::F);
                viewport.drop = input.consume_key(Modifiers::NONE, Key::End);
            }
        });
    }
    (structural, viewport)
}

#[derive(Clone, Copy)]
pub(crate) enum PlacementShortcut {
    None,
    Duplicate,
    Copy,
    Paste,
    Delete,
}
