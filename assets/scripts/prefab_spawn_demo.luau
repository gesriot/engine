return {
    on_update = function(self)
        if not Input.is_key_just_pressed("P") then
            return
        end
        self.state.count = (self.state.count or 0) + 1
        local copy = Scene.spawn_prefab("prefabs/spinner.prefab.ron", -3 + self.state.count * 1.5, 0, -3)
        assert(not copy:is_valid(), "spawn is deferred until flush")
    end,
}
