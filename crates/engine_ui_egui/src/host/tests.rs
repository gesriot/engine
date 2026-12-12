use egui::{Modifiers, PointerButton, Pos2, Rect, ViewportId};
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
    let start = extent.min + vec2(40.0, 26.0);
    let end = start + vec2(67.0, 0.0);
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
