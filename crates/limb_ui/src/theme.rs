use serde::{Deserialize, Serialize};

/// Project presentation settings in logical units. Fonts are ordered from
/// the preferred face to the last fallback and resolved by the project loader.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiTheme {
    pub panel: [u8; 4],
    pub text: [u8; 4],
    pub button: [u8; 4],
    pub button_hovered: [u8; 4],
    pub button_active: [u8; 4],
    pub field: [u8; 4],
    pub accent: [u8; 4],
    pub font_size: f32,
    pub spacing: f32,
    pub padding: f32,
    pub rounding: u8,
    pub fonts: Vec<String>,
}

impl Default for UiTheme {
    fn default() -> Self {
        Self {
            panel: [23, 30, 42, 246],
            text: [239, 244, 252, 255],
            button: [44, 59, 77, 255],
            button_hovered: [60, 82, 108, 255],
            button_active: [53, 97, 127, 255],
            field: [10, 17, 26, 255],
            accent: [73, 166, 183, 255],
            font_size: 16.0,
            spacing: 8.0,
            padding: 14.0,
            rounding: 7,
            fonts: Vec::new(),
        }
    }
}
