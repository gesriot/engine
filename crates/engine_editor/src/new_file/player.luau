-- A third-person player: a root object with a Character Controller.
-- Choose the camera and the speeds in the Inspector.
local back_to_ground = require("scripts/std/back_to_ground")

local turn_rate = math.rad(720) -- radians per second

return {
    on_scene_enter = function(self, spawn)
        self.entity:set_position(spawn:get_world_position())
    end,

    on_update = function(self, dt)
        back_to_ground(self, dt, self.props.lowest)

        -- "Forward" is where the camera looks.
        local yaw = 0
        if self.props.camera then
            local _, camera_yaw = self.props.camera:get_rotation_euler()
            yaw = camera_yaw or 0
        end
        local x, forward = Input.axis("move_x"), Input.axis("move_y")
        local length = math.max(1, math.sqrt(x * x + forward * forward))
        local c, s = math.cos(yaw), math.sin(yaw)
        local dx = self.props.speed * (c * x - s * forward) / length
        local dz = self.props.speed * (-s * x - c * forward) / length
        self.entity:set_move_velocity(dx, dz)

        -- Models face +Z. Turn to where the player walks.
        if dx * dx + dz * dz > 0.01 then
            local _, current = self.entity:get_rotation_euler()
            local delta = (math.atan2(dx, dz) - current + math.pi) % (2 * math.pi) - math.pi
            local step = turn_rate * dt
            self.entity:set_rotation_euler(0, current + math.clamp(delta, -step, step), 0)
        end

        if Input.action_just_pressed("jump") and self.entity:is_grounded() then
            self.entity:jump(self.props.jump_speed)
        end
    end,
}
