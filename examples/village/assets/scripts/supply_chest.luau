return {
    on_interact = function(_self, _actor)
        Audio.play("audio/door.wav", "sfx")
        Game.state.village_chest_open = true
        Game.state.village_inventory_open = true
        Game.set_ui_mode("menu")
    end,
}
