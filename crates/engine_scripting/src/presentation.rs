use engine_ui::{UiEvents, UiModel};
use mlua::{Lua, Table};

use crate::api::with_context;

/// Game-owned mode. Editor focus is native host state, not game state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameUiMode {
    #[default]
    Game,
    Menu,
}

#[derive(Default)]
pub struct GamePresentation {
    pub mode: GameUiMode,
    pub model: UiModel,
    pub events: UiEvents,
    pub has_ui: bool,
}

impl GamePresentation {
    pub fn clear_ui(&mut self) {
        self.model = UiModel::default();
        self.events = UiEvents::default();
        self.has_ui = false;
    }
}

pub(crate) fn install_game_presentation(lua: &Lua, game: &Table) -> mlua::Result<()> {
    game.raw_set(
        "set_ui_mode",
        lua.create_function(|lua, mode: String| {
            let mode = match mode.as_str() {
                "game" => GameUiMode::Game,
                "menu" => GameUiMode::Menu,
                _ => return Err(mlua::Error::runtime("UI mode must be 'game' or 'menu'")),
            };
            with_context(lua, |context| {
                context.presentation.mode = mode;
                Ok(())
            })
        })?,
    )
}
