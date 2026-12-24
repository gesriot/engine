-- A burst of light and sparks that puts itself away. The sparks belong to the
-- scene and burn out on their own, but the sound needs the object to its end.
return {
    on_start = function(self)
        self.state.age = 0
        self.entity:play_sound(self.props.sound, self.props.volume)
    end,
    on_update = function(self, dt)
        self.state.age += dt
        local light = self.props.light
        if light and light:is_valid() and self.state.age > self.props.glow then
            light:destroy()
        end
        if self.state.age > self.props.seconds then
            self.entity:destroy()
        end
    end,
}
