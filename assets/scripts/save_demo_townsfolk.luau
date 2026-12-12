return {
    on_arrive = function(self, point, activity)
        Log.info(self.props.faction .. " arrived at " .. point .. " (" .. (activity or "manual") .. ")")
    end,
    on_interact = function(self, _actor)
        if Dialogue.start(self.props.dialogue, self.entity) then
            Game.set_ui_mode("menu")
        end
    end,
    on_dialogue_event = function(self, name, _info)
        Log.info("Dialogue event " .. name .. " from " .. self.props.faction)
    end,
}
