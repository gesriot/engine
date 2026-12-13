use std::collections::HashSet;

use egui::{Button, Sense, Ui};
use engine_assets::AssetPath;
use engine_scene::{Tag, Uuid};

use crate::{
    asset_browser::AssetDrag,
    prefab_editor,
    state::{EditorMode, EditorState, Primitive},
    toolbar,
};

#[derive(Default)]
pub(crate) struct Hierarchy {
    collapsed: HashSet<Uuid>,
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
        if state.scene().roots().is_empty() {
            ui.weak("Right-click to create an entity.");
        }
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
            visible_order.push(uuid);
            let children = state.scene().children(entity);
            let tag = state.scene().component::<Tag>(entity);
            let name = tag.as_ref().map_or("Entity", |tag| tag.0.as_str());
            let prefab = state.scene().prefab_node(entity);
            let locked = prefab.is_some_and(|node| node.root_uuid != uuid);
            let row_name = match prefab {
                Some(_) if locked => format!("[Node] {name}").into(),
                Some(_) => format!("[Prefab] {name}").into(),
                None => egui::WidgetText::from(name),
            };
            ui.push_id(uuid, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(14.0 * depth.min(40) as f32);
                    if children.as_ref().is_some_and(|children| {
                        children
                            .0
                            .iter()
                            .any(|&child| state.scene().equipment_visual_owner(child).is_none())
                    }) {
                        let icon = if self.collapsed.contains(&uuid) {
                            "▸"
                        } else {
                            "▾"
                        };
                        if ui.small_button(icon).clicked() && !self.collapsed.remove(&uuid) {
                            self.collapsed.insert(uuid);
                        }
                    } else {
                        ui.add_space(18.0);
                    }
                    let response = ui.add(
                        Button::selectable(state.is_selected(uuid), row_name)
                            .sense(Sense::click_and_drag())
                            .min_size(egui::vec2(
                                ui.available_width(),
                                ui.spacing().interact_size.y,
                            )),
                    );
                    // A prefab member cannot move, but dragging it onto an
                    // Inspector entity field is a valid way to reference it.
                    response.dnd_set_drag_payload(HierarchyDrag::Entity(uuid));
                    if response.clicked() {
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
            if !self.collapsed.contains(&uuid)
                && let Some(children) = children
            {
                nodes.extend(children.0.iter().rev().map(|&child| (child, depth + 1)));
            }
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

    pub(crate) fn apply(&mut self, state: &mut EditorState, actions: Vec<HierarchyAction>) {
        for action in actions {
            let result = match action {
                HierarchyAction::Select(uuid) => state.select(uuid),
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
                    state.queue_prefab_document(toolbar::Action::CreatePrefab(uuid));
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
    }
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
