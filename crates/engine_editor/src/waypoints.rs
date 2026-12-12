use anyhow::{Context, Result, ensure};
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Ui};
use engine_scene::{Entity, Scene, SerializedEntity, Uuid, Waypoint};
use glam::Vec4;
use std::collections::{BTreeMap, HashSet};

use crate::{
    camera::EditorCamera,
    state::{EditorMode, EditorState},
    undo::EditorCommand,
};

const MARKER_RADIUS: f32 = 4.5;
const MARKER_HIT_RADIUS: f32 = 9.0;
const POINT_COLOR: Color32 = Color32::from_rgb(79, 212, 219);
const SELECTED_COLOR: Color32 = Color32::from_rgb(255, 190, 83);

#[derive(Debug)]
pub(crate) struct LinkChange {
    point: Uuid,
    before: Waypoint,
    after: Waypoint,
}

pub(crate) fn apply_links(scene: &mut Scene, changes: &[LinkChange], redo: bool) -> Result<()> {
    // Resolve every endpoint before changing either side of an edge.
    let points = changes
        .iter()
        .map(|change| {
            scene
                .entity_by_uuid(change.point)
                .filter(|&entity| scene.component::<Waypoint>(entity).is_some())
                .context("waypoint was deleted")
        })
        .collect::<Result<Vec<_>>>()?;
    for (point, change) in points.into_iter().zip(changes) {
        let value = if redo { &change.after } else { &change.before };
        scene.set_waypoint(point, value.clone())?;
    }
    Ok(())
}

impl EditorState {
    pub(crate) fn selected_waypoints(&self) -> Option<(Uuid, Uuid, bool, bool)> {
        let scene = self.scene();
        let mut selected = self.selection_ids();
        let (a, b) = (selected.next()?, selected.next()?);
        if a == b || selected.next().is_some() {
            return None;
        }
        let a_linked = scene
            .component::<Waypoint>(scene.entity_by_uuid(a)?)?
            .links
            .contains(&b);
        let b_linked = scene
            .component::<Waypoint>(scene.entity_by_uuid(b)?)?
            .links
            .contains(&a);
        Some((a, b, a_linked && b_linked, a_linked || b_linked))
    }

    pub(crate) fn set_waypoint_link(&mut self, a: Uuid, b: Uuid, linked: bool) -> Result<()> {
        ensure!(
            self.mode() == EditorMode::Edit,
            "waypoint links can only be edited in Edit"
        );
        ensure!(a != b || !linked, "a waypoint cannot link to itself");
        self.finish_edit()?;
        let mut changes = Vec::with_capacity(2);
        push_link_change(self.scene(), &mut changes, a, b, linked)?;
        if a != b && (linked || waypoint_exists(self.scene(), b)) {
            push_link_change(self.scene(), &mut changes, b, a, linked)?;
        }
        if !changes.is_empty() {
            apply_links(self.scene_mut(), &changes, true)?;
            self.push(EditorCommand::WaypointLinks { changes });
        }
        Ok(())
    }
}

fn waypoint_exists(scene: &Scene, id: Uuid) -> bool {
    scene
        .entity_by_uuid(id)
        .is_some_and(|entity| scene.component::<Waypoint>(entity).is_some())
}

fn push_link_change(
    scene: &Scene,
    changes: &mut Vec<LinkChange>,
    point: Uuid,
    neighbor: Uuid,
    linked: bool,
) -> Result<()> {
    let entity = scene
        .entity_by_uuid(point)
        .context("waypoint was deleted")?;
    let before = (*scene
        .component::<Waypoint>(entity)
        .context("entity is not a waypoint")?)
    .clone();
    let mut after = before.clone();
    if linked {
        if !after.links.contains(&neighbor) {
            after.links.push(neighbor);
        }
    } else {
        after.links.retain(|&id| id != neighbor);
    }
    if before.links != after.links {
        changes.push(LinkChange {
            point,
            before,
            after,
        });
    }
    Ok(())
}

/// Calculate the backlinks affected by deleting a component or subtree.
pub(crate) fn removed_links(
    scene: &Scene,
    remove: impl Fn(Entity, Uuid) -> bool,
) -> Vec<LinkChange> {
    let mut changes = Vec::new();
    scene.visit_waypoints(|entity, id, point, _| {
        if remove(entity, id)
            || !point.links.iter().any(|&link| {
                scene
                    .entity_by_uuid(link)
                    .is_some_and(|entity| remove(entity, link))
            })
        {
            return;
        }
        let mut after = point.clone();
        after.links.retain(|&link| {
            scene
                .entity_by_uuid(link)
                .is_none_or(|entity| !remove(entity, link))
        });
        changes.push(LinkChange {
            point: id,
            before: point.clone(),
            after,
        });
    });
    changes
}

pub(crate) fn normalize_copied_points(
    scene: &Scene,
    records: &mut [SerializedEntity],
    mapping: &BTreeMap<Uuid, Uuid>,
) -> Result<()> {
    let mut names = HashSet::new();
    scene.visit_waypoints(|_, _, point, _| {
        names.insert(point.name.clone());
    });
    let copies: HashSet<_> = mapping.values().copied().collect();
    for record in records {
        let Some(value) = record.components.get_mut("Waypoint") else {
            continue;
        };
        let mut point: Waypoint = value.clone().into_rust()?;
        // Cloning a subset carries internal edges, not one-way backlinks to
        // old vertices. A copy of a name never steals a schedule target.
        point.links.retain(|id| copies.contains(id));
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

pub(crate) fn toolbar_controls(
    ui: &mut Ui,
    editor: &EditorState,
    shown: &mut bool,
    enabled: bool,
) -> Option<crate::toolbar::Action> {
    ui.add_enabled_ui(enabled, |ui| {
        ui.checkbox(shown, "Waypoints")
            .on_hover_text("Show route points and links in Edit.");
        let points = editor.selected_waypoints();
        let link = ui
            .add_enabled(
                points.is_some_and(|(_, _, all, _)| !all),
                egui::Button::new("Link"),
            )
            .on_disabled_hover_text("Select two waypoints without a complete link.")
            .clicked();
        let unlink = ui
            .add_enabled(
                points.is_some_and(|(_, _, _, any)| any),
                egui::Button::new("Unlink"),
            )
            .on_disabled_hover_text("Select two linked waypoints.")
            .clicked();
        points.and_then(|(a, b, _, _)| {
            (link || unlink).then_some(crate::toolbar::Action::WaypointLink { a, b, linked: link })
        })
    })
    .inner
}

/// Draw a clipped editor overlay and return the nearest marker to a pick,
/// ordered by screen-space distance, then camera depth, then UUID.
pub(crate) fn overlay(
    ui: &Ui,
    editor: &EditorState,
    rect: Rect,
    camera: EditorCamera,
    aspect: f32,
    pick: Option<Pos2>,
) -> Option<Uuid> {
    let view_projection = EditorCamera::projection(aspect) * camera.view();
    let painter = ui.painter().with_clip_rect(rect);
    let scene = editor.scene();
    scene.visit_waypoints(|_, id, point, position| {
        let a = view_projection * position.extend(1.0);
        for &neighbor in &point.links {
            let Some(entity) = scene.entity_by_uuid(neighbor) else {
                continue;
            };
            let Some(other) = scene.component::<Waypoint>(entity) else {
                continue;
            };
            // Draw a valid edge only once. An asymmetric edge from a hand-
            // edited scene still appears, so the owner can inspect it.
            if id == neighbor || (id > neighbor && other.links.contains(&id)) {
                continue;
            }
            if let Some(position) = scene.world_position_now(entity) {
                let b = view_projection * position.extend(1.0);
                if let Some([a, b]) = edge_to_screen(rect, a, b) {
                    painter.line_segment([a, b], Stroke::new(1.5, POINT_COLOR));
                }
            }
        }
    });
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
        painter.circle_filled(pos, MARKER_RADIUS, color);
        painter.text(
            pos + egui::vec2(MARKER_RADIUS + 4.0, 0.0),
            Align2::LEFT_CENTER,
            &point.name,
            FontId::proportional(12.0),
            color,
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

fn edge_to_screen(rect: Rect, mut a: Vec4, mut b: Vec4) -> Option<[Pos2; 2]> {
    // Match wgpu's clip volume. Clip before division to keep links crossing
    // the near plane or viewport border continuous and bounded.
    for plane in [
        Vec4::new(0.0, 0.0, 1.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0, 1.0),
        Vec4::new(1.0, 0.0, 0.0, 1.0),
        Vec4::new(-1.0, 0.0, 0.0, 1.0),
        Vec4::new(0.0, 1.0, 0.0, 1.0),
        Vec4::new(0.0, -1.0, 0.0, 1.0),
    ] {
        let (da, db) = (plane.dot(a), plane.dot(b));
        match (da >= 0.0, db >= 0.0) {
            (false, false) => return None,
            (false, true) => a = a.lerp(b, da / (da - db)),
            (true, false) => b = b.lerp(a, db / (db - da)),
            (true, true) => (),
        }
    }
    Some([to_screen(rect, a)?, to_screen(rect, b)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::logging::LogBuffer;

    fn point(state: &mut EditorState, name: &str) -> Result<Uuid> {
        let entity = state.scene_mut().spawn()?;
        state.scene_mut().set_waypoint(
            entity,
            Waypoint {
                name: name.into(),
                links: vec![],
            },
        )?;
        state.scene().uuid(entity).context("fixture UUID")
    }

    fn links(state: &EditorState, point: Uuid) -> Result<Vec<Uuid>> {
        Ok(state
            .scene()
            .component::<Waypoint>(state.resolve(point)?)
            .context("fixture point")?
            .links
            .clone())
    }

    #[test]
    fn link_and_unlink_both_endpoints_in_one_undo_step() -> Result<()> {
        let mut editor = EditorState::new(LogBuffer::new(8))?;
        let (a, b) = (point(&mut editor, "a")?, point(&mut editor, "b")?);
        editor.set_selection(vec![a, b])?;
        assert_eq!(editor.selected_waypoints(), Some((a, b, false, false)));
        editor.set_waypoint_link(a, b, true)?;
        editor.set_waypoint_link(b, a, true)?;
        assert_eq!(editor.selected_waypoints(), Some((a, b, true, true)));
        assert_eq!(links(&editor, a)?, [b]);
        assert_eq!(links(&editor, b)?, [a]);

        editor.undo_or_redo(false)?;
        assert!(links(&editor, a)?.is_empty() && links(&editor, b)?.is_empty());
        editor.undo_or_redo(true)?;
        assert_eq!(links(&editor, a)?, [b]);
        assert_eq!(links(&editor, b)?, [a]);
        editor.set_waypoint_link(a, b, false)?;
        assert!(links(&editor, a)?.is_empty() && links(&editor, b)?.is_empty());
        editor.undo_or_redo(false)?;
        assert_eq!(links(&editor, a)?, [b]);
        assert_eq!(links(&editor, b)?, [a]);
        Ok(())
    }

    #[test]
    fn deleting_linked_point_or_component_clears_and_undo_restores_backlinks() -> Result<()> {
        let mut editor = EditorState::new(LogBuffer::new(8))?;
        let (a, b) = (point(&mut editor, "a")?, point(&mut editor, "b")?);
        editor.set_waypoint_link(a, b, true)?;
        editor.remove_component(a, "Waypoint")?;
        assert!(links(&editor, b)?.is_empty());
        editor.undo_or_redo(false)?;
        assert_eq!(links(&editor, b)?, [a]);
        assert_eq!(links(&editor, a)?, [b]);

        editor.delete_entity(b)?;
        assert!(links(&editor, a)?.is_empty());
        editor.undo_or_redo(false)?;
        assert_eq!(links(&editor, a)?, [b]);
        assert_eq!(links(&editor, b)?, [a]);
        Ok(())
    }

    #[test]
    fn copied_waypoints_keep_internal_edges_but_not_backlinks_to_originals() -> Result<()> {
        use crate::placement::PlacementShortcut::Duplicate;

        let mut editor = EditorState::new(LogBuffer::new(8))?;
        let (a, b, c) = (
            point(&mut editor, "a")?,
            point(&mut editor, "b")?,
            point(&mut editor, "c")?,
        );
        editor.set_waypoint_link(a, b, true)?;
        editor.set_waypoint_link(b, c, true)?;
        editor.set_selection(vec![a, b])?;
        editor.apply_placement_shortcut(Duplicate)?;
        let mut duplicated = editor.selection_ids();
        let a_copy = duplicated.next().context("first duplicate")?;
        let b_copy = duplicated.next().context("second duplicate")?;
        assert!(duplicated.next().is_none());
        assert_eq!(links(&editor, a_copy)?, [b_copy]);
        assert_eq!(links(&editor, b_copy)?, [a_copy]);
        assert_eq!(links(&editor, c)?, [b]);
        let name = &editor
            .scene()
            .component::<Waypoint>(editor.resolve(b_copy)?)
            .context("copied waypoint")?
            .name;
        assert_eq!(name, "b_2");
        Ok(())
    }

    #[test]
    fn clipped_waypoint_edge_keeps_the_front_half_when_one_point_is_behind() {
        let rect = Rect::from_min_max(Pos2::ZERO, egui::pos2(100.0, 100.0));
        let a = Vec4::new(0.0, 0.0, -1.0, -0.5);
        let b = Vec4::new(0.5, 0.0, 0.5, 1.0);
        let Some([a, b]) = edge_to_screen(rect, a, b) else {
            panic!("visible interval must survive clipping")
        };
        assert!((a.x - 83.3333).abs() < 0.01);
        assert_eq!(b, egui::pos2(75.0, 50.0));
        assert!(edge_to_screen(rect, Vec4::splat(-1.0), Vec4::splat(-2.0)).is_none());
    }
}
