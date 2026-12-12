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
