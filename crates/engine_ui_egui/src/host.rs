use std::{cell::Cell, path::Path, sync::Arc};

use egui::{
    Align2, Area, Color32, Context, CornerRadius, Event, FontData, FontDefinitions, FontFamily,
    Frame, FullOutput, Id, Margin, Modifiers, PointerButton, RawInput, Sense, TextEdit, Theme,
    pos2, vec2,
};
use engine_ui::{Anchor, Panel, UiEvent, UiEvents, UiModel, UiTheme, Widget, WidgetId};

use crate::{images::Images, input::apply_scale};

mod item_grid;

/// Device-level consumption from this presentation pass, to be applied before
/// simulating the corresponding game frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiCapture {
    pub pointer: bool,
    pub keyboard: bool,
}

pub struct UiOutput {
    pub output: FullOutput,
    /// Deliver once, to the next model-building pass.
    pub events: UiEvents,
    pub capture: UiCapture,
}

/// A game-only egui context and texture namespace. The platform passes native
/// logical points and the game viewport's size; this host applies player scale.
pub struct UiHost {
    context: Context,
    theme: UiTheme,
    images: Images,
    reset_input: Cell<bool>,
    items: item_grid::Interaction,
}

impl UiHost {
    pub fn new(asset_root: &Path) -> Self {
        let context = Context::default();
        context.options_mut(|options| options.zoom_with_keyboard = false);
        let mut host = Self {
            context,
            theme: UiTheme::default(),
            images: Images::new(asset_root),
            reset_input: Cell::new(false),
            items: item_grid::Interaction::default(),
        };
        host.configure(&UiTheme::default(), &[]);
        host
    }

    pub fn context(&self) -> &Context {
        &self.context
    }

    /// Apply project theme and the already checked font bytes. The ordered
    /// project faces precede egui's emergency fallback faces.
    pub fn configure(&mut self, theme: &UiTheme, fonts: &[(String, Vec<u8>)]) {
        self.theme = theme.clone();
        self.context.set_theme(Theme::Dark);
        self.context.global_style_mut(|style| {
            let size = theme.font_size.clamp(8.0, 72.0);
            for font in style.text_styles.values_mut() {
                font.size = size;
                font.family = FontFamily::Proportional;
            }
            style.spacing.item_spacing = vec2(theme.spacing, theme.spacing);
            style.spacing.interact_size = vec2(32.0, size + 12.0);
            style.spacing.button_padding = vec2(12.0, 4.0);
            style.visuals.override_text_color = Some(color(theme.text));
            style.visuals.extreme_bg_color = color(theme.field);
            style.visuals.text_edit_bg_color = Some(color(theme.field));
            style.visuals.selection.bg_fill = color(theme.accent);
            let widgets = &mut style.visuals.widgets;
            for (widget, rgba) in [
                (&mut widgets.inactive, theme.button),
                (&mut widgets.hovered, theme.button_hovered),
                (&mut widgets.active, theme.button_active),
                (&mut widgets.open, theme.button_active),
            ] {
                widget.bg_fill = color(rgba);
                widget.weak_bg_fill = color(rgba);
                widget.corner_radius = CornerRadius::same(theme.rounding);
            }
        });
        let mut definitions = FontDefinitions::default();
        let names = fonts
            .iter()
            .enumerate()
            .map(|(index, (label, data))| {
                let name = format!("project/{index}/{label}");
                definitions
                    .font_data
                    .insert(name.clone(), Arc::new(FontData::from_owned(data.clone())));
                name
            })
            .collect::<Vec<_>>();
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            definitions
                .families
                .entry(family)
                .or_default()
                .splice(..0, names.iter().cloned());
        }
        self.context.set_fonts(definitions);
    }

    /// Clear widget focus before returning input to the game or editor.
    pub fn clear_focus(&self) {
        self.reset_input.set(true);
        self.context.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
    }

    pub fn run(
        &mut self,
        mut raw: RawInput,
        model: &UiModel,
        scale: f32,
        accepts_input: bool,
    ) -> UiOutput {
        let keyboard_before = self.context.text_edit_focused();
        let pointer_before = self.context.egui_is_using_pointer();
        if !accepts_input || !raw.focused {
            self.clear_focus();
            raw.events.clear();
            raw.focused = false;
        }
        if self.reset_input.replace(false) {
            self.items = item_grid::Interaction::default();
            // PointerGone alone intentionally leaves drag buttons held in egui.
            // Release outside any widget without emitting a synthetic click.
            let mut reset = vec![Event::WindowFocused(false)];
            self.context.input(|input| {
                for button in [
                    PointerButton::Primary,
                    PointerButton::Secondary,
                    PointerButton::Middle,
                    PointerButton::Extra1,
                    PointerButton::Extra2,
                ] {
                    if input.pointer.button_down(button) {
                        reset.push(Event::PointerButton {
                            pos: pos2(-1.0e6, -1.0e6),
                            button,
                            pressed: false,
                            modifiers: Modifiers::NONE,
                        });
                    }
                }
            });
            reset.push(Event::PointerGone);
            reset.append(&mut raw.events);
            raw.events = reset;
        }
        let accepts_input = raw.focused;
        apply_scale(
            &mut raw,
            if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
        );
        let mut events = UiEvents::default();
        let item_input: Vec<_> = if self.items.active()
            || model.panels().iter().any(|panel| {
                panel.widgets().iter().any(|widget| {
                    matches!(
                        widget,
                        Widget::ItemGrid { .. } | Widget::EquipmentSlots { .. }
                    )
                })
            }) {
            raw.events
                .iter()
                .filter_map(item_grid::PointerEvent::from_event)
                .collect()
        } else {
            Vec::new()
        };
        let mut grids = Vec::new();
        let mut item_pointer = false;
        let output = self.context.run_ui(raw, |ui| {
            grids.clear();
            for panel in model.panels() {
                show_panel(
                    ui.ctx(),
                    &self.theme,
                    &mut self.images,
                    panel,
                    opposite_width(model, panel),
                    accepts_input,
                    &mut events,
                    &mut grids,
                );
            }
            if !ui.will_discard() {
                item_pointer =
                    self.items
                        .apply(ui.ctx(), &grids, &mut self.images, &item_input, &mut events);
            }
        });
        // A field can lose focus during the pass (for example on Enter or a
        // click elsewhere), but its input still must not leak into the game.
        let capture = UiCapture {
            pointer: accepts_input
                && (item_pointer || pointer_before || self.context.egui_wants_pointer_input()),
            keyboard: accepts_input && (keyboard_before || self.context.text_edit_focused()),
        };
        UiOutput {
            output,
            events,
            capture,
        }
    }
}

fn wanted_width(panel: &Panel) -> f32 {
    panel.width.unwrap_or(250.0)
}

/// The width that the widest panel on the other side of the same row asks for.
/// The two share the screen: in a small window or at a large scale both get
/// narrower instead of one covering the other.
fn opposite_width(model: &UiModel, panel: &Panel) -> Option<f32> {
    let other = match panel.anchor {
        Anchor::TopLeft => Anchor::TopRight,
        Anchor::TopRight => Anchor::TopLeft,
        Anchor::Left => Anchor::Right,
        Anchor::Right => Anchor::Left,
        Anchor::BottomLeft => Anchor::BottomRight,
        Anchor::BottomRight => Anchor::BottomLeft,
        Anchor::Top | Anchor::Center | Anchor::Bottom => return None,
    };
    model
        .panels()
        .iter()
        .filter(|panel| panel.anchor == other)
        .map(wanted_width)
        .reduce(f32::max)
}

#[allow(clippy::too_many_arguments)]
fn show_panel<'a>(
    ctx: &Context,
    theme: &UiTheme,
    images: &mut Images,
    panel: &'a Panel,
    opposite: Option<f32>,
    accepts_input: bool,
    events: &mut UiEvents,
    grids: &mut Vec<item_grid::Grid<'a>>,
) {
    let (anchor, x, y) = match panel.anchor {
        Anchor::TopLeft => (Align2::LEFT_TOP, 1.0, 1.0),
        Anchor::Top => (Align2::CENTER_TOP, 0.0, 1.0),
        Anchor::TopRight => (Align2::RIGHT_TOP, -1.0, 1.0),
        Anchor::Left => (Align2::LEFT_CENTER, 1.0, 0.0),
        Anchor::Center => (Align2::CENTER_CENTER, 0.0, 0.0),
        Anchor::Right => (Align2::RIGHT_CENTER, -1.0, 0.0),
        Anchor::BottomLeft => (Align2::LEFT_BOTTOM, 1.0, -1.0),
        Anchor::Bottom => (Align2::CENTER_BOTTOM, 0.0, -1.0),
        Anchor::BottomRight => (Align2::RIGHT_BOTTOM, -1.0, -1.0),
    };
    let screen = ctx.content_rect();
    let border = theme
        .padding
        .clamp(0.0, screen.width().min(screen.height()).max(0.0) / 8.0);
    let interactive = accepts_input && panel.widgets().iter().any(|widget| widget.id().is_some());
    let wanted = wanted_width(panel);
    let room = opposite.map_or(screen.width() - 4.0 * border, |opposite| {
        // Two margins, the paddings of both panels and the gap between them.
        (screen.width() - 7.0 * border) * wanted / (wanted + opposite)
    });
    let width = wanted.min(room.max(1.0));
    let height = (screen.height() - 4.0 * border).max(1.0);
    let id = Id::new((panel.owner, &panel.id));
    Area::new(id)
        .movable(false)
        .interactable(interactive)
        .sense(Sense::hover())
        .default_size(vec2(width, 24.0))
        .anchor(anchor, vec2(x * border, y * border))
        .constrain_to(screen)
        .fade_in(false)
        .show(ctx, |ui| {
            let frame = if panel.bare {
                Frame::NONE
            } else {
                Frame::default()
                    .fill(color(theme.panel))
                    .inner_margin(Margin::same(border.round().clamp(0.0, 127.0) as i8))
                    .corner_radius(theme.rounding)
            };
            frame.show(ui, |ui| {
                ui.set_max_width(width);
                // Area starts with its last measured size. Without expanding
                // the layout budget here, ScrollArea can get stuck at its
                // 64-point minimum even on screens with room for more rows.
                ui.set_max_height(height);
                if panel.width.is_some() {
                    ui.set_min_width(width);
                }
                // Panels fit small windows / large UI scale by scrolling,
                // without altering their anchored position or widget IDs.
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .min_scrolled_height(height.min(64.0))
                    // An explicit panel width also applies to the wheel hit
                    // region, even if its labels only fill part of the row.
                    .auto_shrink([panel.width.is_none(), true])
                    .show(ui, |ui| {
                        for widget in panel.widgets() {
                            if let Some((id, event)) =
                                show_widget(ui, images, panel, widget, interactive, height, grids)
                                && interactive
                            {
                                events.insert(id, event);
                            }
                        }
                    });
            });
        });
}

fn show_widget<'a>(
    ui: &mut egui::Ui,
    images: &mut Images,
    panel: &Panel,
    widget: &'a Widget,
    interactive: bool,
    max_height: f32,
    grids: &mut Vec<item_grid::Grid<'a>>,
) -> Option<(WidgetId, UiEvent)> {
    match widget {
        Widget::Text(text) => {
            ui.label(text);
        }
        Widget::Button { id, label } => {
            // Full-width rows: menus and dialogue choices line up.
            let layout = egui::Layout::top_down_justified(egui::Align::LEFT);
            let response = ui.push_id(id, |ui| ui.with_layout(layout, |ui| ui.button(label)).inner);
            if response.inner.clicked() {
                return Some((panel.widget_id(id), UiEvent::Click));
            }
        }
        Widget::Input { id, value, hint } => {
            let mut value = value.clone();
            let widget_id = ui.id().with(id);
            if ui
                .add(
                    TextEdit::singleline(&mut value)
                        .id(widget_id)
                        .hint_text(hint),
                )
                .changed()
            {
                return Some((panel.widget_id(id), UiEvent::Text(value)));
            }
        }
        Widget::TextArea {
            id,
            value,
            rows,
            hint,
        } => {
            let mut value = value.clone();
            let widget_id = ui.id().with(id);
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            // Not the height left below: at the end of a long panel that is zero.
            let visible_height = (line_height * *rows as f32 + 8.0).min(max_height);
            let response = egui::ScrollArea::vertical()
                .id_salt(("text-area-scroll", id))
                .max_height(visible_height)
                .min_scrolled_height(visible_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut value)
                            .id(widget_id)
                            .desired_width(f32::INFINITY)
                            .desired_rows(*rows)
                            .lock_focus(true)
                            .hint_text(hint),
                    )
                })
                .inner;
            if response.changed() {
                return Some((panel.widget_id(id), UiEvent::Text(value)));
            }
        }
        Widget::Image {
            path,
            width,
            height,
        } => {
            if let Some(texture) = images.texture(ui.ctx(), path) {
                ui.image(egui::load::SizedTexture::new(
                    texture,
                    vec2(*width, *height),
                ));
            } else {
                let (rect, _) = ui.allocate_exact_size(vec2(*width, *height), Sense::hover());
                ui.painter().line_segment(
                    [rect.min, rect.max],
                    ui.visuals().widgets.noninteractive.fg_stroke,
                );
                ui.painter().line_segment(
                    [
                        pos2(rect.left(), rect.bottom()),
                        pos2(rect.right(), rect.top()),
                    ],
                    ui.visuals().widgets.noninteractive.fg_stroke,
                );
            }
        }
        Widget::ItemGrid {
            id,
            items,
            columns,
            cell_size,
        } => {
            if let Some(grid) = item_grid::show(
                ui,
                images,
                panel.widget_id(id),
                item_grid::Cells::Inventory(items),
                *columns,
                *cell_size,
                interactive,
            ) {
                grids.push(grid);
            }
        }
        Widget::EquipmentSlots {
            id,
            entity,
            slots,
            columns,
            cell_size,
        } => {
            if let Some(grid) = item_grid::show(
                ui,
                images,
                panel.widget_id(id),
                item_grid::Cells::Equipment {
                    entity: *entity,
                    slots,
                },
                *columns,
                *cell_size,
                interactive,
            ) {
                grids.push(grid);
            }
        }
        Widget::Progress { value, label } => {
            let mut progress = egui::ProgressBar::new(value.clamp(0.0, 1.0));
            if *value <= 0.0 {
                // The fill is at least as wide as its round ends.
                progress = progress.fill(egui::Color32::TRANSPARENT);
            }
            if let Some(label) = label {
                progress = progress.text(label);
            }
            ui.add(progress);
        }
        Widget::List(values) => {
            for value in values {
                ui.label(value);
            }
        }
        Widget::Slider {
            id,
            label,
            value,
            min,
            max,
            commit_on_release,
        } => {
            let event = ui
                .push_id(id, |ui| {
                    slider(ui, label, *value, *min..=*max, *commit_on_release)
                })
                .inner;
            if let Some(value) = event {
                return Some((panel.widget_id(id), UiEvent::Number(value)));
            }
        }
    }
    None
}

/// The label, the bar and the value share one line, and the bars of several
/// sliders below each other line up. A long translation gets its own line.
fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::WHITE)
        .size()
        .x;
    let own_line = label_width > ui.available_width() * 0.46;
    if own_line {
        ui.label(label);
    }
    ui.horizontal(|ui| {
        let width = ui.available_width();
        let height = ui.spacing().interact_size.y;
        let left = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(width * 0.46, height), left, |ui| {
            ui.set_min_width(width * 0.46);
            if !own_line {
                ui.label(label);
            }
        });
        ui.spacing_mut().slider_width = (width * 0.54 - 60.0).max(60.0);
        let response = ui.add(egui::Slider::new(value, range).show_value(false));
        ui.label(format!("{value:.2}"));
        response
    })
    .inner
}

fn slider(
    ui: &mut egui::Ui,
    label: &str,
    original: f32,
    range: std::ops::RangeInclusive<f32>,
    commit_on_release: bool,
) -> Option<f32> {
    let mut value = original;
    if !commit_on_release {
        let response = slider_row(ui, label, &mut value, range);
        return response.changed().then_some(value);
    }

    // Keep the preview in this widget's host context. Lua sees only the
    // committed value, so the UI scale and its hit boxes stay put while dragging.
    let draft_id = ui.id().with("drag-preview");
    let pointer_interacting =
        ui.input(|input| input.pointer.primary_down() || input.pointer.any_released());
    if pointer_interacting && let Some(draft) = ui.data(|data| data.get_temp::<f32>(draft_id)) {
        value = draft;
    }
    let response = slider_row(ui, label, &mut value, range);
    if response.is_pointer_button_down_on() {
        ui.data_mut(|data| data.insert_temp(draft_id, value));
        return None;
    }
    ui.data_mut(|data| data.remove::<f32>(draft_id));
    ((response.changed() || response.clicked() || response.drag_stopped()) && value != original)
        .then_some(value)
}

fn color([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

#[cfg(test)]
mod tests;
