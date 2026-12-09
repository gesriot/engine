-- Generated from "mover.bp.ron". Do not edit.

return {
    on_start = function(self)
        self.state.collisions = 0.0
        self.state.jump_held = false
    end,
    on_update = function(self, dt)
        local n2 = dt * 0.45
        local n3 = vector.create(n2, 0.0, 0.0)
        self.entity:translate(n3.x, n3.y, n3.z)
        local n5 = Input.is_key_down("J")
        if n5 then
            local n7 = if self.state.jump_held == nil then false else self.state.jump_held
            local n8 = not n7
            if n8 then
                self.entity:apply_impulse(0.0, 2.4, 0.0)
                self.state.jump_held = true
            end
        else
            self.state.jump_held = false
        end
    end,
    on_collision_enter = function(self, other)
        local n14 = if self.state.collisions == nil then 0.0 else self.state.collisions
        local n15 = n14 + 1.0
        self.state.collisions = n15
        Log.info("Mover blueprint collision")
    end,
}
