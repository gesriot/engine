//! Tests type the way an author does: a click, then a letter in each frame. A
//! field that loses its place after the first letter loses the rest.

use anyhow::{Context, Result};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Ui, vec2};

/// Click the first field that shows `old` and replace its text.
pub(crate) fn type_over(old: &str, new: &str, mut show: impl FnMut(&mut Ui)) -> Result<()> {
    let ctx = egui::Context::default();
    let mut frame = |events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 1200.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, &mut show);
        output.textures_delta.clear();
        output.shapes
    };
    frame(vec![]);
    let field = frame(vec![])
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == old => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .with_context(|| format!("no field with {old:?}"))?;
    let button = |pressed| Event::PointerButton {
        pos: field,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(vec![Event::PointerMoved(field), button(true)]);
    frame(vec![button(false)]);
    frame(vec![Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    }]);
    for letter in new.chars() {
        frame(vec![Event::Text(letter.into())]);
    }
    Ok(())
}
