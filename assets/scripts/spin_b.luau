local spin = require("data/spin")

return {
    on_start = function(self)
        self.state.angle = math.pi / 4
    end,
    on_update = function(self, dt)
        self.state.angle = (self.state.angle + spin.speed * dt) % (2 * math.pi)
        self.entity:set_rotation_euler(self.state.angle, 0.0, 0.0)
    end,
    on_reload = function(self)
        Log.info(string.format("Spin B on_reload: speed %.2f rad/s, kept angle %.3f rad", spin.speed, self.state.angle))
    end,
}
