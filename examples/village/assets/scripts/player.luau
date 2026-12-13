local movement = require("scripts/movement")

return {
    on_update = movement.on_update,
    on_late_update = movement.on_late_update,
    on_scene_enter = function(self, spawn)
        self.entity:set_position(spawn:get_world_position())
        self.entity:set_move_velocity(0, 0)
        self.state.last_x, self.state.last_z, self.state.walk_speed = nil, nil, nil
    end,
}
