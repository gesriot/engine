local movement = require("scripts/movement")

return {
    on_update = movement.on_update,
    on_scene_enter = function(self, spawn)
        self.entity:set_position(spawn:get_world_position())
        self.entity:set_move_velocity(0, 0)
    end,
}
