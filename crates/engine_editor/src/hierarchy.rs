use std::collections::HashSet;

use egui::{Align2, Button, Color32, Rect, Sense, Ui, vec2};
use engine_assets::AssetPath;
use engine_scene::{
    AudioSource, CameraComponent, CharacterController, Entity, LightComponent, MeshComponent,
    Scene, ScriptComponent, Tag, Terrain, Uuid, Waypoint,
};

use crate::{
    asset_browser::AssetDrag,
    prefab_editor,
    state::{EditorMode, EditorState, Primitive},
    toolbar,
};

const INDENT: f32 = 14.0;
const ICON_WIDTH: f32 = 18.0;

#[derive(Default)]
pub(crate) struct Hierarchy {
    collapsed: HashSet<Uuid>,
    filter: String,
    /// The last selection scrolled into view, so later scrolling is free.
    revealed: Option<Uuid>,
    rename: Option<Rename>,
}

struct Rename {
    uuid: Uuid,
    name: String,
    focus: bool,
}

pub(crate) enum HierarchyDrag {
    Entity(Uuid),
    Gltf(AssetPath),
}

impl HierarchyDrag {
    fn drop_action(&self, parent: Option<Uuid>) -> HierarchyAction {
        match self {
            Self::Entity(entity) => HierarchyAction::Move(*entity, parent),
            Self::Gltf(path) => HierarchyAction::Import(path.clone(), parent),
        }
    }
}

pub(crate) enum HierarchyAction {
    Select(Uuid),
    Frame(Uuid),
    Rename(Uuid, String),
    ToggleSelection(Uuid),
    RangeSelection(Uuid, Vec<Uuid>),
    Create(Option<Uuid>, Option<Primitive>),
    Delete(Uuid),
    Move(Uuid, Option<Uuid>),
    Import(AssetPath, Option<Uuid>),
    Instantiate(AssetPath, Option<Uuid>),
    CreatePrefab(Uuid),
}

impl Hierarchy {
    pub(crate) fn show(&mut self, ui: &mut Ui, state: &EditorState) -> Vec<HierarchyAction> {
        let editable = state.mode() == EditorMode::Edit;
        ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text("🔍 Search")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(2.0);
        egui::ScrollArea::both()
            .auto_shrink([false; 2])
            .show(ui, |ui| self.tree(ui, state, editable))
            .inner
    }

    fn tree(&mut self, ui: &mut Ui, state: &EditorState, editable: bool) -> Vec<HierarchyAction> {
        if state.scene().roots().is_empty() {
            ui.weak("Right-click to create an entity.");
        }
        let reveal = state.selected.filter(|_| state.selected != self.revealed);
        self.revealed = state.selected;
        if let Some(uuid) = reveal {
            self.expand_ancestors(state, uuid);
        }
        if editable
            && ui.input(|input| input.key_pressed(egui::Key::F2))
            && !ui.ctx().text_edit_focused()
            && let Some(uuid) = state.selected
        {
            self.start_rename(state, uuid);
        }

        let filter = self.filter.trim().to_lowercase();
        let mut actions = Vec::new();
        let mut visible_order = Vec::new();
        let mut range_clicked = None;
        let mut nodes: Vec<_> = state
            .scene()
            .roots()
            .iter()
            .rev()
            .map(|&entity| (entity, 0_u32))
            .collect();
        while let Some((entity, depth)) = nodes.pop() {
            if state.scene().equipment_visual_owner(entity).is_some() {
                continue;
            }
            let Some(uuid) = state.scene().uuid(entity) else {
                continue;
            };
            let children = state.scene().children(entity);
            if !filter.is_empty() || !self.collapsed.contains(&uuid) {
                nodes.extend(
                    children
                        .iter()
                        .flat_map(|children| children.0.iter().rev())
                        .map(|&child| (child, depth + 1)),
                );
            }
            let tag = state.scene().component::<Tag>(entity);
            let name = tag.as_ref().map_or("Entity", |tag| tag.0.as_str());
            if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                continue;
            }
            visible_order.push(uuid);
            let prefab = state.scene().prefab_node(entity);
            let locked = prefab.is_some_and(|node| node.root_uuid != uuid);
            // Search results are a flat list: their parents may be hidden.
            let depth = if filter.is_empty() { depth } else { 0 };
            let expanded = (filter.is_empty()
                && children.as_ref().is_some_and(|children| {
                    children
                        .0
                        .iter()
                        .any(|&child| state.scene().equipment_visual_owner(child).is_none())
                }))
            .then(|| !self.collapsed.contains(&uuid));
            ui.push_id(uuid, |ui| {
                ui.horizontal(|ui| {
                    if let Some(finished) = self.rename_field(ui, uuid, depth) {
                        actions.extend(finished);
                        return;
                    }
                    let (response, toggled) = tree_row(
                        ui,
                        &Row {
                            name,
                            icon: entity_icon(state.scene(), entity),
                            depth,
                            expanded,
                            selected: state.is_selected(uuid),
                            prefab: prefab.is_some(),
                        },
                    );
                    if toggled && !self.collapsed.remove(&uuid) {
                        self.collapsed.insert(uuid);
                    }
                    if reveal == Some(uuid) {
                        response.scroll_to_me(None);
                    }
                    let response = match prefab {
                        Some(_) if locked => response.on_hover_text("Part of a prefab instance"),
                        Some(_) => response.on_hover_text("Prefab instance"),
                        None => response,
                    };
                    // A prefab member cannot move, but dragging it onto an
                    // Inspector entity field is a valid way to reference it.
                    response.dnd_set_drag_payload(HierarchyDrag::Entity(uuid));
                    if response.double_clicked() {
                        actions.push(HierarchyAction::Frame(uuid));
                    } else if response.clicked() && !toggled {
                        let modifiers = ui.input(|input| input.modifiers);
                        if modifiers.shift {
                            range_clicked = Some(uuid);
                        } else if modifiers.command {
                            actions.push(HierarchyAction::ToggleSelection(uuid));
                        } else {
                            actions.push(HierarchyAction::Select(uuid));
                        }
                    }
                    let hovered = is_drop_target(&response);
                    if let Some(drop) = take_drop(&response, Some(uuid)) {
                        actions.push(drop);
                        self.collapsed.remove(&uuid);
                    }
                    if hovered {
                        ui.painter().rect_stroke(
                            response.rect,
                            3.0,
                            ui.visuals().selection.stroke,
                            egui::StrokeKind::Inside,
                        );
                    }
                    response.context_menu(|ui| {
                        if ui
                            .add_enabled(editable, Button::new("Rename").shortcut_text("F2"))
                            .clicked()
                        {
                            self.start_rename(state, uuid);
                            ui.close();
                        }
                        ui.separator();
                        create_menu(ui, &mut actions);
                        ui.separator();
                        if ui.button("Create Child").clicked() {
                            actions.push(HierarchyAction::Create(Some(uuid), None));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                state.mode() == EditorMode::Edit && prefab.is_none(),
                                Button::new("Create Prefab"),
                            )
                            .clicked()
                        {
                            actions.push(HierarchyAction::CreatePrefab(uuid));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                !locked && state.scene().parent(entity).is_some(),
                                Button::new("Unparent"),
                            )
                            .clicked()
                        {
                            actions.push(HierarchyAction::Move(uuid, None));
                            ui.close();
                        }
                        if ui
                            .add_enabled(!locked, Button::new("Delete"))
                            .on_disabled_hover_text("Unpack the instance first.")
                            .clicked()
                        {
                            actions.push(HierarchyAction::Delete(uuid));
                            ui.close();
                        }
                    });
                });
            });
        }

        if let Some(uuid) = range_clicked {
            actions.push(HierarchyAction::RangeSelection(uuid, visible_order));
        }
        let empty = ui.allocate_response(
            egui::vec2(ui.available_width(), ui.available_height().max(26.0)),
            Sense::click(),
        );
        empty.context_menu(|ui| create_menu(ui, &mut actions));
        if let Some(drop) = take_drop(&empty, None) {
            actions.push(drop);
        }
        actions
    }

    fn expand_ancestors(&mut self, state: &EditorState, uuid: Uuid) {
        let mut entity = state.scene().entity_by_uuid(uuid);
        while let Some(parent) = entity.and_then(|entity| state.scene().parent(entity)) {
            if let Some(uuid) = state.scene().uuid(parent) {
                self.collapsed.remove(&uuid);
            }
            entity = Some(parent);
        }
    }

    fn start_rename(&mut self, state: &EditorState, uuid: Uuid) {
        let name = state
            .scene()
            .entity_by_uuid(uuid)
            .and_then(|entity| state.scene().component::<Tag>(entity))
            .map_or_else(|| "Entity".to_owned(), |tag| tag.0.clone());
        self.rename = Some(Rename {
            uuid,
            name,
            focus: true,
        });
    }

    /// Draw the name editor in place of a row. The outer `None` means that
    /// this row is not being renamed.
    fn rename_field(
        &mut self,
        ui: &mut Ui,
        uuid: Uuid,
        depth: u32,
    ) -> Option<Option<HierarchyAction>> {
        let rename = self.rename.as_mut().filter(|rename| rename.uuid == uuid)?;
        ui.add_space(row_indent(depth) + INDENT + ICON_WIDTH);
        let response = ui
            .add(egui::TextEdit::singleline(&mut rename.name).desired_width(ui.available_width()));
        if std::mem::take(&mut rename.focus) {
            response.request_focus();
            return Some(None);
        }
        if !response.lost_focus() {
            return Some(None);
        }
        let name = rename.name.trim().to_owned();
        self.rename = None;
        let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
        Some((!cancelled && !name.is_empty()).then_some(HierarchyAction::Rename(uuid, name)))
    }

    /// Returns true when the viewport should frame the selection.
    pub(crate) fn apply(&mut self, state: &mut EditorState, actions: Vec<HierarchyAction>) -> bool {
        let mut frame = false;
        for action in actions {
            let result = match action {
                HierarchyAction::Select(uuid) => state.select(uuid),
                HierarchyAction::Frame(uuid) => {
                    frame = true;
                    state.select(uuid)
                }
                HierarchyAction::Rename(uuid, name) => state.rename_entity(uuid, name),
                HierarchyAction::ToggleSelection(uuid) => state.toggle_selection(uuid),
                HierarchyAction::RangeSelection(uuid, order) => state.range_selection(uuid, &order),
                HierarchyAction::Create(parent, primitive) => {
                    if let Some(parent) = parent {
                        self.collapsed.remove(&parent);
                    }
                    state.create_entity(parent, primitive)
                }
                HierarchyAction::Delete(uuid) => state.delete_entity(uuid),
                HierarchyAction::Import(path, parent) => state.import_gltf(&path, parent),
                HierarchyAction::Instantiate(path, parent) => {
                    state.instantiate_prefab(&path, parent, glam::Vec3::ZERO)
                }
                HierarchyAction::CreatePrefab(uuid) => {
                    state.queue_document(toolbar::Action::CreatePrefab(uuid));
                    Ok(())
                }
                HierarchyAction::Move(uuid, parent) => {
                    if let Err(error) = state.reparent(uuid, parent) {
                        tracing::warn!(%error, "Hierarchy move rejected");
                    }
                    continue;
                }
            };
            if let Err(error) = result {
                tracing::error!(%error, "Hierarchy edit failed");
            }
        }
        frame
    }
}

pub(crate) struct Row<'a> {
    pub(crate) name: &'a str,
    pub(crate) icon: (&'static str, Color32),
    pub(crate) depth: u32,
    /// `None` for a row without children.
    pub(crate) expanded: Option<bool>,
    pub(crate) selected: bool,
    pub(crate) prefab: bool,
}

const MIN_NAME_WIDTH: f32 = 80.0;

fn row_indent(depth: u32) -> f32 {
    INDENT * depth.min(40) as f32
}

/// A full-width, left-aligned row. Returns whether its triangle was clicked.
pub(crate) fn tree_row(ui: &mut Ui, row: &Row<'_>) -> (egui::Response, bool) {
    let left = row_indent(row.depth);
    let text_left = left + INDENT + ICON_WIDTH;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple_singleline(
        row.name.to_owned(),
        font.clone(),
        Color32::PLACEHOLDER,
    );
    // A long name ends in "…". Only deep nesting makes the tree scroll sideways.
    let text_width = (ui.available_width() - text_left - 6.0).max(MIN_NAME_WIDTH);
    job.wrap = egui::text::TextWrapping::truncate_at_width(text_width);
    let name = ui.painter().layout_job(job);
    let size = vec2(
        ui.available_width().max(text_left + name.size().x + 6.0),
        ui.spacing().interact_size.y,
    );
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    if name.elided {
        response = response.on_hover_text(row.name);
    }
    let toggle = row.expanded.map(|expanded| {
        let center = rect.left_center() + vec2(left + INDENT * 0.5, 0.0);
        let area = Rect::from_center_size(center, vec2(INDENT, size.y));
        let toggle = ui.interact(area, response.id.with("toggle"), Sense::click());
        (toggle, center, expanded)
    });
    let visuals = ui.visuals();
    let fill = if row.selected {
        Some(visuals.selection.bg_fill)
    } else if response.hovered() {
        Some(visuals.widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    let text_color = if row.selected {
        visuals.selection.stroke.color
    } else if row.prefab {
        Color32::from_rgb(122, 178, 238)
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let guide = visuals.widgets.noninteractive.bg_stroke;
    let painter = ui.painter();
    if let Some(fill) = fill {
        painter.rect_filled(rect, 2.0, fill);
    }
    for level in 0..row.depth.min(40) {
        let x = rect.left() + row_indent(level) + INDENT * 0.5;
        painter.vline(x, rect.y_range(), guide);
    }
    if let Some((_, center, expanded)) = &toggle {
        paint_triangle(painter, *center, *expanded, text_color);
    }
    let (icon, icon_color) = row.icon;
    painter.text(
        rect.left_center() + vec2(left + INDENT + ICON_WIDTH * 0.5 - 1.0, 0.0),
        Align2::CENTER_CENTER,
        icon,
        font,
        icon_color,
    );
    let text_top = rect.center().y - name.size().y * 0.5;
    painter.galley(
        egui::pos2(rect.left() + text_left, text_top),
        name,
        text_color,
    );
    (
        response,
        toggle.is_some_and(|(toggle, ..)| toggle.clicked()),
    )
}

/// Drawn as a shape, so it cannot depend on what the font contains.
pub(crate) fn paint_triangle(
    painter: &egui::Painter,
    center: egui::Pos2,
    down: bool,
    color: Color32,
) {
    let points = if down {
        [vec2(-4.0, -2.5), vec2(4.0, -2.5), vec2(0.0, 3.0)]
    } else {
        [vec2(-2.5, -4.0), vec2(3.0, 0.0), vec2(-2.5, 4.0)]
    };
    painter.add(egui::Shape::convex_polygon(
        points.map(|offset| center + offset).to_vec(),
        color,
        egui::Stroke::NONE,
    ));
}

fn entity_icon(scene: &Scene, entity: Entity) -> (&'static str, Color32) {
    let is = |present: bool, icon, [r, g, b]: [u8; 3]| {
        present.then_some((icon, Color32::from_rgb(r, g, b)))
    };
    is(
        scene.component::<CameraComponent>(entity).is_some(),
        "🎥",
        [130, 190, 240],
    )
    .or_else(|| {
        is(
            scene.component::<LightComponent>(entity).is_some(),
            "💡",
            [246, 214, 110],
        )
    })
    .or_else(|| {
        is(
            scene.component::<Terrain>(entity).is_some(),
            "🗺",
            [140, 200, 120],
        )
    })
    .or_else(|| {
        let character = scene.component::<CharacterController>(entity).is_some();
        is(character, "👤", [226, 164, 120])
    })
    .or_else(|| {
        is(
            scene.component::<Waypoint>(entity).is_some(),
            "📍",
            [232, 128, 128],
        )
    })
    .or_else(|| {
        is(
            scene.component::<AudioSource>(entity).is_some(),
            "🔊",
            [176, 156, 236],
        )
    })
    .or_else(|| {
        is(
            scene.component::<MeshComponent>(entity).is_some(),
            "📦",
            [170, 176, 184],
        )
    })
    .or_else(|| {
        is(
            scene.component::<ScriptComponent>(entity).is_some(),
            "📜",
            [150, 206, 190],
        )
    })
    .unwrap_or(("◻", Color32::from_gray(130)))
}

fn is_drop_target(response: &egui::Response) -> bool {
    response.dnd_hover_payload::<HierarchyDrag>().is_some()
        || response
            .dnd_hover_payload::<AssetDrag>()
            .is_some_and(|asset| prefab_editor::is_prefab(&asset.0))
}

fn take_drop(response: &egui::Response, parent: Option<Uuid>) -> Option<HierarchyAction> {
    if response.dnd_hover_payload::<HierarchyDrag>().is_some() {
        return response
            .dnd_release_payload::<HierarchyDrag>()
            .map(|drag| drag.drop_action(parent));
    }
    (response
        .dnd_hover_payload::<AssetDrag>()
        .is_some_and(|asset| prefab_editor::is_prefab(&asset.0)))
    .then(|| response.dnd_release_payload::<AssetDrag>())
    .flatten()
    .map(|asset| HierarchyAction::Instantiate(asset.0.clone(), parent))
}

fn create_menu(ui: &mut Ui, actions: &mut Vec<HierarchyAction>) {
    for (label, primitive) in [
        ("Create Empty", None),
        ("Create Cube", Some(Primitive::Cube)),
        ("Create Sphere", Some(Primitive::Sphere)),
        ("Create Plane", Some(Primitive::Plane)),
    ] {
        if ui.button(label).clicked() {
            actions.push(HierarchyAction::Create(None, primitive));
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_shortened_to_the_panel_width() {
        let ctx = egui::Context::default();
        let mut widths = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_max_width(160.0);
            for name in ["Sun", "Player (click Viewport for WASD / Space / Shift)"] {
                let row = Row {
                    name,
                    icon: ("📦", Color32::WHITE),
                    depth: 0,
                    expanded: None,
                    selected: false,
                    prefab: false,
                };
                widths.push(tree_row(ui, &row).0.rect.width());
            }
        });
        output.textures_delta.clear();
        assert_eq!(widths, [160.0, 160.0]);
    }
}
