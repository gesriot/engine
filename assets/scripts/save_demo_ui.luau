-- The same HUD/menu script accompanies the player on the street and in the house.
local function set_paused(paused)
    Game.set_paused(paused)
    Game.set_ui_mode(if paused then "menu" else "game")
end

local mouse_buttons = {
    MouseLeft = "save-demo-mouse-left",
    MouseRight = "save-demo-mouse-right",
    MouseMiddle = "save-demo-mouse-middle",
    MouseBack = "save-demo-mouse-back",
    MouseForward = "save-demo-mouse-forward",
}
local function key(action)
    local binding = Settings.binding(action)
    if binding == nil then
        return Loc.t("save-demo-unbound")
    end
    local mouse = mouse_buttons[binding]
    return if mouse then Loc.t(mouse) else binding
end

local function hud(ui)
    local counters = ui:panel("counters", "top-left", 190)
    local clock = Clock.time()
    counters:text(Loc.t("save-demo-clock", {
        day = clock.day,
        time = string.format("%02d:%02d", clock.hour, clock.minute),
    }))
    counters:text(Loc.t("save-demo-tokens", { count = #(Game.state.inventory or {}) }))
    local unread = Journal.unread()
    counters:text(Loc.t(
        if unread > 0 then "save-demo-journal-hud-unread" else "save-demo-journal-hud",
        { key = key("journal"), count = unread }
    ))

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

-- Both look axes share one slider. 1 is the sensitivity from project.ron.
local base_sensitivity = 0.002
local function mouse_settings(panel)
    local sensitivity = Settings.axis_sensitivity("look_x")
    if not sensitivity then
        return
    end
    local value = sensitivity / base_sensitivity
    local edited = panel:slider("mouse", Loc.t("save-demo-mouse"), value, 0.2, 3, true)
    if edited ~= value then
        Settings.set_axis_sensitivity("look_x", edited * base_sensitivity)
        -- Keep an inverted vertical axis inverted.
        local vertical = Settings.axis_sensitivity("look_y") or sensitivity
        local sign = if vertical < 0 then -1 else 1
        Settings.set_axis_sensitivity("look_y", sign * edited * base_sensitivity)
    end
end

local function music(self)
    local track = self.props.music
    if track then
        Audio.music(track, 1.25)
    end
end

local function menu(ui)
    local panel = ui:panel("pause", "center", 400)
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
    mouse_settings(panel)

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

local function conversation(ui, current)
    -- Separate anchors keep the conversation and the journal usable together.
    -- Responses arrive one presentation frame later. A different Say must
    -- never consume the preceding Say's Next or shared choice ID.
    local panel = ui:panel("dialogue:" .. current.node, "left", 365)
    local args = current.args or {}
    if args.speaker_name ~= nil then
        panel:text(Loc.t(args.speaker_name))
    end
    if current.text ~= nil then
        panel:text(Loc.t(current.text, args))
    end
    if current.check ~= nil then
        panel:text(Loc.t("save-demo-dialogue-check", {
            name = Loc.t("save-demo-dialogue-check-" .. current.check.name),
            difficulty = current.check.difficulty,
            result = Loc.t(if current.check.success then "save-demo-dialogue-check-success" else "save-demo-dialogue-check-failure"),
        }))
    end
    for _, choice in ipairs(current.choices) do
        if button(panel, "choice-" .. choice.id, Loc.t(choice.text, choice.args)) then
            Dialogue.choose(choice.id)
            return
        end
    end
    if current.can_continue and button(panel, "next", Loc.t("save-demo-dialogue-next")) then
        Dialogue.continue()
        return
    end
    if button(panel, "save_dialogue", Loc.t("save-demo-save")) then
        Game.save("quick", Loc.t("save-demo-quick-label"))
    end
end

local journal_max_bytes = 64 * 1024

local function journal_entries(self, panel, group)
    for _, entry in ipairs(Journal.entries(group)) do
        panel:text(Loc.t(if entry.own then "save-demo-journal-own" else "save-demo-journal-record"))
        local edited = panel:text_area("entry-" .. entry.id, entry.text, 4)
        if edited ~= entry.text then
            if #edited <= journal_max_bytes then
                Journal.edit(entry.id, edited)
            else
                panel:text(Loc.t("save-demo-journal-too-long"))
            end
        end
        if entry.original ~= nil then
            panel:text(Loc.t("save-demo-journal-original", { text = entry.original }))
            if button(panel, "revert-" .. entry.id, Loc.t("save-demo-journal-revert")) then
                Journal.revert(entry.id)
            end
        end
        if entry.own and button(panel, "remove-" .. entry.id, Loc.t("save-demo-journal-remove")) then
            Journal.remove(entry.id)
        end
    end

    local draft = self.state.journal_draft or ""
    local edited = panel:text_area("new-note", draft, 3, Loc.t("save-demo-journal-note-hint"))
    if #edited <= journal_max_bytes then
        draft = edited
        self.state.journal_draft = draft
    else
        panel:text(Loc.t("save-demo-journal-too-long"))
    end
    if button(panel, "add-note", Loc.t("save-demo-journal-add")) and #draft > 0 then
        Journal.add_note(group, draft)
        self.state.journal_draft = ""
    end
end

local function journal_panel(self, ui)
    local panel = ui:panel("journal", "right", 320)
    panel:text(Loc.t("save-demo-journal-title"))
    local unread = Journal.unread()
    if unread > 0 then
        panel:text(Loc.t("save-demo-journal-unread", { count = unread }))
        Journal.mark_read()
    end
    -- Close is always reachable, even below a long edit or many groups.
    if button(panel, "close-journal", Loc.t("save-demo-journal-close")) then
        self.state.journal_open = false
        return
    end

    local groups = Journal.groups()
    local selection = self.state.journal_group or (groups[1] and groups[1].id) or ""
    local selected_title = Loc.t("save-demo-journal-ungrouped")
    if button(panel, "show-ungrouped", selected_title) then
        selection = ""
    end
    for _, group in ipairs(groups) do
        local title = Loc.t("save-demo-journal-group", {
            title = group.title,
            status = Loc.t("save-demo-journal-status-" .. group.status),
        })
        if button(panel, "group-" .. group.id, title) then
            selection = group.id
        end
    end
    if selection ~= "" then
        for _, group in ipairs(groups) do
            if group.id == selection then
                selected_title = group.title
                break
            end
        end
    end
    self.state.journal_group = selection
    panel:text(selected_title)
    journal_entries(self, panel, if selection == "" then nil else selection)
end

return {
    on_start = music,
    on_scene_enter = music,
    on_update = function(self)
        if Input.action_just_pressed("advance_hour") then
            Clock.advance(1)
        end
        if Input.action_just_pressed("menu") and Dialogue.current() == nil and not self.state.journal_open then
            set_paused(true)
        end
    end,
    on_ui = function(self, ui)
        local current = Dialogue.current()
        if Game.is_paused() then
            if Settings.rebinding() == nil and Input.action_just_pressed("menu") then
                set_paused(false)
                hud(ui)
            else
                menu(ui)
            end
            return
        end

        if Input.action_just_pressed("journal") then
            self.state.journal_open = not self.state.journal_open
        end
        if current ~= nil and Input.action_just_pressed("menu") then
            Dialogue.finish()
        end
        if current ~= nil or self.state.journal_open then
            Game.set_ui_mode("menu")
            if current ~= nil then
                conversation(ui, current)
                local unread = Journal.unread()
                if not self.state.journal_open and unread > 0 then
                    ui:panel("journal-badge", "top-left", 200):text(Loc.t("save-demo-journal-hud-unread", {
                        key = key("journal"),
                        count = unread,
                    }))
                end
            end
            if self.state.journal_open then
                journal_panel(self, ui)
            end
        else
            Game.set_ui_mode("game")
            hud(ui)
        end
    end,
}
