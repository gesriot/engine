use std::collections::HashSet;

use egui::{Button, Sense, Ui};
use engine_assets::AssetPath;
use engine_scene::{Tag, Uuid};

use crate::state::{EditorState, Primitive};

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
    Create(Option<Uuid>, Option<Primitive>),
    Delete(Uuid),
    Move(Uuid, Option<Uuid>),
    Import(AssetPath, Option<Uuid>),
}

impl Hierarchy {
    pub(crate) fn show(&mut self, ui: &mut Ui, state: &EditorState) -> Vec<HierarchyAction> {
        if state.scene().roots().is_empty() {
            ui.weak("Right-click to create an entity.");
        }
        let mut actions = Vec::new();
        let mut nodes: Vec<_> = state
            .scene()
            .roots()
            .iter()
            .rev()
            .map(|&entity| (entity, 0_u32))
            .collect();
        while let Some((entity, depth)) = nodes.pop() {
            let Some(uuid) = state.scene().uuid(entity) else {
                continue;
            };
            let children = state.scene().children(entity);
            let tag = state.scene().component::<Tag>(entity);
            let name = tag.as_ref().map_or("Entity", |tag| tag.0.as_str());
            ui.push_id(uuid, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(14.0 * depth.min(40) as f32);
                    if children.is_some() {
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
                        Button::selectable(state.selected == Some(uuid), name)
                            .sense(Sense::click_and_drag())
                            .min_size(egui::vec2(
                                ui.available_width(),
                                ui.spacing().interact_size.y,
                            )),
                    );
                    response.dnd_set_drag_payload(HierarchyDrag::Entity(uuid));
                    if response.clicked() {
                        actions.push(HierarchyAction::Select(uuid));
                    }
                    if let Some(child) = response.dnd_release_payload::<HierarchyDrag>() {
                        actions.push(child.drop_action(Some(uuid)));
                        self.collapsed.remove(&uuid);
                    }
                    if response.dnd_hover_payload::<HierarchyDrag>().is_some() {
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
                                state.scene().parent(entity).is_some(),
                                Button::new("Unparent"),
                            )
                            .clicked()
                        {
                            actions.push(HierarchyAction::Move(uuid, None));
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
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

        let empty = ui.allocate_response(
            egui::vec2(ui.available_width(), ui.available_height().max(26.0)),
            Sense::click(),
        );
        empty.context_menu(|ui| create_menu(ui, &mut actions));
        if let Some(child) = empty.dnd_release_payload::<HierarchyDrag>() {
            actions.push(child.drop_action(None));
        }
        actions
    }

    pub(crate) fn apply(&mut self, state: &mut EditorState, actions: Vec<HierarchyAction>) {
        for action in actions {
            let result = match action {
                HierarchyAction::Select(uuid) => state.select(uuid),
                HierarchyAction::Create(parent, primitive) => {
                    if let Some(parent) = parent {
                        self.collapsed.remove(&parent);
                    }
                    state.create_entity(parent, primitive)
                }
                HierarchyAction::Delete(uuid) => state.delete_entity(uuid),
                HierarchyAction::Import(path, parent) => state.import_gltf(&path, parent),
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
