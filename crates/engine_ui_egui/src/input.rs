use egui::{Event, MouseWheelUnit, Pos2, RawInput, Rect, Vec2, vec2};

/// The room that an enlarged interface leaves itself, in its own points. Less
/// than that, and the panels of a game cover each other and the crosshair.
const ENLARGED_ROOM: Vec2 = vec2(800.0, 450.0);

/// The scale to draw with: what the player has chosen, but in a small window
/// not larger than what still shows the interface. At 1 or less it is kept.
pub fn fitting_scale(viewport: Vec2, chosen: f32) -> f32 {
    let room = (viewport / ENLARGED_ROOM).min_elem();
    chosen.min(room.max(1.0))
}

/// Restrict a window's native-point input to a local game viewport. Preserve
/// pointer releases outside the viewport so a drag can end there.
pub fn localize_input(input: &mut RawInput, viewport: Rect) {
    remap_events(input, viewport.min, 1.0);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, viewport.size()));
}

pub(crate) fn apply_scale(input: &mut RawInput, scale: f32) {
    if scale == 1.0 {
        return;
    }
    let viewport = input.viewports.entry(input.viewport_id).or_default();
    viewport.native_pixels_per_point =
        Some(viewport.native_pixels_per_point.unwrap_or(1.0) * scale);
    input.screen_rect = input.screen_rect.map(|rect| {
        Rect::from_min_max(
            (rect.min.to_vec2() / scale).to_pos2(),
            (rect.max.to_vec2() / scale).to_pos2(),
        )
    });
    remap_events(input, Pos2::ZERO, scale);
}

fn remap_events(input: &mut RawInput, origin: Pos2, scale: f32) {
    for event in &mut input.events {
        match event {
            Event::PointerMoved(pos)
            | Event::PointerButton { pos, .. }
            | Event::Touch { pos, .. } => *pos = ((*pos - origin) / scale).to_pos2(),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta,
                ..
            } => *delta /= scale,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{ViewportId, pos2, vec2};

    #[test]
    fn only_an_enlarged_interface_yields_to_a_small_window() {
        for (viewport, chosen, drawn) in [
            (vec2(1920.0, 1080.0), 2.0, 2.0),
            (vec2(1280.0, 720.0), 1.5, 1.5),
            (vec2(1280.0, 720.0), 2.5, 1.6),
            (vec2(461.0, 720.0), 2.5, 1.0),
            (vec2(237.0, 186.0), 2.5, 1.0),
            (vec2(237.0, 186.0), 0.5, 0.5),
        ] {
            assert_eq!(fitting_scale(viewport, chosen), drawn, "{viewport}");
        }
    }

    #[test]
    fn viewport_origin_and_scale_affect_pointer_and_pixels_consistently() {
        let mut input = RawInput::default();
        input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(2.0);
        input.events.push(Event::PointerMoved(pos2(452.0, 286.0)));
        localize_input(
            &mut input,
            Rect::from_min_size(pos2(300.0, 100.0), vec2(600.0, 400.0)),
        );
        apply_scale(&mut input, 1.5);
        assert_eq!(
            input.screen_rect.map(|rect| rect.size()),
            Some(vec2(400.0, 400.0 / 1.5))
        );
        assert_eq!(input.viewport().native_pixels_per_point, Some(3.0));
        assert_eq!(
            input.events,
            vec![Event::PointerMoved(pos2(152.0 / 1.5, 124.0))]
        );
    }
}
