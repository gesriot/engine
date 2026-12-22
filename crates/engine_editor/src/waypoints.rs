use anyhow::{Context, Result};
use egui::{Align2, Color32, FontId, Pos2, Rect, Ui};
use engine_scene::{Scene, SerializedEntity, Uuid, Waypoint};
use glam::Vec4;
use std::collections::HashSet;

use crate::{camera::EditorCamera, navigation_view::NavigationView, state::EditorState};

const MARKER_RADIUS: f32 = 4.5;
const MARKER_HIT_RADIUS: f32 = 9.0;
const POINT_COLOR: Color32 = Color32::from_rgb(79, 212, 219);
const SELECTED_COLOR: Color32 = Color32::from_rgb(255, 190, 83);
const OFF_MAP_COLOR: Color32 = Color32::from_rgb(255, 84, 72);

pub(crate) fn normalize_copied_points(
    scene: &Scene,
    records: &mut [SerializedEntity],
) -> Result<()> {
    let mut names = HashSet::new();
    scene.visit_waypoints(|_, _, point, _| {
        names.insert(point.name.clone());
    });
    for record in records {
        let Some(value) = record.components.get_mut("Waypoint") else {
            continue;
        };
        let mut point: Waypoint = value.clone().into_rust()?;
        // A copy never steals the target of a schedule.
        if !names.insert(point.name.clone()) {
            let name = (2u32..)
                .map(|n| format!("{}_{n}", point.name))
                .find(|name| names.insert(name.clone()))
                .context("could not allocate a unique waypoint name")?;
            point.name = name;
        }
        *value = ron::from_str(&ron::to_string(&point)?)?;
    }
    Ok(())
}

/// Draw a clipped editor overlay and return the nearest marker to a pick,
/// ordered by screen-space distance, then camera depth, then UUID.
pub(crate) fn overlay(
    ui: &Ui,
    editor: &EditorState,
    navigation: &NavigationView,
    rect: Rect,
    camera: EditorCamera,
    aspect: f32,
    pick: Option<Pos2>,
) -> Option<Uuid> {
    let view_projection = EditorCamera::projection(aspect) * camera.view();
    let painter = ui.painter().with_clip_rect(rect);
    let scene = editor.scene();
    let mut hit: Option<(f32, f32, Uuid)> = None;
    scene.visit_waypoints(|_, id, point, position| {
        let clip = view_projection * position.extend(1.0);
        if clip.z < 0.0 || clip.z > clip.w {
            return;
        }
        let Some(pos) = to_screen(rect, clip) else {
            return;
        };
        if !rect.expand(MARKER_HIT_RADIUS).contains(pos) {
            return;
        }
        let selected = editor.is_selected(id);
        let color = if selected {
            SELECTED_COLOR
        } else {
            POINT_COLOR
        };
        painter.circle_filled(pos, MARKER_RADIUS + 1.0, Color32::BLACK);
        let marker = if navigation.is_off(position) {
            OFF_MAP_COLOR
        } else {
            color
        };
        painter.circle_filled(pos, MARKER_RADIUS, marker);
        painter.text(
            pos + egui::vec2(MARKER_RADIUS + 4.0, 0.0),
            Align2::LEFT_CENTER,
            &point.name,
            FontId::proportional(12.0),
            if selected { color } else { marker },
        );
        if let Some(pointer) = pick {
            let distance = pointer.distance_sq(pos);
            let better = hit.is_none_or(|(distance_old, depth_old, id_old)| {
                distance
                    .total_cmp(&distance_old)
                    .then(clip.w.total_cmp(&depth_old))
                    .then(id.cmp(&id_old))
                    .is_lt()
            });
            if distance <= MARKER_HIT_RADIUS * MARKER_HIT_RADIUS && better {
                hit = Some((distance, clip.w, id));
            }
        }
    });
    hit.map(|(_, _, id)| id)
}

fn to_screen(rect: Rect, clip: Vec4) -> Option<Pos2> {
    if !clip.is_finite() || clip.w <= 0.0 {
        return None;
    }
    let pos = rect.center()
        + egui::vec2(
            clip.x / clip.w * rect.width(),
            -clip.y / clip.w * rect.height(),
        ) * 0.5;
    (pos.x.is_finite() && pos.y.is_finite()).then_some(pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::logging::LogBuffer;

    #[test]
    fn a_copied_waypoint_gets_a_name_of_its_own() -> Result<()> {
        use crate::placement::PlacementShortcut::Duplicate;

        let mut editor = EditorState::new(LogBuffer::new(8))?;
        let entity = editor.scene_mut().spawn()?;
        let point = Waypoint {
            name: "bench".into(),
        };
        editor.scene_mut().set_waypoint(entity, point)?;
        let id = editor.scene().uuid(entity).context("fixture UUID")?;
        editor.set_selection(vec![id])?;
        editor.apply_placement_shortcut(Duplicate)?;
        let copy = editor.selection_ids().next().context("the duplicate")?;
        assert_ne!(copy, id);
        let name = |id| -> Result<String> {
            let point = editor.scene().component::<Waypoint>(editor.resolve(id)?);
            Ok(point.context("a waypoint")?.name.clone())
        };
        assert_eq!((name(id)?, name(copy)?), ("bench".into(), "bench_2".into()));
        Ok(())
    }
}
