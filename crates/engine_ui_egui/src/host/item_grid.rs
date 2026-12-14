use egui::{
    Align2, Color32, Context, CursorIcon, Event, FontId, Id, Key, LayerId, Order, PointerButton,
    Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use engine_ui::{
    EquipmentOrigin, EquipmentUiSlot, ItemGridItem, ItemTransfer, UiEvent, UiEvents, WidgetId,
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

impl Drag {
    fn item<'a>(&self, grids: &[Grid<'a>]) -> Option<&'a ItemGridItem> {
        let grid = grids.iter().find(|grid| grid.id == self.source)?;
        let item = grid.cells.item(self.index)?;
        (item.item_id == self.item_id
            && item.count == self.count
            && item.equip_slot == self.equip_slot
            && grid.cells.same_origin(self.index, self.equipment.as_ref()))
        .then_some(item)
    }

    fn transfer(
        &self,
        target: &Grid<'_>,
        cell: Option<usize>,
        gesture: &str,
        events: &mut UiEvents,
    ) -> bool {
        let Some(target_slot) = target.destination(self, cell) else {
            return false;
        };
        let target_slot = target_slot.map(str::to_owned);
        let count = if target_slot.is_some() { 1 } else { self.count };
        tracing::debug!(
            target: "engine_ui",
            %gesture,
            source_widget = kind(self.equipment.is_some()),
            from = ?self.source,
            target_widget = target.cells.kind(),
            to = ?target.id,
            index = self.index + 1,
            count,
            "Item transfer"
        );
        events.insert(
            self.source.clone(),
            UiEvent::ItemTransfer(Box::new(ItemTransfer {
                from: self.source.clone(),
                to: target.id.clone(),
                index: self.index,
                count,
                item_id: self.item_id.clone(),
                equipment_source: self.equipment.clone(),
                equipment_target: target_slot,
            })),
        );
        true
    }
}

fn kind(equipment: bool) -> &'static str {
    if equipment {
        "equipment_slots"
    } else {
        "item_grid"
    }
}

pub(super) struct Grid<'a> {
    id: WidgetId,
    cells: Cells<'a>,
    area: Rect,
    visible: Rect,
    layer: LayerId,
    pitch: Vec2,
    cell_size: f32,
    columns: usize,
}

impl<'a> Grid<'a> {
    // The first option admits or rejects the transfer. Inventory destinations
    // don't name a slot; equipment destinations must match the exact slot.
    fn destination(&self, drag: &Drag, cell: Option<usize>) -> Option<Option<&'a str>> {
        if drag.source.owner != self.id.owner || drag.source == self.id {
            return None;
        }
        match self.cells {
            Cells::Inventory(_) => Some(None),
            Cells::Equipment { .. } => self.cells.target_slot(cell?, drag).map(Some),
        }
    }

    fn cell_rect(&self, index: usize) -> Rect {
        Rect::from_min_size(
            self.area.min
                + vec2(
                    (index % self.columns) as f32 * self.pitch.x,
                    (index / self.columns) as f32 * self.pitch.y,
                ),
            vec2(self.cell_size, self.cell_size),
        )
    }

    fn cell_at(&self, pos: Pos2) -> Option<usize> {
        let offset = pos - self.area.min;
        let col = (offset.x / self.pitch.x) as usize;
        let row = (offset.y / self.pitch.y) as usize;
        let index = row * self.columns + col;
        let rect = self.cell_rect(index);
        let caption = self.pitch.y - self.pitch.x;
        (col < self.columns
            && index < self.cells.len()
            && Rect::from_min_max(rect.min, rect.max + vec2(0.0, caption)).contains(pos))
        .then_some(index)
    }

    fn pick(&self, index: usize) -> Option<Drag> {
        let item = self.cells.item(index)?;
        Some(Drag {
            source: self.id.clone(),
            index,
            item_id: item.item_id.clone(),
            count: item.count,
            equipment: self.cells.origin(index),
            equip_slot: item.equip_slot.clone(),
        })
    }
}

fn hit<'a, 'b>(ctx: &Context, grids: &'a [Grid<'b>], pos: Pos2) -> Option<&'a Grid<'b>> {
    let layer = ctx.layer_id_at(pos)?;
    grids
        .iter()
        .rev()
        .find(|grid| grid.layer == layer && grid.visible.contains(pos))
}

pub(super) enum PointerEvent {
    Down { pos: Pos2, shift: bool },
    Move(Pos2),
    Up(Pos2),
    Cancel,
}

impl PointerEvent {
    pub(super) fn from_event(event: &Event) -> Option<Self> {
        match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } => Some(Self::Down {
                pos,
                shift: modifiers.shift,
            }),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                ..
            } => Some(Self::Up(pos)),
            Event::PointerMoved(pos) => Some(Self::Move(pos)),
            Event::PointerGone
            | Event::WindowFocused(false)
            | Event::Key {
                key: Key::Escape,
                pressed: true,
                ..
            } => Some(Self::Cancel),
            _ => None,
        }
    }
}

struct Press {
    pos: Pos2,
    shifted: bool,
    moved: bool,
    drag: Option<Drag>,
}

impl Press {
    fn motion(&mut self, pos: Pos2) {
        // The threshold is in logical points, independent of DPI and UI scale.
        self.moved |= self.pos.distance_sq(pos) >= 6.0 * 6.0;
    }
}

#[derive(Default)]
pub(super) struct Interaction {
    press: Option<Press>,
    carried: Option<Drag>,
}

impl Interaction {
    pub(super) fn active(&self) -> bool {
        self.press.is_some() || self.carried.is_some()
    }

    pub(super) fn apply(
        &mut self,
        ctx: &Context,
        grids: &[Grid<'_>],
        images: &mut Images,
        input: &[PointerEvent],
        events: &mut UiEvents,
    ) -> bool {
        if self
            .carried
            .as_ref()
            .is_some_and(|drag| drag.item(grids).is_none())
        {
            self.carried = None;
        }
        if self
            .press
            .as_ref()
            .and_then(|press| press.drag.as_ref())
            .is_some_and(|drag| drag.item(grids).is_none())
        {
            self.press = None;
        }
        let mut captured = self.active();
        // A winit redraw can receive Down, Move, and Up in the same RawInput.
        // Replay those positions after layout instead of depending on an egui
        // widget being dragged at the end of the pass, or on grid draw order.
        for event in input {
            match *event {
                PointerEvent::Cancel => *self = Self::default(),
                PointerEvent::Move(pos) => {
                    if let Some(press) = &mut self.press {
                        press.motion(pos);
                    }
                }
                PointerEvent::Down { pos, shift } => {
                    let drag = if self.carried.is_some() {
                        None
                    } else {
                        hit(ctx, grids, pos).and_then(|grid| grid.pick(grid.cell_at(pos)?))
                    };
                    if let Some(drag) = &drag {
                        tracing::debug!(
                            target: "engine_ui",
                            widget = kind(drag.equipment.is_some()),
                            from = ?drag.source,
                            index = drag.index + 1,
                            %shift,
                            "Item pointer pressed"
                        );
                    }
                    self.press = (drag.is_some() || self.carried.is_some()).then_some(Press {
                        pos,
                        shifted: shift,
                        moved: false,
                        drag,
                    });
                    captured |= self.press.is_some();
                }
                PointerEvent::Up(pos) => {
                    if let Some(mut press) = self.press.take() {
                        press.motion(pos);
                        self.release(ctx, grids, pos, press, events);
                    }
                }
            }
        }

        // Paint the mouse-held stack or click-carried stack above both panels.
        let drag = self.carried.as_ref().or_else(|| {
            self.press
                .as_ref()
                .filter(|press| press.moved)
                .and_then(|press| press.drag.as_ref())
        });
        if let Some(drag) = drag
            && let Some(item) = drag.item(grids)
            && let Some(pos) = ctx.pointer_hover_pos()
        {
            let texture = images.texture(ctx, &item.icon);
            let ghost = Rect::from_min_size(pos + vec2(6.0, 6.0), vec2(40.0, 40.0));
            let style = ctx.global_style();
            let visuals = &style.visuals;
            let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("item-carry")));
            if let Some(target) = hit(ctx, grids, pos) {
                let cell = target.cell_at(pos);
                if let Some(slot) = target.destination(drag, cell) {
                    let rect = if slot.is_some() {
                        target.cell_rect(cell.expect("an equipment destination has a cell"))
                    } else {
                        target.area
                    };
                    painter.with_clip_rect(target.visible).rect_stroke(
                        rect,
                        4,
                        Stroke::new(1.5, visuals.selection.stroke.color),
                        StrokeKind::Inside,
                    );
                }
            }
            painter.rect(
                ghost,
                4,
                visuals.widgets.active.bg_fill,
                visuals.selection.stroke,
                StrokeKind::Inside,
            );
            paint_icon(
                &painter,
                visuals.text_color(),
                ghost,
                texture,
                Some(item.count),
            );
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        captured
    }

    fn release(
        &mut self,
        ctx: &Context,
        grids: &[Grid<'_>],
        pos: Pos2,
        press: Press,
        events: &mut UiEvents,
    ) {
        let target = hit(ctx, grids, pos);
        if let Some(drag) = self.carried.take() {
            if let Some(target) = target
                && target.id != drag.source
                && !drag.transfer(target, target.cell_at(pos), "click", events)
            {
                // The item is still held if the clicked slot cannot accept it.
                self.carried = Some(drag);
            }
            return;
        }

        let Some(drag) = press.drag else { return };
        if press.moved {
            if !target.is_some_and(|grid| drag.transfer(grid, grid.cell_at(pos), "drag", events)) {
                tracing::debug!(target: "engine_ui", from = ?drag.source, "Item drop missed");
            }
        } else if target
            .is_some_and(|grid| grid.id == drag.source && grid.cell_at(pos) == Some(drag.index))
        {
            if press.shifted {
                // The nearest other visible inventory of the same UI owner
                // wins. Do not implicitly equip when Shift-clicking.
                let neighbor = grids
                    .iter()
                    .filter(|grid| {
                        grid.id != drag.source
                            && grid.id.owner == drag.source.owner
                            && matches!(grid.cells, Cells::Inventory(_))
                    })
                    .min_by(|a, b| {
                        a.visible
                            .center()
                            .distance_sq(pos)
                            .total_cmp(&b.visible.center().distance_sq(pos))
                    });
                if let Some(neighbor) = neighbor {
                    drag.transfer(neighbor, None, "shift-click", events);
                }
            } else {
                self.carried = Some(drag);
            }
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
    fn kind(self) -> &'static str {
        kind(matches!(self, Self::Equipment { .. }))
    }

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

    fn same_origin(self, index: usize, origin: Option<&EquipmentOrigin>) -> bool {
        match (self, origin) {
            (Self::Inventory(_), None) => true,
            (Self::Equipment { entity, slots }, Some(origin)) => {
                entity == origin.entity
                    && slots.get(index).is_some_and(|slot| slot.id == origin.slot)
            }
            _ => false,
        }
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

pub(super) fn show<'a>(
    ui: &mut egui::Ui,
    images: &mut Images,
    grid: WidgetId,
    cells: Cells<'a>,
    columns: usize,
    cell_size: f32,
    interactive: bool,
) -> Option<Grid<'a>> {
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
    let (area, _) = ui.allocate_exact_size(
        vec2(
            pitch_x * columns as f32 - spacing,
            pitch_y * rows as f32 - spacing,
        ),
        Sense::hover(),
    );
    let layout = Grid {
        id: grid,
        cells,
        area,
        visible: area.intersect(ui.clip_rect()),
        layer: ui.layer_id(),
        pitch: vec2(pitch_x, pitch_y),
        cell_size,
        columns,
    };

    for index in 0..rows * columns {
        if matches!(cells, Cells::Equipment { .. }) && index >= cells.len() {
            continue;
        }
        let rect = layout.cell_rect(index);
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let item = cells.item(index);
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
        let border = if selected || response.has_focus() {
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

            if interactive && !response.dragged_by(PointerButton::Primary) {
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

    (interactive && ui.is_visible() && layout.visible.is_positive()).then_some(layout)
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
