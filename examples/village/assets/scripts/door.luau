return {
    on_interact = function(self, _actor)
        Audio.play("audio/door.wav", "sfx")
        Game.change_scene(self.props.destination, "Arrival")
    end,
}
