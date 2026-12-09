-- Click Viewport in Play to route WASD and Space to this controller.
local movement_acceleration = 28.0
local jump_impulse = 6.0
local foot_offset = 0.82
local ground_probe = 0.16

return {
    on_update = function(self, dt)
        local x = (Input.is_key_down("D") and 1 or 0) - (Input.is_key_down("A") and 1 or 0)
        local z = (Input.is_key_down("S") and 1 or 0) - (Input.is_key_down("W") and 1 or 0)
        local length = math.sqrt(x * x + z * z)
        if length > 0 then
            local amount = movement_acceleration * dt / length
            self.entity:apply_impulse(x * amount, 0, z * amount)
        end

        if Input.is_key_just_pressed("Space") then
            local px, py, pz = self.entity:get_world_position()
            if px ~= nil then
                local ground = Scene.raycast(px, py - foot_offset, pz, 0, -1, 0, ground_probe)
                if ground then
                    self.entity:apply_impulse(0, jump_impulse, 0)
                end
            end
        end
    end,
}
