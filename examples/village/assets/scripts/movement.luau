-- Semantic bindings live in project.ron. Click Viewport to capture them in Play.
local speed = 4.0 -- m/s
local jump_speed = 5.5 -- m/s
local walking_reference = 2.4 -- m/s at the authored walk rate
local fade = 0.18
local turn_rate = math.rad(780) -- radians per second

return {
    -- `pace` scales the speed; `aims` turns the body to where the camera looks
    -- instead of where it walks.
    on_update = function(self, dt, pace, aims)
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
        local dx = speed * pace * (c * x - s * forward) / length
        local dz = speed * pace * (-s * x - c * forward) / length
        self.entity:set_move_velocity(dx, dz)
        if (aims or dx * dx + dz * dz > 0.01) and self.entity:animation() then
            local _, current = self.entity:get_rotation_euler()
            -- The model faces +Z, the camera looks along its -Z.
            local wanted = if aims then yaw + math.pi else math.atan2(dx, dz)
            local delta = (wanted - current + math.pi) % (2 * math.pi) - math.pi
            local step = turn_rate * dt
            if math.abs(delta) > 0.0001 then
                self.entity:set_rotation_euler(0, current + math.clamp(delta, -step, step), 0)
            end
        end
        if Input.action_just_pressed("jump") and self.entity:is_grounded() then
            self.entity:jump(jump_speed)
        end
    end,
    on_late_update = function(self, dt)
        local e = self.entity
        local pose = e:animation()
        -- Legacy saves carry the previous scene snapshots without an Animator.
        if not pose then
            return
        end
        local x, _, z = e:get_render_position()
        local actual = 0
        if self.state.last_x and dt > 0 then
            local dx, dz = x - self.state.last_x, z - self.state.last_z
            local distance = math.sqrt(dx * dx + dz * dz)
            -- Ignore teleports. A character moving in this example covers at
            -- most speed * dt plus one fixed step of interpolation jitter.
            if distance <= speed * (dt + 1 / 60) then
                actual = distance / dt
            end
        end
        self.state.last_x, self.state.last_z = x, z
        local filtered = actual + ((self.state.walk_speed or 0) - actual) * math.exp(-17 * dt)
        self.state.walk_speed = filtered
        local cutoff = if pose.name == "walk" then 0.13 else 0.25
        local clip = if filtered > cutoff then "walk" else "idle"
        local rate = if clip == "walk" then math.clamp(filtered / walking_reference, 0.3, 2.0) else 1
        if pose.name ~= clip then
            e:play_animation(clip, fade, rate, true)
        elseif math.abs(rate - pose.speed) > 0.01 then
            e:set_animation_speed(rate)
        end
    end,
}
