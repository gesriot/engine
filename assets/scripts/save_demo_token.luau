return {
    on_interact = function(self, _actor)
        Game.state.inventory = Game.state.inventory or {}
        table.insert(Game.state.inventory, "brass_token")
        State.set("house.item_taken", true)
        self.entity:destroy()
        Log.info("Picked up the brass token")
        Log.info("Game.state.inventory = [" .. table.concat(Game.state.inventory, ", ") .. "]")
        Log.info("State.house.item_taken = true")
    end,
}
