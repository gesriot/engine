return {
    on_interact = function(self, _actor)
        if not State.get("village.sign_fixed") then
            Audio.play("audio/door.wav", "sfx", 0.6)
            State.set("village.sign_fixed", true)
            State.add("village.reputation", 2)
            if self.props.sign then self.props.sign:set_rotation_euler(0, 0, 0) end
            Game.state.cue = "village-cue-sign-fixed"
            self.entity:destroy()
        end
    end,
}
