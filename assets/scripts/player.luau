-- Semantic bindings live in project.ron. Click Viewport to capture them in Play.
local back_to_ground = require("scripts/std/back_to_ground")

local speed = 4.0 -- m/s
local jump_speed = 5.5 -- m/s
local lowest = -20 -- meters

return {
    on_update = function(self, dt)
        back_to_ground(self, dt, lowest)
        local camera = self.state.move_camera
        if not camera or not camera:is_valid() then
            camera = Scene.find_by_name("Chase camera")
            self.state.move_camera = camera
        end
        local yaw = 0
        if camera then
            local _, camera_yaw = camera:get_rotation_euler()
            yaw = camera_yaw or 0
        end

        local x = Input.axis("move_x")
        local forward = Input.axis("move_y")
        local length = math.max(1, math.sqrt(x * x + forward * forward))
        local c, s = math.cos(yaw), math.sin(yaw)
        -- Normalize diagonals but keep ratios and sub-unit analog motion.
        self.entity:set_move_velocity(speed * (c * x - s * forward) / length,
            speed * (-s * x - c * forward) / length)
        if Input.action_just_pressed("jump") and self.entity:is_grounded() then
            self.entity:jump(jump_speed)
        end
    end,
}
