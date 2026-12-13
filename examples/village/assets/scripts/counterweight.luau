-- V3 slots may contain the former counterweight entity without ItemPickup.
-- Keep its script address valid; new scenes use the normal prefab pickup.
return {
    on_interact = function(self, _actor)
        if not State.get("bell.briefed") then
            Game.state.cue = "village-cue-ask-elin"
            return
        end
        if Inventory.game("player"):add("counterweight", 1) == 1 then
            Audio.play("audio/token.wav", "sfx")
            Journal.add("mill-bell", "journal-bell-weight")
            self.entity:destroy()
        end
    end,
}
