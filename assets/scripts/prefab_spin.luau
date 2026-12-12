return {
    on_update = function(self, dt)
        self.state.angle = (self.state.angle or 0) + dt * self.props.speed
        self.entity:set_rotation_euler(0, self.state.angle, 0)
    end,
}
