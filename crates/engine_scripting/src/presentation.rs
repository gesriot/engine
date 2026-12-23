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
    pub paused: bool,
    pub quit: bool,
    /// The player has just left the window. True for one tick.
    pub focus_lost: bool,
    pub(crate) rebind: Option<String>,
    pub(crate) settings: Option<engine_project::PlayerSettings>,
    pub localization: Option<engine_localization::Localization>,
    project_name: Option<String>,
    game_title: Option<String>,
}

impl GamePresentation {
    pub fn set_player_settings(&mut self, settings: engine_project::PlayerSettings) {
        self.settings = Some(settings);
        self.apply_settings_language();
    }

    pub(crate) fn apply_settings_language(&mut self) {
        if let Some((settings, catalog)) = self.settings.as_ref().zip(self.localization.as_mut())
            && let Err(error) = catalog.set_language(&settings.language().to_string())
        {
            tracing::warn!(%error, "Could not use player language");
        }
        self.refresh_title();
    }

    pub fn ui_scale(&self) -> f32 {
        self.settings
            .as_ref()
            .map_or(1.0, engine_project::PlayerSettings::ui_scale)
    }

    pub fn player_settings(&self) -> Option<&engine_project::PlayerSettings> {
        self.settings.as_ref()
    }

    pub fn cancel_rebind(&mut self) {
        self.rebind = None;
    }

    pub fn reset_after_load(&mut self) {
        self.paused = false;
        self.mode = GameUiMode::Game;
        self.cancel_rebind();
    }

    pub fn localize(
        &mut self,
        project_name: String,
        localization: engine_localization::Localization,
    ) {
        self.project_name = Some(project_name);
        self.localization = Some(localization);
        self.refresh_title();
    }

    pub fn game_title(&self) -> Option<&str> {
        self.game_title.as_deref()
    }

    pub fn refresh_title(&mut self) {
        self.game_title = self
            .project_name
            .as_deref()
            .zip(self.localization.as_mut())
            .map(|(name, loc)| loc.title(name));
    }

    pub fn refresh_catalogs(&mut self) {
        if self
            .localization
            .as_mut()
            .is_some_and(engine_localization::Localization::poll_reload)
        {
            self.refresh_title();
        }
    }

    pub fn clear_ui(&mut self) {
        self.model = UiModel::default();
        self.events = UiEvents::default();
        self.has_ui = false;
    }
}

pub(crate) fn install_game_presentation(lua: &Lua, game: &Table) -> mlua::Result<()> {
    game.raw_set(
        "set_paused",
        lua.create_function(|lua, paused: bool| {
            with_context(lua, |ctx| {
                ctx.presentation.paused = paused;
                if paused {
                    ctx.input.reset();
                }
                Ok(())
            })
        })?,
    )?;
    game.raw_set(
        "is_paused",
        lua.create_function(|lua, ()| {
            crate::api::read_context(lua, |ctx| Ok(ctx.presentation.paused))
        })?,
    )?;
    game.raw_set(
        "focus_lost",
        lua.create_function(|lua, ()| {
            crate::api::read_context(lua, |ctx| Ok(ctx.presentation.focus_lost))
        })?,
    )?;
    game.raw_set(
        "quit",
        lua.create_function(|lua, ()| {
            with_context(lua, |ctx| {
                ctx.presentation.quit = true;
                Ok(())
            })
        })?,
    )?;
    game.raw_set(
        "set_ui_mode",
        lua.create_function(|lua, mode: String| {
            let mode = match mode.as_str() {
                "game" => GameUiMode::Game,
                "menu" => GameUiMode::Menu,
                _ => return Err(mlua::Error::runtime("UI mode must be 'game' or 'menu'")),
            };
            with_context(lua, |context| {
                if context.presentation.mode != mode {
                    context.input.reset();
                    context.presentation.cancel_rebind();
                    context.presentation.mode = mode;
                }
                Ok(())
            })
        })?,
    )
}
