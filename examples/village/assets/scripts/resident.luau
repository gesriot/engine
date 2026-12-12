return {
    on_dialogue_event = function(_self, event)
        if event == "bell_restored" then
            Audio.play("audio/token.wav", "sfx", 0.8)
        end
    end,
    on_interact = function(self, _actor)
        if Dialogue.start(self.props.dialogue, self.entity) then
            Game.set_ui_mode("menu")
        end
    end,
}
