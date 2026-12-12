-- The engine picks this door, checks line of sight, and calls the hook once.
return {
    on_interact = function(self, _actor)
        Audio.play("audio/save_demo/door.wav", "sfx")
        Log.info("Transition requested: " .. self.props.route)
        Game.change_scene(self.props.destination, "Arrival")
    end,
}
