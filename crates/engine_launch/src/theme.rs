//! One look for the editor and the project chooser: fonts, spacing, colors.

use std::sync::Arc;

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, vec2,
};

const TEXT_FONT: &str = "Noto Sans";

/// Install the tool fonts and style. Game UI has its own context and theme.
pub fn install_tool_theme(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, 11.0, FontFamily::Proportional),
            (TextStyle::Body, 13.0, FontFamily::Proportional),
            (TextStyle::Button, 13.0, FontFamily::Proportional),
            (TextStyle::Heading, 16.0, FontFamily::Proportional),
            (TextStyle::Monospace, 12.0, FontFamily::Monospace),
        ]
        .into_iter()
        .map(|(name, size, family)| (name, FontId::new(size, family)))
        .collect();
        style.spacing.item_spacing = vec2(6.0, 4.0);
        style.spacing.button_padding = vec2(7.0, 2.0);
        style.spacing.interact_size.y = 22.0;

        let visuals = &mut style.visuals;
        visuals.panel_fill = Color32::from_gray(34);
        visuals.window_fill = Color32::from_gray(40);
        visuals.extreme_bg_color = Color32::from_gray(22);
        visuals.faint_bg_color = Color32::from_gray(40);
        visuals.selection.bg_fill = Color32::from_rgb(38, 92, 140);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(214, 232, 248));
        visuals.weak_text_alpha = 0.72;
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.fg_stroke.color = Color32::from_gray(204);
        widgets.noninteractive.bg_stroke.color = Color32::from_gray(54);
        widgets.inactive.fg_stroke.color = Color32::from_gray(216);
        widgets.inactive.weak_bg_fill = Color32::from_gray(54);
        widgets.hovered.weak_bg_fill = Color32::from_gray(68);
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(3);
        }
    });
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        TEXT_FONT.into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../../fonts/NotoSans-GameUI.ttf"
        ))),
    );
    let monospace = fonts.families[&FontFamily::Monospace].clone();
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, TEXT_FONT.into());
    // egui keeps arrows and brackets only in its monospace font. Without this
    // fallback they show up as empty boxes in ordinary labels.
    for name in monospace {
        if !proportional.contains(&name) {
            proportional.push(name);
        }
    }
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_have_every_symbol_used_by_the_tools() {
        let ctx = Context::default();
        install_tool_theme(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        let symbols = "Aa Яя Ёё 0 ° ² · × − – — … → ⟦ ⟧ ▸ ▾ ▶ ⏸ ⏹ 🔍 📁 📂 🎬 📦 💬 🔀 🎒 📜 🖼 🔊 🎞 📄 💡 🎥 👤 🗺 📍 ◻ ⚙";
        // `has_glyph` is false for everything in the replacement glyph's font.
        let missing: String = ctx.fonts_mut(|fonts| {
            let mut font = fonts.fonts.font(&FontFamily::Proportional);
            let known = font.characters();
            symbols
                .chars()
                .filter(|symbol| !symbol.is_whitespace() && !known.contains_key(symbol))
                .collect()
        });
        assert!(
            missing.is_empty(),
            "these are drawn as empty boxes: {missing}"
        );
    }
}
