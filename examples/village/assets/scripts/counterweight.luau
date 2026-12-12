return {
    on_interact = function(self, _actor)
        if not State.get("bell.briefed") then
            Game.state.cue = "village-cue-ask-elin"
            return
        end
        Audio.play("audio/token.wav", "sfx")
        State.set("bell.weight_found", true)
        Journal.add("mill-bell", "journal-bell-weight")
        self.entity:destroy()
    end,
}
