//! Look and first view of a node graph, shared by the Dialogue and Blueprint tabs.

use egui::{Pos2, Ui, emath::TSTransform};
use egui_snarl::ui::{PinPlacement, SnarlStyle};

const READABLE_ZOOM: f32 = 0.85;

pub(crate) fn style() -> SnarlStyle {
    // Pins on the edge of a node leave its labels readable.
    SnarlStyle {
        pin_placement: Some(PinPlacement::Edge),
        pin_size: Some(9.0),
        ..SnarlStyle::new()
    }
}

/// Fitting a large graph makes its text unreadable. The first time a canvas is
/// shown, returns where its first node belongs: near the left edge.
pub(crate) fn reading_start(
    ui: &Ui,
    salt: &(&'static str, String),
    size: egui::Vec2,
) -> Option<Pos2> {
    let shown = ui.id().with(salt);
    let first = ui.data(|data| data.get_temp::<()>(shown)).is_none();
    (first && size.min_elem() > 0.0).then(|| {
        ui.data_mut(|data| data.insert_temp(shown, ()));
        ui.next_widget_position() + egui::vec2(24.0, size.y * 0.35)
    })
}

/// Zooms a fitted graph in until its text is readable, with `node` at `target`.
pub(crate) fn zoom_to_readable(to_global: &mut TSTransform, target: Pos2, node: Pos2) {
    if to_global.scaling < READABLE_ZOOM {
        reveal(to_global, target, node);
    }
}

/// Moves the graph so that `node` is at `target`, and makes its text readable.
pub(crate) fn reveal(to_global: &mut TSTransform, target: Pos2, node: Pos2) {
    to_global.scaling = to_global.scaling.max(READABLE_ZOOM);
    to_global.translation = target.to_vec2() - node.to_vec2() * to_global.scaling;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tiny_graph_is_zoomed_and_its_first_node_lands_on_the_target() {
        let (target, node) = (egui::pos2(30.0, 80.0), egui::pos2(-400.0, 250.0));
        let mut tiny = TSTransform::from_scaling(0.2);
        zoom_to_readable(&mut tiny, target, node);
        assert_eq!(tiny.scaling, READABLE_ZOOM);
        assert!((tiny * node).distance(target) < 0.01);

        let mut readable = TSTransform::from_scaling(1.0);
        zoom_to_readable(&mut readable, target, node);
        assert_eq!(readable, TSTransform::from_scaling(1.0));

        reveal(&mut readable, target, node);
        assert_eq!(
            readable.scaling, 1.0,
            "a readable zoom is the user's choice"
        );
        assert!((readable * node).distance(target) < 0.01);
    }
}
