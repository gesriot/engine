return {
    on_update = function(self, dt)
        self.state.turn = ((self.state.turn or 0) + dt * 0.42) % (2 * math.pi)
        self.entity:set_rotation_euler(0, 0, self.state.turn)
    end,
}
