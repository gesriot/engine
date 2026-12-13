use std::sync::Arc;

use egui::{
    Align2, Color32, CursorIcon, DragAndDrop, FontId, Id, LayerId, Order, PointerButton, Rect,
    Sense, Stroke, StrokeKind, pos2, vec2,
};
use engine_ui::{
    EquipmentOrigin, EquipmentUiSlot, ItemGridItem, ItemTransfer, UiEvent, UiEvents, UiModel,
    Widget, WidgetId,
};

use crate::images::Images;

struct Drag {
    source: WidgetId,
    index: usize,
    item_id: String,
    count: u32,
    equipment: Option<EquipmentOrigin>,
    equip_slot: Option<String>,
}

pub(super) struct PendingTransfer {
    drag: Arc<Drag>,
    target: WidgetId,
    target_slot: Option<String>,
}

impl PendingTransfer {
    pub(super) fn deliver(self, model: &UiModel, events: &mut UiEvents) {
        let source = &self.drag.source;
        // A model-builder may remove a grid, or change the stack while the
        // pointer is held down. Never apply a drop from that stale snapshot.
        let unchanged = model
            .panels()
            .iter()
            .find(|panel| panel.owner == source.owner && panel.id == source.panel)
            .and_then(|panel| {
                panel.widgets().iter().find_map(|widget| match widget {
                    Widget::ItemGrid { id, items, .. }
                        if id == &source.widget && self.drag.equipment.is_none() =>
                    {
                        items.get(self.drag.index)
                    }
                    Widget::EquipmentSlots {
                        id, entity, slots, ..
                    } if id == &source.widget => {
                        let origin = self.drag.equipment.as_ref()?;
                        let slot = slots.get(self.drag.index)?;
                        if *entity != origin.entity || slot.id != origin.slot {
                            return None;
                        }
                        slot.item.as_ref()
                    }
                    _ => None,
                })
            })
            .is_some_and(|item| {
                item.item_id == self.drag.item_id
                    && item.count == self.drag.count
                    && self
                        .target_slot
                        .as_ref()
                        .is_none_or(|target| item.equip_slot.as_ref() == Some(target))
            });
        if unchanged {
            events.insert(
                source.clone(),
                UiEvent::ItemTransfer(Box::new(ItemTransfer {
                    from: source.clone(),
                    to: self.target,
                    index: self.drag.index,
                    count: if self.target_slot.is_some() {
                        1
                    } else {
                        self.drag.count
                    },
                    item_id: self.drag.item_id.clone(),
                    equipment_source: self.drag.equipment.clone(),
                    equipment_target: self.target_slot,
                })),
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Cells<'a> {
    Inventory(&'a [ItemGridItem]),
    Equipment {
        entity: uuid::Uuid,
        slots: &'a [EquipmentUiSlot],
    },
}

impl<'a> Cells<'a> {
    fn len(self) -> usize {
        match self {
            Self::Inventory(items) => items.len(),
            Self::Equipment { slots, .. } => slots.len(),
        }
    }

    fn item(self, index: usize) -> Option<&'a ItemGridItem> {
        match self {
            Self::Inventory(items) => items.get(index),
            Self::Equipment { slots, .. } => slots.get(index)?.item.as_ref(),
        }
    }

    fn label(self, index: usize) -> Option<&'a str> {
        let Self::Equipment { slots, .. } = self else {
            return None;
        };
        Some(&slots.get(index)?.label)
    }

    fn origin(self, index: usize) -> Option<EquipmentOrigin> {
        let Self::Equipment { entity, slots } = self else {
            return None;
        };
        Some(EquipmentOrigin {
            entity,
            slot: slots.get(index)?.id.clone(),
        })
    }

    fn target_slot(self, index: usize, drag: &Drag) -> Option<&'a str> {
        let Self::Equipment { slots, .. } = self else {
            return None;
        };
        let slot = &slots.get(index)?.id;
        (drag.equipment.is_none() && drag.equip_slot.as_ref() == Some(slot))
            .then_some(slot.as_str())
    }
}

#[derive(Clone)]
struct Selection {
    index: usize,
    item_id: String,
}

pub(super) fn show(
    ui: &mut egui::Ui,
    images: &mut Images,
    grid: WidgetId,
    cells: Cells<'_>,
    columns: usize,
    cell_size: f32,
    interactive: bool,
) -> Option<PendingTransfer> {
    if matches!(cells, Cells::Equipment { slots, .. } if slots.is_empty()) {
        return None;
    }
    let id = Id::new(("item-grid", &grid));
    let selection_id = id.with("selection");
    let mut selection = ui
        .data(|data| data.get_temp::<Selection>(selection_id))
        .filter(|selected| {
            cells
                .item(selected.index)
                .is_some_and(|item| item.item_id == selected.item_id)
        });

    // Keep empty inventories visible as destinations, and fit the grid to
    // the panel when UI scale or the window size reduces the available width.
    let spacing = 4.0;
    let width = ui.available_width().max(1.0);
    let cell_size = cell_size.min(width);
    let pitch_x = cell_size + spacing;
    let caption_height = if matches!(cells, Cells::Equipment { .. }) {
        17.0
    } else {
        0.0
    };
    let pitch_y = pitch_x + caption_height;
    let columns = columns.min(((width + spacing) / pitch_x) as usize).max(1);
    let rows = cells.len().div_ceil(columns).max(1);
    let (area, drop_zone) = ui.allocate_exact_size(
        vec2(
            pitch_x * columns as f32 - spacing,
            pitch_y * rows as f32 - spacing,
        ),
        Sense::hover(),
    );
    let rejects = |drag: &Drag| drag.source.owner != grid.owner || drag.source == grid;
    let hovering = interactive
        .then(|| drop_zone.dnd_hover_payload::<Drag>())
        .flatten()
        .filter(|drag| !rejects(drag));
    let pointer = ui.ctx().pointer_interact_pos();
    let mut target_slot = None;

    for index in 0..rows * columns {
        if matches!(cells, Cells::Equipment { .. }) && index >= cells.len() {
            continue;
        }
        let rect = Rect::from_min_size(
            area.min
                + vec2(
                    (index % columns) as f32 * pitch_x,
                    (index / columns) as f32 * pitch_y,
                ),
            vec2(cell_size, cell_size),
        );
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let item = cells.item(index);
        let slot = hovering.as_ref().and_then(|drag| {
            let hit = Rect::from_min_max(rect.min, rect.max + vec2(0.0, caption_height));
            if !pointer.is_some_and(|point| hit.contains(point)) {
                return None;
            }
            cells.target_slot(index, drag)
        });
        target_slot = target_slot.or(slot);
        let armed = hovering.is_some() && (matches!(cells, Cells::Inventory(_)) || slot.is_some());
        let sense = if interactive && item.is_some() {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, id.with(index), sense);
        let texture = item.and_then(|item| images.texture(ui.ctx(), &item.icon));
        let visuals = ui.style().interact(&response);
        let selected = selection.as_ref().is_some_and(|s| s.index == index);
        let highlight = ui.visuals().selection.stroke;
        let border = if selected || armed || response.has_focus() {
            Stroke::new(1.5, highlight.color)
        } else {
            visuals.bg_stroke
        };

        let background = if item.is_some() {
            visuals.weak_bg_fill
        } else {
            ui.visuals().extreme_bg_color
        };
        ui.painter()
            .rect(rect, 4, background, border, StrokeKind::Inside);
        if let Some(label) = cells.label(index) {
            let caption =
                Rect::from_min_max(rect.left_bottom(), rect.max + vec2(0.0, caption_height));
            ui.painter().with_clip_rect(caption).text(
                caption.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(11.0),
                ui.visuals().text_color(),
            );
        }
        if let Some(item) = item {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, interactive, &item.name)
            });
            paint_icon(
                ui.painter(),
                ui.visuals().text_color(),
                rect,
                texture,
                matches!(cells, Cells::Inventory(_)).then_some(item.count),
            );
            if response.clicked() || response.drag_started_by(PointerButton::Primary) {
                response.request_focus();
                selection = Some(Selection {
                    index,
                    item_id: item.item_id.clone(),
                });
            }

            if response.drag_started_by(PointerButton::Primary) {
                DragAndDrop::set_payload(
                    ui.ctx(),
                    Drag {
                        source: grid.clone(),
                        index,
                        item_id: item.item_id.clone(),
                        count: item.count,
                        equipment: cells.origin(index),
                        equip_slot: item.equip_slot.clone(),
                    },
                );
            }
            if response.dragged_by(PointerButton::Primary) {
                if let Some(pointer) = ui.ctx().pointer_interact_pos() {
                    let ghost = Rect::from_center_size(pointer, rect.size());
                    let painter = ui
                        .ctx()
                        .layer_painter(LayerId::new(Order::Tooltip, id.with("drag")));
                    painter.rect(ghost, 4, background, border, StrokeKind::Inside);
                    paint_icon(
                        &painter,
                        ui.visuals().text_color(),
                        ghost,
                        texture,
                        matches!(cells, Cells::Inventory(_)).then_some(item.count),
                    );
                }
            } else if interactive {
                response
                    .on_hover_cursor(CursorIcon::Grab)
                    .on_hover_ui(|tooltip| {
                        tooltip.strong(&item.name);
                        if !item.description.is_empty() {
                            tooltip.label(&item.description);
                        }
                        if let Some(extra) = &item.tooltip {
                            tooltip.label(extra);
                        }
                    });
            }
        }
    }

    ui.data_mut(|data| {
        data.remove::<Selection>(selection_id);
        if let Some(selection) = selection {
            data.insert_temp(selection_id, selection);
        }
    });

    let armed =
        hovering.is_some() && (matches!(cells, Cells::Inventory(_)) || target_slot.is_some());
    if armed && ui.input(|input| input.pointer.button_released(PointerButton::Primary)) {
        drop_zone
            .dnd_release_payload::<Drag>()
            .filter(|drag| !rejects(drag))
            .map(|drag| PendingTransfer {
                drag,
                target: grid,
                target_slot: target_slot.map(str::to_owned),
            })
    } else {
        None
    }
}

fn paint_icon(
    painter: &egui::Painter,
    foreground: Color32,
    rect: Rect,
    texture: Option<egui::TextureId>,
    count: Option<u32>,
) {
    let icon = rect.shrink((rect.width() * 0.09).min(5.0));
    if let Some(texture) = texture {
        painter.image(
            texture,
            icon,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        painter.text(
            icon.center(),
            Align2::CENTER_CENTER,
            "?",
            FontId::proportional(icon.width().min(20.0)),
            foreground,
        );
    }
    let Some(count) = count else { return };
    let font = FontId::proportional(12.0_f32.min(icon.width() * 0.65));
    let number = painter.layout_no_wrap(count.to_string(), font, Color32::WHITE);
    let text = Rect::from_min_size(icon.right_bottom() - number.size(), number.size());
    painter.rect_filled(text.expand(1.0), 2, Color32::from_black_alpha(205));
    painter.galley(text.min, number, Color32::WHITE);
}

#[cfg(test)]
pub(super) fn selected(context: &egui::Context, grid: &WidgetId) -> Option<usize> {
    context.data(|data| {
        data.get_temp::<Selection>(Id::new(("item-grid", grid)).with("selection"))
            .map(|selection| selection.index)
    })
}
