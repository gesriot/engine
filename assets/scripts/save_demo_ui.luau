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

local function button(panel, id, label)
    if panel:button(id, label) then
        Audio.play("audio/save_demo/ui_click.wav", "ui", 0.65)
        return true
    end
    return false
end

local buses = {
    { "master", "save-demo-volume-master" },
    { "music", "save-demo-volume-music" },
    { "sfx", "save-demo-volume-sfx" },
    { "ui", "save-demo-volume-ui" },
}
local function sound_settings(panel)
    for _, entry in ipairs(buses) do
        local bus, label = entry[1], entry[2]
        local volume = Audio.volume(bus)
        local edited = panel:slider("volume_" .. bus, Loc.t(label), volume, 0, 1, true)
        if edited ~= volume then
            Audio.set_volume(bus, edited)
        end
    end
end

local function music(self)
    local track = self.props.music
    if track then
        Audio.music(track, 1.25)
    end
end

local function menu(ui)
    local panel = ui:panel("pause", "center", 320)
    panel:text(Loc.t("save-demo-paused"))
    if button(panel, "continue", Loc.t("save-demo-continue")) then
        set_paused(false)
        return
    end

    if button(panel, "save", Loc.t("save-demo-save")) then
        Game.save("quick", Loc.t("save-demo-quick-label"))
    end
    if button(panel, "load", Loc.t("save-demo-load")) then
        Game.load("quick")
    end

    panel:text(Loc.t("save-demo-name"))
    local name = Game.state.character_name or ""
    local edited = panel:input("name", name, Loc.t("save-demo-name-hint"))
    if edited ~= name then
        Game.state.character_name = edited
    end

    panel:text(Loc.t("save-demo-language"))
    if button(panel, "language_en", Loc.t("save-demo-language-en")) then
        Loc.set_language("en")
    end
    if button(panel, "language_ru", Loc.t("save-demo-language-ru")) then
        Loc.set_language("ru")
    end
    local scale = Settings.ui_scale()
    local edited_scale = panel:slider("scale", Loc.t("save-demo-ui-scale"), scale, 0.5, 2.5, true)
    if edited_scale ~= scale then
        Settings.set_ui_scale(edited_scale)
    end

    sound_settings(panel)

    if Settings.rebinding() ~= nil then
        panel:text(Loc.t("save-demo-rebind-prompt"))
    else
        if button(panel, "bind_jump", Loc.t("save-demo-rebind-jump", { key = key("jump") })) then
            Settings.rebind("jump")
        end
        if button(panel, "bind_interact", Loc.t("save-demo-rebind-interact", { key = key("interact") })) then
            Settings.rebind("interact")
        end
    end
    if button(panel, "reset", Loc.t("save-demo-reset")) then
        Settings.reset()
    end
    if button(panel, "quit", Loc.t("save-demo-quit")) then
        Game.quit()
    end
end

return {
    on_start = music,
    on_scene_enter = music,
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
