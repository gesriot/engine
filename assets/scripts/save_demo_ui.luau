-- The same HUD/menu script accompanies the player on the street and in the house.
local function set_paused(paused)
    Game.set_paused(paused)
    Game.set_ui_mode(if paused then "menu" else "game")
end

local function key(action)
    return Settings.binding(action) or Loc.t("save-demo-unbound")
end

local function hud(ui)
    local counters = ui:panel("counters", "top-left", 190, true)
    counters:text(Loc.t("save-demo-tokens", { count = #(Game.state.inventory or {}) }))

    local target = Interaction.current()
    if target ~= nil then
        local prompt = ui:panel("interaction", "bottom", 360)
        prompt:text(Loc.t("save-demo-interaction", {
            key = key("interact"),
            verb = Loc.t(target.verb),
        }))
        prompt:text(Loc.t(target.hint))
    end
end

local function menu(ui)
    local panel = ui:panel("pause", "center", 320)
    panel:text(Loc.t("save-demo-paused"))
    if panel:button("continue", Loc.t("save-demo-continue")) then
        set_paused(false)
        return
    end

    if panel:button("save", Loc.t("save-demo-save")) then
        Game.save("quick", Loc.t("save-demo-quick-label"))
    end
    if panel:button("load", Loc.t("save-demo-load")) then
        Game.load("quick")
    end

    panel:text(Loc.t("save-demo-name"))
    local name = Game.state.character_name or ""
    local edited = panel:input("name", name, Loc.t("save-demo-name-hint"))
    if edited ~= name then
        Game.state.character_name = edited
    end

    panel:text(Loc.t("save-demo-language"))
    if panel:button("language_en", Loc.t("save-demo-language-en")) then
        Loc.set_language("en")
    end
    if panel:button("language_ru", Loc.t("save-demo-language-ru")) then
        Loc.set_language("ru")
    end
    local scale = Settings.ui_scale()
    local edited_scale = panel:slider("scale", Loc.t("save-demo-ui-scale"), scale, 0.5, 2.5, true)
    if edited_scale ~= scale then
        Settings.set_ui_scale(edited_scale)
    end

    if Settings.rebinding() ~= nil then
        panel:text(Loc.t("save-demo-rebind-prompt"))
    else
        if panel:button("bind_jump", Loc.t("save-demo-rebind-jump", { key = key("jump") })) then
            Settings.rebind("jump")
        end
        if panel:button("bind_interact", Loc.t("save-demo-rebind-interact", { key = key("interact") })) then
            Settings.rebind("interact")
        end
    end
    if panel:button("reset", Loc.t("save-demo-reset")) then
        Settings.reset()
    end
    if panel:button("quit", Loc.t("save-demo-quit")) then
        Game.quit()
    end
end

return {
    on_update = function()
        if Input.action_just_pressed("menu") then
            set_paused(true)
        end
    end,
    on_ui = function(_self, ui)
        if Game.is_paused() and Settings.rebinding() == nil and Input.action_just_pressed("menu") then
            set_paused(false)
        end
        if Game.is_paused() then
            menu(ui)
        else
            hud(ui)
        end
    end,
}
