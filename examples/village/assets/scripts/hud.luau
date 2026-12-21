-- The square and the mill share a HUD, a pause menu, a journal and inventory.
local function set_paused(paused)
    Game.set_paused(paused)
    Game.set_ui_mode(if paused then "menu" else "game")
end

local function key(action)
    return Settings.binding(action) or Loc.t("village-unbound")
end

local function hud(ui)
    local counters = ui:panel("counters", "top-left", 222)
    local clock = Clock.time()
    counters:text(Loc.t("village-clock", {
        day = clock.day,
        time = string.format("%02d:%02d", clock.hour, clock.minute),
    }))
    counters:text(Loc.t("village-reputation", { reputation = State.get("village.reputation") }))
    local unread = Journal.unread()
    counters:text(Loc.t(
        if unread > 0 then "village-journal-hud-unread" else "village-journal-hud",
        { key = key("journal"), count = unread }
    ))

    counters:text(Loc.t("village-inventory-hud", { key = key("inventory") }))

    if not State.get("bell.briefed") and not State.get("bell.restored") then
        counters:text(Loc.t("village-welcome-hint"))
    end

    if Game.state.cue ~= nil then
        counters:text(Loc.t(Game.state.cue))
    end

    local target = Interaction.current()
    if target ~= nil then
        local prompt = ui:panel("interaction", "bottom", 360)
        prompt:text(Loc.t("village-interaction", {
            key = key("interact"),
            verb = Loc.t(target.verb),
        }))
        prompt:text(Loc.t(target.hint))
    end
end

local function button(panel, id, label)
    if panel:button(id, label) then
        Audio.play("audio/ui_click.wav", "ui", 0.65)
        return true
    end
    return false
end

local buses = {
    { "master", "village-volume-master" },
    { "music", "village-volume-music" },
    { "sfx", "village-volume-sfx" },
    { "ui", "village-volume-ui" },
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
    local edited = panel:slider("mouse", Loc.t("village-mouse"), value, 0.2, 3, true)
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
    panel:text(Loc.t("village-paused"))
    if button(panel, "continue", Loc.t("village-continue")) then
        set_paused(false)
        return
    end

    if button(panel, "save", Loc.t("village-save")) then
        Game.save("quick", Loc.t("village-quick-label"))
    end
    if button(panel, "load", Loc.t("village-load")) then
        Game.load("quick")
    end

    panel:text(Loc.t("village-name"))
    local name = Game.state.character_name or ""
    local edited = panel:input("name", name, Loc.t("village-name-hint"))
    if edited ~= name then
        Game.state.character_name = edited
    end

    panel:text(Loc.t("village-language"))
    if button(panel, "language_en", Loc.t("village-language-en")) then
        Loc.set_language("en")
    end
    if button(panel, "language_ru", Loc.t("village-language-ru")) then
        Loc.set_language("ru")
    end
    local scale = Settings.ui_scale()
    local edited_scale = panel:slider("scale", Loc.t("village-ui-scale"), scale, 0.5, 2.5, true)
    if edited_scale ~= scale then
        Settings.set_ui_scale(edited_scale)
    end

    sound_settings(panel)
    mouse_settings(panel)

    if Settings.rebinding() ~= nil then
        panel:text(Loc.t("village-rebind-prompt"))
    else
        if button(panel, "bind_jump", Loc.t("village-rebind-jump", { key = key("jump") })) then
            Settings.rebind("jump")
        end
        if button(panel, "bind_interact", Loc.t("village-rebind-interact", { key = key("interact") })) then
            Settings.rebind("interact")
        end
    end
    if button(panel, "reset", Loc.t("village-reset")) then
        Settings.reset()
    end
    if button(panel, "quit", Loc.t("village-quit")) then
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
    for _, choice in ipairs(current.choices) do
        if button(panel, "choice-" .. choice.id, Loc.t(choice.text, choice.args)) then
            Dialogue.choose(choice.id)
            return
        end
    end
    if current.can_continue and button(panel, "next", Loc.t("village-dialogue-next")) then
        Dialogue.continue()
        return
    end
    if button(panel, "save_dialogue", Loc.t("village-save")) then
        Game.save("quick", Loc.t("village-quick-label"))
    end
end

local journal_max_bytes = 64 * 1024

local function journal_entries(self, panel, group)
    for _, entry in ipairs(Journal.entries(group)) do
        panel:text(Loc.t(if entry.own then "village-journal-own" else "village-journal-record"))
        local edited = panel:text_area("entry-" .. entry.id, entry.text, 4)
        if edited ~= entry.text then
            if #edited <= journal_max_bytes then
                Journal.edit(entry.id, edited)
            else
                panel:text(Loc.t("village-journal-too-long"))
            end
        end
        if entry.original ~= nil then
            panel:text(Loc.t("village-journal-original", { text = entry.original }))
            if button(panel, "revert-" .. entry.id, Loc.t("village-journal-revert")) then
                Journal.revert(entry.id)
            end
        end
        if entry.own and button(panel, "remove-" .. entry.id, Loc.t("village-journal-remove")) then
            Journal.remove(entry.id)
        end
    end

    local draft = self.state.journal_draft or ""
    local edited = panel:text_area("new-note", draft, 3, Loc.t("village-journal-note-hint"))
    if #edited <= journal_max_bytes then
        draft = edited
        self.state.journal_draft = draft
    else
        panel:text(Loc.t("village-journal-too-long"))
    end
    if button(panel, "add-note", Loc.t("village-journal-add")) and #draft > 0 then
        Journal.add_note(group, draft)
        self.state.journal_draft = ""
    end
end

local function journal_panel(self, ui)
    local panel = ui:panel("journal", "right", 320)
    panel:text(Loc.t("village-journal-title"))
    local unread = Journal.unread()
    if unread > 0 then
        panel:text(Loc.t("village-journal-unread", { count = unread }))
        Journal.mark_read()
    end
    -- Close is always reachable, even below a long edit or many groups.
    if button(panel, "close-journal", Loc.t("village-journal-close")) then
        self.state.journal_open = false
        return
    end

    local groups = Journal.groups()
    local selection = self.state.journal_group or (groups[1] and groups[1].id) or ""
    local selected_title = Loc.t("village-journal-ungrouped")
    if button(panel, "show-ungrouped", selected_title) then
        selection = ""
    end
    for _, group in ipairs(groups) do
        local title = Loc.t("village-journal-group", {
            title = group.title,
            status = Loc.t("village-journal-status-" .. group.status),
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

local function close_inventory()
    Game.state.village_inventory_open = nil
    Game.state.village_chest_open = nil
    Game.set_ui_mode("game")
end

-- The engine stores the property but knows nothing about weight. Presentation
-- and any rules for it belong to the game, just like rules for trade or damage.
local function stack_weight(stack)
    local item = Items.get(stack.id)
    local weight = item and item.props and item.props.weight
    if type(weight) == "number" then
        return Loc.t("village-item-weight", { weight = math.round(weight * stack.count * 100) / 100 })
    end
    return ""
end

-- Keep the source index mapping aligned with project.ron. Luau, not the
-- widget, decides which inventory is credited for a displaced item.
local slot_order = { "head", "hand_right", "back" }

local function inventory_menu(ui)
    local player = Inventory.game("player")
    local owner = Scene.find_by_name("Player")
    local chest_entity = if Game.state.village_chest_open then Scene.find_by_name("Supply chest") else nil
    local chest = chest_entity and chest_entity:inventory()
    local options = { columns = 4, cell_size = 52, tooltip = stack_weight }
    local player_panel = ui:panel("player-inventory", if chest then "left" else "center", 275)
    player_panel:text(Loc.t("village-player-inventory"))
    if button(player_panel, "close-inventory", Loc.t("village-inventory-close")) then
        close_inventory()
        return
    end
    local moved = player_panel:item_grid("player", player, options)
    local removed
    if owner and owner:animation() then
        player_panel:text(Loc.t("village-equipment"))
        removed = player_panel:equipment_slots("equipment", owner, {
            columns = 3,
            cell_size = 78,
            tooltip = stack_weight,
            labels = {
                head = Loc.t("village-slot-head"),
                hand_right = Loc.t("village-slot-hand-right"),
                back = Loc.t("village-slot-back"),
            },
        })
    end

    local returned
    if chest then
        local chest_panel = ui:panel("chest-inventory", "right", 275)
        chest_panel:text(Loc.t("village-chest-inventory"))
        returned = chest_panel:item_grid("chest", chest, options)
    end

    if moved and moved.from == "player" then
        if moved.to == "chest" and chest then
            player:move(moved.index, chest, moved.count)
        elseif moved.to == "equipment" and owner then
            owner:equip(player, moved.index)
        end
    elseif returned and returned.from == "chest" then
        if returned.to == "player" then
            chest:move(returned.index, player, returned.count)
        elseif returned.to == "equipment" and owner then
            owner:equip(chest, returned.index)
        end
    elseif removed and removed.from == "equipment" and owner then
        local slot = slot_order[removed.index]
        local destination = if removed.to == "player" then player elseif removed.to == "chest" then chest else nil
        if slot and destination then
            owner:unequip(slot, destination)
        end
    end
end

return {
    on_start = music,
    on_scene_enter = music,
    on_update = function(self, dt)
        if Game.state.cue ~= nil then
            self.state.cue_remaining = (self.state.cue_remaining or 4) - dt
            if self.state.cue_remaining <= 0 then
                self.state.cue_remaining = nil
                Game.state.cue = nil
            end
        end
        if Input.action_just_pressed("advance_hour") then
            Clock.advance(1)
        end
        if Input.action_just_pressed("menu") and Dialogue.current() == nil
            and not self.state.journal_open and not Game.state.village_inventory_open then
            set_paused(true)
        end
    end,
    on_ui = function(self, ui)
        if Input.is_key_just_pressed("F5") then
            Game.save("quick", Loc.t("village-quick-label"))
        elseif Input.is_key_just_pressed("F9") then
            Game.load("quick")
        end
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

        local inventory_key = Input.action_just_pressed("inventory")
        if Game.state.village_inventory_open then
            if inventory_key or Input.action_just_pressed("menu") then
                close_inventory()
            else
                Game.set_ui_mode("menu")
                inventory_menu(ui)
            end
            return
        elseif current == nil and inventory_key then
            self.state.journal_open = false
            Game.state.village_inventory_open = true
            Game.set_ui_mode("menu")
            inventory_menu(ui)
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
                    ui:panel("journal-badge", "top-left", 200):text(Loc.t("village-journal-hud-unread", {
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
