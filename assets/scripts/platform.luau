local travel = 0.8
local angular_speed = 1.25

return {
    on_start = function(self)
        self.state.x, self.state.y, self.state.z = self.entity:get_position()
        self.state.phase = 0.0
    end,

    on_fixed_update = function(self, dt)
        self.state.phase += dt * angular_speed
        -- An authored kinematic target in a fixed hook is passed to Rapier
        -- as motion, not as a teleport.
        self.entity:set_position(self.state.x, self.state.y, self.state.z + travel * math.sin(self.state.phase))
    end,
}
