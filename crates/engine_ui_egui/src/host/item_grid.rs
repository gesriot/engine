use std::sync::Arc;

use egui::{
    Align2, Color32, CursorIcon, DragAndDrop, FontId, Id, LayerId, Order, PointerButton, Rect,
    Sense, Stroke, StrokeKind, pos2, vec2,
};
use engine_ui::{ItemGridItem, ItemTransfer, UiEvent, UiEvents, UiModel, Widget, WidgetId};

use crate::images::Images;

struct Drag {
    source: WidgetId,
    index: usize,
    item_id: String,
    count: u32,
}

pub(super) struct PendingTransfer {
    drag: Arc<Drag>,
    target: WidgetId,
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
                    Widget::ItemGrid { id, items, .. } if id == &source.widget => {
                        items.get(self.drag.index)
                    }
                    _ => None,
                })
            })
            .is_some_and(|item| item.item_id == self.drag.item_id && item.count == self.drag.count);
        if unchanged {
            events.insert(
                source.clone(),
                UiEvent::ItemTransfer(ItemTransfer {
                    from: source.clone(),
                    to: self.target,
                    index: self.drag.index,
                    count: self.drag.count,
                    item_id: self.drag.item_id.clone(),
                }),
            );
        }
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
    items: &[ItemGridItem],
    columns: usize,
    cell_size: f32,
    interactive: bool,
) -> Option<PendingTransfer> {
    let id = Id::new(("item-grid", &grid));
    let selection_id = id.with("selection");
    let mut selection = ui
        .data(|data| data.get_temp::<Selection>(selection_id))
        .filter(|selected| {
            items
                .get(selected.index)
                .is_some_and(|item| item.item_id == selected.item_id)
        });

    // Keep empty inventories visible as destinations, and fit the grid to
    // the panel when UI scale or the window size reduces the available width.
    let spacing = 4.0;
    let width = ui.available_width().max(1.0);
    let cell_size = cell_size.min(width);
    let pitch = cell_size + spacing;
    let columns = columns.min(((width + spacing) / pitch) as usize).max(1);
    let rows = items.len().div_ceil(columns).max(1);
    let (area, drop_zone) = ui.allocate_exact_size(
        vec2(
            pitch * columns as f32 - spacing,
            pitch * rows as f32 - spacing,
        ),
        Sense::hover(),
    );
    let rejects = |drag: &Drag| drag.source.owner != grid.owner || drag.source == grid;
    let armed = interactive
        && drop_zone
            .dnd_hover_payload::<Drag>()
            .is_some_and(|drag| !rejects(&drag));

    for index in 0..rows * columns {
        let rect = Rect::from_min_size(
            area.min + vec2((index % columns) as f32, (index / columns) as f32) * pitch,
            vec2(cell_size, cell_size),
        );
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let item = items.get(index);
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
        if let Some(item) = item {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, interactive, &item.name)
            });
            paint_icon(
                ui.painter(),
                ui.visuals().text_color(),
                rect,
                texture,
                item.count,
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
                        item.count,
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

    if armed && ui.input(|input| input.pointer.button_released(PointerButton::Primary)) {
        drop_zone
            .dnd_release_payload::<Drag>()
            .filter(|drag| !rejects(drag))
            .map(|drag| PendingTransfer { drag, target: grid })
    } else {
        None
    }
}

fn paint_icon(
    painter: &egui::Painter,
    foreground: Color32,
    rect: Rect,
    texture: Option<egui::TextureId>,
    count: u32,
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
