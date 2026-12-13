return {
    on_interact = function(self, _actor)
        Audio.play("audio/door.wav", "sfx")
        Game.state.village_chest_open = nil
        Game.state.village_inventory_open = nil
        Game.change_scene(self.props.destination, "Arrival")
    end,
}
