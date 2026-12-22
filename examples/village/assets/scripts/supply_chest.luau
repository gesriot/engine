return {
    on_interact = function(self, _actor)
        Audio.play("audio/door.wav", "sfx")
        Game.state.village_chest_open = self.entity
        Game.state.village_inventory_open = true
        Game.set_ui_mode("menu")
    end,
}
