use egui::{Color32, Modifiers, PointerButton, Pos2, Rect, ViewportId};
use engine_ui::{Panel, WidgetId};

use super::*;

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(720.0, 480.0));
const OWNER: uuid::Uuid = uuid::Uuid::from_u128(1);

fn raw(events: Vec<Event>, dpi: f32) -> RawInput {
    let mut input = RawInput {
        screen_rect: Some(SCREEN),
        events,
        ..RawInput::default()
    };
    input
        .viewports
        .entry(ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(dpi);
    input
}

fn model(anchor: Anchor, bare: bool) -> anyhow::Result<UiModel> {
    let mut model = UiModel::default();
    let mut panel = Panel::new(OWNER, "menu".into(), anchor, Some(180.0), bare)?;
    panel.add(Widget::Button {
        id: "apply".into(),
        label: "Apply".into(),
    })?;
    panel.add(Widget::Input {
        id: "name".into(),
        value: String::new(),
        hint: "Name".into(),
    })?;
    model.add(panel)?;
    Ok(model)
}

fn present(
    host: &mut UiHost,
    input: RawInput,
    model: &UiModel,
    scale: f32,
    accepts_input: bool,
) -> UiOutput {
    let mut output = host.run(input, model, scale, accepts_input);
    output.output.textures_delta.clear();
    output
}

fn panel_rect(host: &UiHost) -> anyhow::Result<Rect> {
    egui::AreaState::load(host.context(), Id::new((OWNER, "menu")))
        .map(|state| state.rect())
        .ok_or_else(|| anyhow::anyhow!("expected visible anchored panel"))
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(widget: &str) -> WidgetId {
    WidgetId {
        owner: OWNER,
        panel: "menu".into(),
        widget: widget.into(),
    }
}

#[test]
fn anchors_scale_and_input_match_in_both_hosts() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let model = model(Anchor::BottomRight, false)?;
    let (mut runtime, mut editor) = (UiHost::new(temp.path()), UiHost::new(temp.path()));
    for _ in 0..3 {
        let native = raw(Vec::new(), 2.0);
        let runtime_output = present(&mut runtime, native.clone(), &model, 1.5, true);
        let mut relative = native;
        crate::localize_input(&mut relative, SCREEN.translate(vec2(50.0, 60.0)));
        let editor_output = present(&mut editor, relative, &model, 1.5, true);
        assert_eq!(runtime_output.output.pixels_per_point, 3.0);
        assert_eq!(
            runtime_output.output.pixels_per_point,
            editor_output.output.pixels_per_point
        );
        assert_eq!(panel_rect(&runtime)?, panel_rect(&editor)?);
    }
    let rect = panel_rect(&runtime)?;
    assert!(
        (rect.right() - (SCREEN.width() / 1.5 - 14.0)).abs() < 0.5,
        "{rect:?}"
    );
    assert!(
        (rect.bottom() - (SCREEN.height() / 1.5 - 14.0)).abs() < 0.5,
        "{rect:?}"
    );
    Ok(())
}

#[test]
fn a_bar_is_filled_only_above_zero() -> anyhow::Result<()> {
    fn fills(shape: &egui::Shape, color: Color32) -> bool {
        match shape {
            egui::Shape::Rect(rect) => rect.fill == color,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| fills(shape, color)),
            _ => false,
        }
    }
    let temp = tempfile::tempdir()?;
    let mut host = UiHost::new(temp.path());
    for (value, filled) in [(0.5, true), (0.0, false), (0.02, true)] {
        let mut model = UiModel::default();
        let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Top, Some(180.0), false)?;
        panel.add(Widget::Progress {
            value,
            label: Some("Bandit".into()),
        })?;
        model.add(panel)?;
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
        let shown = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
        let color = host.context().global_style().visuals.selection.bg_fill;
        let shapes = &shown.output.shapes;
        assert_eq!(
            shapes.iter().any(|clipped| fills(&clipped.shape, color)),
            filled,
            "value {value}"
        );
    }
    Ok(())
}

#[test]
fn button_and_text_events_follow_ids_and_capture_devices() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let model = model(Anchor::Center, false)?;
    let mut host = UiHost::new(temp.path());
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    let panel = panel_rect(&host)?;
    assert!(panel.center().distance(SCREEN.center()) < 1.0, "{panel:?}");
    let button = panel.min + vec2(44.0, 28.0);
    let press = present(
        &mut host,
        raw(
            vec![Event::PointerMoved(button), pointer(button, true)],
            1.0,
        ),
        &model,
        1.0,
        true,
    );
    assert!(press.capture.pointer);
    assert!(press.events.is_empty());
    let mut release = present(
        &mut host,
        raw(vec![pointer(button, false)], 1.0),
        &model,
        1.0,
        true,
    );
    assert_eq!(release.events.take(&key("apply")), Some(UiEvent::Click));

    let field = panel.min + vec2(52.0, 64.0);
    let _ = present(
        &mut host,
        raw(vec![Event::PointerMoved(field), pointer(field, true)], 1.0),
        &model,
        1.0,
        true,
    );
    let focused = present(
        &mut host,
        raw(vec![pointer(field, false)], 1.0),
        &model,
        1.0,
        true,
    );
    assert!(focused.capture.keyboard, "{field:?}");
    let mut typing = present(
        &mut host,
        raw(vec![Event::Text("Житель".into())], 1.0),
        &model,
        1.0,
        true,
    );
    assert_eq!(
        typing.events.take(&key("name")),
        Some(UiEvent::Text("Житель".into()))
    );
    assert!(typing.capture.keyboard);
    let disabled = present(
        &mut host,
        raw(vec![Event::Text("lost".into())], 1.0),
        &model,
        1.0,
        false,
    );
    assert_eq!(disabled.capture, UiCapture::default());
    assert!(disabled.events.is_empty());
    assert!(!host.context().egui_wants_keyboard_input());
    Ok(())
}

#[test]
fn passive_hud_does_not_consume_mouse() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Center, None, false)?;
    panel.add(Widget::Text("HUD".into()))?;
    let mut model = UiModel::default();
    model.add(panel)?;
    let mut host = UiHost::new(temp.path());
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    let center = panel_rect(&host)?.center();
    let output = present(
        &mut host,
        raw(vec![Event::PointerMoved(center)], 1.0),
        &model,
        1.0,
        true,
    );
    assert_eq!(output.capture, UiCapture::default());
    Ok(())
}

#[test]
fn tall_center_panel_fits_a_small_scaled_viewport_and_its_last_button_is_reachable()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Center, Some(210.0), false)?;
    for index in 0..16 {
        panel.add(Widget::Button {
            id: format!("b{index}"),
            label: format!("Button {index}"),
        })?;
    }
    let mut model = UiModel::default();
    model.add(panel)?;
    let mut host = UiHost::new(temp.path());
    let zoom = 2.5;
    let frame = |host: &mut UiHost, events| present(host, raw(events, 2.0), &model, zoom, true);
    for _ in 0..3 {
        let _ = frame(&mut host, Vec::new());
    }
    let rect = panel_rect(&host)?;
    let screen = Rect::from_min_size(Pos2::ZERO, SCREEN.size() / zoom);
    // The available screen height, not Area's initial size or egui's 64-point
    // minimum scroll height, should determine how much of this menu is visible.
    assert!(rect.height() > screen.height() * 0.75, "{rect:?}");
    assert!(screen.contains_rect(rect), "{rect:?}");
    assert!(rect.center().distance(screen.center()) < 1.0, "{rect:?}");
    let center = (rect.center().to_vec2() * zoom).to_pos2();
    let _ = frame(
        &mut host,
        vec![
            Event::PointerMoved(center),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -2400.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let mut last = None;
    for _ in 0..30 {
        let rendered = frame(&mut host, Vec::new());
        last = rendered.output.shapes.iter().find_map(|clipped| {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.job.text == "Button 15"
            {
                let pos = text.visual_bounding_rect().center();
                clipped.clip_rect.contains(pos).then_some(pos)
            } else {
                None
            }
        });
    }
    let last =
        last.ok_or_else(|| anyhow::anyhow!("expected the last button inside the scrolled panel"))?;
    let last = (last.to_vec2() * zoom).to_pos2();
    let _ = frame(
        &mut host,
        vec![Event::PointerMoved(last), pointer(last, true)],
    );
    let mut click = frame(&mut host, vec![pointer(last, false)]);
    assert_eq!(click.events.take(&key("b15")), Some(UiEvent::Click));
    Ok(())
}

#[test]
fn release_only_slider_reports_one_value_after_the_drag() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut model = UiModel::default();
    let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Center, Some(260.0), false)?;
    panel.add(Widget::Slider {
        id: "scale".into(),
        label: "Scale".into(),
        value: 1.0,
        min: 0.5,
        max: 2.5,
        commit_on_release: true,
    })?;
    model.add(panel)?;
    let mut host = UiHost::new(temp.path());
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    let extent = panel_rect(&host)?;
    // The bar follows the label, which takes the left part of the row.
    let start = egui::pos2(extent.left() + extent.width() * 0.5, extent.min.y + 26.0);
    let end = egui::pos2(extent.left() + extent.width() * 0.72, start.y);
    for events in [
        vec![Event::PointerMoved(start), pointer(start, true)],
        vec![Event::PointerMoved(end)],
        Vec::new(),
    ] {
        let dragging = present(&mut host, raw(events, 1.0), &model, 1.0, true);
        assert!(
            dragging.events.is_empty(),
            "updates wait for the button release"
        );
    }
    let mut released = present(
        &mut host,
        raw(vec![pointer(end, false)], 1.0),
        &model,
        1.0,
        true,
    );
    assert!(
        matches!(released.events.take(&key("scale")), Some(UiEvent::Number(value)) if value > 1.5),
        "staged value should commit at the final position {end:?} of {extent:?}",
    );
    assert!(
        present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true)
            .events
            .is_empty()
    );
    Ok(())
}

#[test]
fn a_long_slider_label_is_shown_in_full() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let label = "Чувствительность мыши по обеим осям";
    let mut model = UiModel::default();
    let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Center, Some(260.0), false)?;
    panel.add(Widget::Slider {
        id: "mouse".into(),
        label: label.into(),
        value: 1.0,
        min: 0.2,
        max: 3.0,
        commit_on_release: true,
    })?;
    model.add(panel)?;
    let mut host = UiHost::new(temp.path());
    let mut rendered = None;
    for _ in 0..3 {
        rendered = Some(present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true));
    }
    let extent = panel_rect(&host)?;
    let shapes = rendered.expect("three frames were drawn").output.shapes;
    let text = shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => Some(text),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("the label is drawn"))?;
    assert!(!text.galley.elided);
    assert!(extent.contains_rect(text.visual_bounding_rect()));
    Ok(())
}

#[test]
fn text_area_keeps_keyboard_focus_for_enter_cyrillic_and_tab() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let make = |value: &str| -> anyhow::Result<UiModel> {
        let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Center, Some(250.0), false)?;
        panel.add(Widget::TextArea {
            id: "notes".into(),
            value: value.to_owned(),
            hint: "Notebook".into(),
            rows: 4,
        })?;
        let mut model = UiModel::default();
        model.add(panel)?;
        Ok(model)
    };
    let mut model = make("")?;
    let mut host = UiHost::new(dir.path());
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    let field = panel_rect(&host)?.min + vec2(50.0, 27.0);
    for events in [
        vec![Event::PointerMoved(field), pointer(field, true)],
        vec![pointer(field, false)],
    ] {
        let _ = present(&mut host, raw(events, 1.0), &model, 1.0, true);
    }
    let press = |key| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let mut edited = present(
        &mut host,
        raw(
            vec![
                Event::Text("Жетон".into()),
                press(egui::Key::Enter),
                Event::Text("На мельнице".into()),
            ],
            1.0,
        ),
        &model,
        1.0,
        true,
    );
    assert!(
        edited.capture.keyboard,
        "Enter must not return input to the game"
    );
    let expected = "Жетон\nНа мельнице";
    assert_eq!(
        edited.events.take(&key("notes")),
        Some(UiEvent::Text(expected.into()))
    );
    model = make(expected)?;
    let mut tab = present(
        &mut host,
        raw(vec![press(egui::Key::Tab)], 1.0),
        &model,
        1.0,
        true,
    );
    assert!(
        tab.capture.keyboard,
        "Tab must not trigger the notes action"
    );
    assert_eq!(
        tab.events.take(&key("notes")),
        Some(UiEvent::Text(format!("{expected}\t")))
    );
    Ok(())
}

#[test]
fn text_areas_at_the_end_of_a_long_panel_keep_their_height() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut panel = Panel::new(OWNER, "menu".into(), Anchor::Right, Some(320.0), false)?;
    for index in 0..6 {
        panel.add(Widget::Text("Game entry".into()))?;
        panel.add(Widget::TextArea {
            id: format!("entry-{index}"),
            value: format!("Entry {index}"),
            hint: String::new(),
            rows: 4,
        })?;
    }
    let mut model = UiModel::default();
    model.add(panel)?;
    let mut host = UiHost::new(temp.path());
    let zoom = 1.95;
    let frame = |host: &mut UiHost, events| present(host, raw(events, 1.0), &model, zoom, true);
    for _ in 0..3 {
        let _ = frame(&mut host, Vec::new());
    }
    let rect = panel_rect(&host)?;
    let center = (rect.center().to_vec2() * zoom).to_pos2();
    let mut shown = false;
    let _ = frame(&mut host, vec![Event::PointerMoved(center)]);
    for _ in 0..60 {
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -400.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        let rendered = frame(&mut host, vec![wheel]);
        shown = rendered.output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(text)
                if text.galley.job.text == "Entry 5"
                    && clipped.clip_rect.contains_rect(text.visual_bounding_rect()))
        });
    }
    assert!(shown, "the last entry must be readable at the end");
    Ok(())
}

#[test]
fn panels_on_opposite_sides_do_not_overlap_at_a_large_scale() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut model = UiModel::default();
    for (id, anchor, width) in [
        ("talk", Anchor::Left, 365.0),
        ("journal", Anchor::Right, 320.0),
        ("counters", Anchor::TopLeft, 222.0),
        ("foe", Anchor::TopRight, 360.0),
    ] {
        let mut panel = Panel::new(OWNER, id.into(), anchor, Some(width), false)?;
        panel.add(Widget::Text("A line of the panel".into()))?;
        model.add(panel)?;
    }
    let rect = |host: &UiHost, id: &str| -> anyhow::Result<Rect> {
        egui::AreaState::load(host.context(), Id::new((OWNER, id)))
            .map(|state| state.rect())
            .ok_or_else(|| anyhow::anyhow!("panel {id} is not shown"))
    };
    for scale in [0.9, 1.0, 1.3, 1.95, 2.5] {
        let mut host = UiHost::new(temp.path());
        for _ in 0..3 {
            let _ = present(&mut host, raw(Vec::new(), 1.0), &model, scale, true);
        }
        for (left, right) in [("talk", "journal"), ("counters", "foe")] {
            let (left, right) = (rect(&host, left)?, rect(&host, right)?);
            assert!(left.right() < right.left(), "{left:?} {right:?} at {scale}");
        }
    }
    // With enough room both keep the width that the script asked for.
    let mut host = UiHost::new(temp.path());
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 0.5, true);
    }
    assert!(rect(&host, "talk")?.width() >= 365.0);
    assert!(rect(&host, "journal")?.width() >= 320.0);
    Ok(())
}

fn item_grid_key(owner: uuid::Uuid, panel: &str, widget: &str) -> WidgetId {
    WidgetId {
        owner,
        panel: panel.into(),
        widget: widget.into(),
    }
}

fn inventory_stack(item_id: &str, count: u32) -> engine_ui::ItemGridItem {
    engine_ui::ItemGridItem {
        item_id: item_id.into(),
        count,
        name: "Противовес".into(),
        description: "Тяжелее, чем кажется.".into(),
        icon: "counterweight.png".parse().expect("a relative PNG path"),
        tooltip: Some("Вес: 2".into()),
        equip_slot: None,
    }
}

fn inventories(
    source: Option<(WidgetId, Vec<engine_ui::ItemGridItem>)>,
    target: (WidgetId, Vec<engine_ui::ItemGridItem>),
) -> anyhow::Result<UiModel> {
    let mut model = UiModel::default();
    for (entry, anchor) in [(source, Anchor::Left), (Some(target), Anchor::Right)] {
        let Some((id, items)) = entry else { continue };
        let mut panel = Panel::new(id.owner, id.panel, anchor, Some(140.0), false)?;
        panel.add(Widget::ItemGrid {
            id: id.widget,
            items,
            columns: 2,
            cell_size: 48.0,
        })?;
        model.add(panel)?;
    }
    Ok(model)
}

fn grid_cell(host: &UiHost, id: &WidgetId, index: usize) -> anyhow::Result<Pos2> {
    let response = host
        .context()
        .read_response(Id::new(("item-grid", id)).with(index))
        .ok_or_else(|| anyhow::anyhow!("the item grid's cell {index} was not laid out"))?;
    Ok(response.rect.center())
}

fn drag_inventory_stack(host: &mut UiHost, model: &UiModel, source: Pos2, target: Pos2) {
    let press = present(
        host,
        raw(
            vec![Event::PointerMoved(source), pointer(source, true)],
            1.0,
        ),
        model,
        1.0,
        true,
    );
    assert!(press.events.is_empty());
    let movement = present(
        host,
        raw(vec![Event::PointerMoved(target)], 1.0),
        model,
        1.0,
        true,
    );
    assert!(movement.capture.pointer);
    assert!(movement.events.is_empty());
}

#[test]
fn item_grid_drag_works_both_ways_and_delivers_once_to_the_source() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 250, 20, 255]))
        .save(temp.path().join("counterweight.png"))?;
    let mut host = UiHost::new(temp.path());
    let left = item_grid_key(OWNER, "chest", "chest-items");
    let right = item_grid_key(OWNER, "bag", "bag-items");
    let model = inventories(
        Some((
            left.clone(),
            vec![
                inventory_stack("gear", 2),
                inventory_stack("counterweight", 3),
            ],
        )),
        (right.clone(), vec![inventory_stack("counterweight", 1)]),
    )?;
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }

    for (from, to, index, count) in [(&left, &right, 1, 3), (&right, &left, 0, 1)] {
        let source = grid_cell(&host, from, index)?;
        let target = grid_cell(&host, to, 1)?;
        drag_inventory_stack(&mut host, &model, source, target);
        let mut release = present(
            &mut host,
            raw(vec![pointer(target, false)], 1.0),
            &model,
            1.0,
            true,
        );
        assert!(release.capture.pointer);
        assert_eq!(release.events.take(to), None);
        assert_eq!(
            release.events.take(from),
            Some(UiEvent::ItemTransfer(Box::new(engine_ui::ItemTransfer {
                from: (*from).clone(),
                to: (*to).clone(),
                index,
                count,
                item_id: "counterweight".into(),
                equipment_source: None,
                equipment_target: None,
            })))
        );
        assert!(release.events.is_empty());
        assert!(
            present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true)
                .events
                .is_empty()
        );
    }
    Ok(())
}

#[test]
fn item_grid_accepts_coalesced_mouse_motion_and_release_in_either_direction() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let left = item_grid_key(OWNER, "chest", "source");
    let right = item_grid_key(OWNER, "bag", "target");
    let model = inventories(
        Some((left.clone(), vec![inventory_stack("counterweight", 4)])),
        (right.clone(), vec![inventory_stack("counterweight", 2)]),
    )?;
    for split_after_press in [false, true] {
        let mut host = UiHost::new(temp.path());
        for _ in 0..3 {
            let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
        }
        for (from, to, count) in [(&left, &right, 4), (&right, &left, 2)] {
            let source = grid_cell(&host, from, 0)?;
            let target = grid_cell(&host, to, 1)?;
            let mut events = vec![Event::PointerMoved(source), pointer(source, true)];
            if split_after_press {
                let press = present(
                    &mut host,
                    raw(std::mem::take(&mut events), 1.0),
                    &model,
                    1.0,
                    true,
                );
                assert!(press.events.is_empty());
            }
            events.extend([Event::PointerMoved(target), pointer(target, false)]);
            let mut release = present(&mut host, raw(events, 1.0), &model, 1.0, true);
            assert_eq!(
                release.events.take(from),
                Some(UiEvent::ItemTransfer(Box::new(engine_ui::ItemTransfer {
                    from: (*from).clone(),
                    to: (*to).clone(),
                    index: 0,
                    count,
                    item_id: "counterweight".into(),
                    equipment_source: None,
                    equipment_target: None,
                }))),
                "split after press: {split_after_press}; {from:?} -> {to:?}",
            );
            assert!(release.events.is_empty());
        }
    }
    Ok(())
}

fn click_stack(host: &mut UiHost, model: &UiModel, pos: Pos2, shift: bool) -> UiOutput {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers {
            shift,
            ..Modifiers::NONE
        },
    };
    present(
        host,
        raw(
            vec![Event::PointerMoved(pos), button(true), button(false)],
            1.0,
        ),
        model,
        1.0,
        true,
    )
}

#[test]
fn item_grid_click_carries_and_shift_click_sends_to_open_inventory() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut host = UiHost::new(temp.path());
    let left = item_grid_key(OWNER, "chest", "source");
    let right = item_grid_key(OWNER, "bag", "target");
    let model = inventories(
        Some((left.clone(), vec![inventory_stack("counterweight", 4)])),
        (right.clone(), vec![inventory_stack("counterweight", 2)]),
    )?;
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    for (from, to, count) in [(&left, &right, 4), (&right, &left, 2)] {
        let source = grid_cell(&host, from, 0)?;
        let target = grid_cell(&host, to, 1)?;
        let expected = Some(UiEvent::ItemTransfer(Box::new(engine_ui::ItemTransfer {
            from: (*from).clone(),
            to: (*to).clone(),
            index: 0,
            count,
            item_id: "counterweight".into(),
            equipment_source: None,
            equipment_target: None,
        })));

        let pickup = click_stack(&mut host, &model, source, false);
        assert!(pickup.events.is_empty());
        assert_eq!(
            pickup.output.platform_output.cursor_icon,
            egui::CursorIcon::Grabbing
        );
        let mut drop = click_stack(&mut host, &model, target, false);
        assert_eq!(drop.events.take(from), expected);
        assert!(drop.events.is_empty());

        let mut quick = click_stack(&mut host, &model, source, true);
        assert_eq!(quick.events.take(from), expected);
        assert!(quick.events.is_empty());
        assert!(!host.items.active());
    }

    // Leaving the menu between picking up and placing clears the carried item.
    let source = grid_cell(&host, &left, 0)?;
    let target = grid_cell(&host, &right, 1)?;
    assert!(
        click_stack(&mut host, &model, source, false)
            .events
            .is_empty()
    );
    assert!(host.items.active());
    let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, false);
    assert!(
        click_stack(&mut host, &model, target, false)
            .events
            .is_empty()
    );
    assert!(!host.items.active());

    // A refreshed UI model must not transfer a stale click-carried count.
    assert!(
        click_stack(&mut host, &model, source, false)
            .events
            .is_empty()
    );
    let changed = inventories(
        Some((left, vec![inventory_stack("counterweight", 3)])),
        (right, Vec::new()),
    )?;
    assert!(
        click_stack(&mut host, &changed, target, false)
            .events
            .is_empty()
    );
    assert!(!host.items.active());
    Ok(())
}

#[test]
fn item_grid_ignores_own_foreign_and_stale_drops_and_lost_focus() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let left = item_grid_key(OWNER, "chest", "source");
    let right = item_grid_key(OWNER, "bag", "target");

    for case in ["own", "foreign", "removed", "changed", "focus"] {
        let mut host = UiHost::new(temp.path());
        let mut dest = right.clone();
        if case == "foreign" {
            dest.owner = uuid::Uuid::from_u128(3);
        }
        let source_item = (left.clone(), vec![inventory_stack("counterweight", 4)]);
        let target_items = (dest.clone(), Vec::new());
        let model = inventories(Some(source_item), target_items.clone())?;
        for _ in 0..3 {
            let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
        }
        let source = grid_cell(&host, &left, 0)?;
        let target = grid_cell(&host, if case == "own" { &left } else { &dest }, 1)?;
        drag_inventory_stack(&mut host, &model, source, target);
        let release_model = match case {
            "removed" => inventories(None, target_items)?,
            "changed" => inventories(
                Some((left.clone(), vec![inventory_stack("counterweight", 3)])),
                target_items,
            )?,
            _ => model,
        };

        let release = present(
            &mut host,
            raw(vec![pointer(target, false)], 1.0),
            &release_model,
            1.0,
            case != "focus",
        );
        assert!(release.events.is_empty(), "drop must be ignored: {case}");
    }
    Ok(())
}

#[test]
fn item_grid_click_selects_and_tab_moves_between_cells() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut host = UiHost::new(temp.path());
    let left = item_grid_key(OWNER, "chest", "source");
    let right = item_grid_key(OWNER, "bag", "target");
    let model = inventories(
        Some((
            left.clone(),
            vec![
                inventory_stack("counterweight", 1),
                inventory_stack("gear", 2),
            ],
        )),
        (right, Vec::new()),
    )?;
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }
    let center = grid_cell(&host, &left, 0)?;
    let _ = present(
        &mut host,
        raw(
            vec![Event::PointerMoved(center), pointer(center, true)],
            1.0,
        ),
        &model,
        1.0,
        true,
    );
    let release = present(
        &mut host,
        raw(vec![pointer(center, false)], 1.0),
        &model,
        1.0,
        true,
    );
    assert!(release.events.is_empty());
    assert_eq!(item_grid::selected(host.context(), &left), Some(0));

    let keyboard = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let _ = present(
        &mut host,
        raw(vec![keyboard(egui::Key::Tab)], 1.0),
        &model,
        1.0,
        true,
    );
    let _ = present(
        &mut host,
        raw(vec![keyboard(egui::Key::Enter)], 1.0),
        &model,
        1.0,
        true,
    );
    assert_eq!(item_grid::selected(host.context(), &left), Some(1));
    Ok(())
}

fn equipment_inventory(
    bag: &WidgetId,
    gear: &WidgetId,
    entity: uuid::Uuid,
    equipment_item: Option<&str>,
) -> anyhow::Result<UiModel> {
    let stack = |item_id, count, slot: &str| engine_ui::ItemGridItem {
        equip_slot: Some(slot.into()),
        ..inventory_stack(item_id, count)
    };
    let mut model = UiModel::default();
    let mut inventory = Panel::new(
        bag.owner,
        bag.panel.clone(),
        Anchor::Left,
        Some(140.0),
        false,
    )?;
    inventory.add(Widget::ItemGrid {
        id: bag.widget.clone(),
        items: vec![stack("hat", 2, "head")],
        columns: 2,
        cell_size: 48.0,
    })?;
    model.add(inventory)?;
    let mut equipment = Panel::new(
        gear.owner,
        gear.panel.clone(),
        Anchor::Right,
        Some(140.0),
        false,
    )?;
    equipment.add(Widget::EquipmentSlots {
        id: gear.widget.clone(),
        entity,
        slots: vec![
            engine_ui::EquipmentUiSlot {
                id: "head".into(),
                label: "Head".into(),
                item: None,
            },
            engine_ui::EquipmentUiSlot {
                id: "hand".into(),
                label: "Hand".into(),
                item: equipment_item.map(|item| stack(item, 1, "hand")),
            },
        ],
        columns: 2,
        cell_size: 48.0,
    })?;
    model.add(equipment)?;
    Ok(model)
}

#[test]
fn drag_between_item_grid_and_equipment_transfers_one_item_to_matching_slot() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let mut host = UiHost::new(temp.path());
    let bag = item_grid_key(OWNER, "bag", "items");
    let gear = item_grid_key(OWNER, "gear", "outfit");
    let entity = uuid::Uuid::from_u128(77);
    let model = equipment_inventory(&bag, &gear, entity, Some("lantern"))?;
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }

    let bag_pos = grid_cell(&host, &bag, 0)?;
    let head_pos = grid_cell(&host, &gear, 0)?;
    let hand_pos = grid_cell(&host, &gear, 1)?;
    for (from, to, target) in [
        (bag_pos, hand_pos, None),
        (
            bag_pos,
            head_pos,
            Some(engine_ui::ItemTransfer {
                from: bag.clone(),
                to: gear.clone(),
                index: 0,
                count: 1,
                item_id: "hat".into(),
                equipment_source: None,
                equipment_target: Some("head".into()),
            }),
        ),
        (hand_pos, head_pos, None),
        (
            hand_pos,
            bag_pos,
            Some(engine_ui::ItemTransfer {
                from: gear.clone(),
                to: bag.clone(),
                index: 1,
                count: 1,
                item_id: "lantern".into(),
                equipment_source: Some(engine_ui::EquipmentOrigin {
                    entity,
                    slot: "hand".into(),
                }),
                equipment_target: None,
            }),
        ),
    ] {
        drag_inventory_stack(&mut host, &model, from, to);
        let mut release = present(
            &mut host,
            raw(vec![pointer(to, false)], 1.0),
            &model,
            1.0,
            true,
        );
        if let Some(transfer) = target {
            assert_eq!(release.events.take(&transfer.to), None);
            assert_eq!(
                release.events.take(&transfer.from),
                Some(UiEvent::ItemTransfer(Box::new(transfer)))
            );
        }
        assert!(release.events.is_empty());
        assert!(
            present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true)
                .events
                .is_empty()
        );
    }
    Ok(())
}

#[test]
fn click_carry_works_between_inventory_and_matching_equipment_slot() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut host = UiHost::new(temp.path());
    let bag = item_grid_key(OWNER, "bag", "items");
    let gear = item_grid_key(OWNER, "gear", "outfit");
    let entity = uuid::Uuid::from_u128(77);
    let model = equipment_inventory(&bag, &gear, entity, Some("lantern"))?;
    for _ in 0..3 {
        let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
    }

    let bag_pos = grid_cell(&host, &bag, 0)?;
    let head_pos = grid_cell(&host, &gear, 0)?;
    let hand_pos = grid_cell(&host, &gear, 1)?;
    assert!(
        click_stack(&mut host, &model, bag_pos, false)
            .events
            .is_empty()
    );
    assert!(
        click_stack(&mut host, &model, hand_pos, false)
            .events
            .is_empty()
    );
    let mut equipped = click_stack(&mut host, &model, head_pos, false);
    assert_eq!(
        equipped.events.take(&bag),
        Some(UiEvent::ItemTransfer(Box::new(engine_ui::ItemTransfer {
            from: bag.clone(),
            to: gear.clone(),
            index: 0,
            count: 1,
            item_id: "hat".into(),
            equipment_source: None,
            equipment_target: Some("head".into()),
        })))
    );
    assert!(equipped.events.is_empty());

    assert!(
        click_stack(&mut host, &model, hand_pos, false)
            .events
            .is_empty()
    );
    let mut removed = click_stack(&mut host, &model, bag_pos, false);
    assert_eq!(
        removed.events.take(&gear),
        Some(UiEvent::ItemTransfer(Box::new(engine_ui::ItemTransfer {
            from: gear,
            to: bag,
            index: 1,
            count: 1,
            item_id: "lantern".into(),
            equipment_source: Some(engine_ui::EquipmentOrigin {
                entity,
                slot: "hand".into(),
            }),
            equipment_target: None,
        })))
    );
    assert!(removed.events.is_empty());
    Ok(())
}

#[test]
fn drag_from_equipment_ignores_changed_owner_or_item() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let bag = item_grid_key(OWNER, "bag", "items");
    let gear = item_grid_key(OWNER, "gear", "outfit");
    let entity = uuid::Uuid::from_u128(77);
    let model = equipment_inventory(&bag, &gear, entity, Some("lantern"))?;
    for (next_entity, next_item) in [
        (uuid::Uuid::from_u128(78), Some("lantern")),
        (entity, Some("torch")),
        (entity, None),
    ] {
        let mut host = UiHost::new(temp.path());
        for _ in 0..3 {
            let _ = present(&mut host, raw(Vec::new(), 1.0), &model, 1.0, true);
        }
        let source = grid_cell(&host, &gear, 1)?;
        let target = grid_cell(&host, &bag, 0)?;
        drag_inventory_stack(&mut host, &model, source, target);
        let changed = equipment_inventory(&bag, &gear, next_entity, next_item)?;
        let release = present(
            &mut host,
            raw(vec![pointer(target, false)], 1.0),
            &changed,
            1.0,
            true,
        );
        assert!(release.events.is_empty());
    }
    Ok(())
}
