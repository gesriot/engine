//! The "…" button beside a field with an asset path: the files that fit the
//! field, with a search.

use egui::{
    Button, Key, PopupCloseBehavior, Response, RichText, ScrollArea, TextEdit, Ui,
    containers::menu::{MenuButton, MenuConfig},
};

use crate::asset_browser::AssetBrowser;

/// What a field takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fits {
    Mesh,
    Material,
    Sky,
    Picture,
    Sound,
    Script,
    Schedule,
    Prefab,
    Any,
}

impl Fits {
    pub(crate) fn builtins(self) -> &'static [&'static str] {
        match self {
            Self::Mesh => &[
                "builtin://cube",
                "builtin://sphere",
                "builtin://plane",
                "builtin://missing_mesh",
            ],
            Self::Material => &["builtin://default_material", "builtin://missing_material"],
            Self::Sky => &["builtin://procedural_sky"],
            _ => &[],
        }
    }
}

/// One line of the list.
pub(crate) struct Choice {
    pub(crate) path: String,
    /// The name that a part has inside its model.
    pub(crate) name: Option<String>,
    pub(crate) icon: (&'static str, egui::Color32),
}

impl Choice {
    fn matches(&self, search: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(search);
        found(&self.path) || self.name.as_deref().is_some_and(found)
    }
}

/// The field with the button at its right edge. Returns the field and the path
/// that was picked.
pub(crate) fn asset_field(
    ui: &mut Ui,
    browser: &AssetBrowser,
    fits: Fits,
    path: &mut String,
) -> (Response, Option<String>) {
    let button = 26.0;
    let width = ui.available_width() - button - ui.spacing().item_spacing.x;
    let field = ui.add(TextEdit::singleline(path).desired_width(width - 8.0));
    let picked = asset_button(ui, browser, fits, path);
    (field, picked)
}

/// Returns the path that was picked.
pub(crate) fn asset_button(
    ui: &mut Ui,
    browser: &AssetBrowser,
    fits: Fits,
    current: &str,
) -> Option<String> {
    let search_id = ui.id().with("asset search");
    // A click on the search must not close the list.
    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let (response, list) = MenuButton::new("…").config(config).ui(ui, |ui| {
        ui.set_width(320.0);
        let mut search = ui
            .data(|data| data.get_temp::<String>(search_id))
            .unwrap_or_default();
        let field = ui.add(
            TextEdit::singleline(&mut search)
                .hint_text("🔍 Search")
                .desired_width(f32::INFINITY),
        );
        // Before the field takes the focus back.
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if ui.memory(|memory| memory.focused().is_none()) {
            field.request_focus();
        }
        let wanted = search.trim().to_lowercase();
        ui.data_mut(|data| data.insert_temp(search_id, search));
        let mut choices = browser.fitting(fits);
        choices.retain(|choice| choice.matches(&wanted));
        if choices.is_empty() {
            ui.weak(if wanted.is_empty() {
                "The project has no file for this yet."
            } else {
                "Nothing found."
            });
        }
        let mut picked = enter.then(|| choices.first()).flatten();
        let height = ui.spacing().interact_size.y;
        ScrollArea::vertical()
            .max_height(260.0)
            // The menu remembers how low it was with nothing found.
            .min_scrolled_height(260.0)
            .auto_shrink([false, true])
            .show_rows(ui, height, choices.len(), |ui, rows| {
                for choice in &choices[rows] {
                    let mut text = egui::text::LayoutJob::default();
                    let mut add = |part: RichText| {
                        part.append_to(
                            &mut text,
                            ui.style(),
                            egui::FontSelection::Default,
                            egui::Align::Center,
                        );
                    };
                    add(RichText::new(choice.icon.0).color(choice.icon.1));
                    add(RichText::new(format!(" {}", choice.path)));
                    if let Some(name) = &choice.name {
                        add(RichText::new(format!("  {name}")).weak());
                    }
                    let row = ui
                        .add(Button::selectable(choice.path == current, text).truncate())
                        .on_hover_text(&choice.path);
                    if row.clicked() {
                        picked = Some(choice);
                    }
                }
            });
        let picked = picked.map(|choice| choice.path.clone());
        if picked.is_some() {
            ui.close();
        }
        picked
    });
    response.on_hover_text("Choose an asset");
    match list {
        Some(list) if list.inner.is_none() => None,
        // Start the next search from the beginning.
        list => {
            ui.data_mut(|data| data.remove::<String>(search_id));
            list?.inner
        }
    }
}

#[cfg(test)]
mod tests;
