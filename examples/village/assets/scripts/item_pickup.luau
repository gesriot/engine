return {
    on_interact = function(self, _actor)
        local counterweight = self.props.item == "counterweight"
        if counterweight and not State.get("bell.briefed") then
            Game.state.cue = "village-cue-ask-elin"
            return
        end
        if Items.pick_up(self.entity, Inventory.game("player")) > 0 then
            Audio.play("audio/token.wav", "sfx")
            if counterweight then
                Journal.add("mill-bell", "journal-bell-weight")
            end
        end
    end,
}
