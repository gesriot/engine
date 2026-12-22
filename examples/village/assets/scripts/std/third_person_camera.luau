-- Attach to a root camera. The authored orientation is its initial heading;
-- min_pitch/max_pitch are in degrees, the look axes are in radians and
-- distance limits and the zoom axis are in meters.
local style = require("scripts/village_look")

local camera_radius = 0.22
local wall_clearance = 0.06
local return_rate = 12.0

return {
    on_late_update = function(self, dt)
        style.update(self)
        local target = self.props.target
        if not target then
            return
        end
        local x, y, z = target:get_render_position()
        if x == nil then
            return
        end

        local pitch = self.state.pitch
        local yaw = self.state.yaw
        if pitch == nil or yaw == nil then
            pitch, yaw = self.entity:get_rotation_euler()
            if pitch == nil then
                return
            end
        end
        local min_pitch = math.rad(math.clamp(self.props.min_pitch, -89, 89))
        local max_pitch = math.rad(math.clamp(self.props.max_pitch, -89, 89))
        pitch = math.clamp(pitch - Input.axis("look_y") * self.props.sensitivity,
            math.min(min_pitch, max_pitch), math.max(min_pitch, max_pitch))
        yaw = (yaw - Input.axis("look_x") * self.props.sensitivity + math.pi) % (2 * math.pi) - math.pi
        self.state.pitch, self.state.yaw = pitch, yaw

        -- Y-up; the camera's local forward is -Z. Sweep from the visible
        -- target toward the desired camera center. Only the scenery is in
        -- the way: a character behind the target must not move the camera.
        local cos_pitch = math.cos(pitch)
        local bx = math.sin(yaw) * cos_pitch
        local by = -math.sin(pitch)
        local bz = math.cos(yaw) * cos_pitch
        local shoulder = y + self.props.height
        local min_distance = math.max(0.1, math.min(self.props.min_distance, self.props.max_distance))
        local max_distance = math.max(min_distance, self.props.min_distance, self.props.max_distance)
        local zoom = Input.axis("zoom")
        local wanted = math.clamp(self.props.distance + (self.state.zoom_offset or 0) - zoom,
            min_distance, max_distance)
        if zoom ~= 0 then
            -- Persist the wheel offset, not the authored distance. Wall
            -- clipping still affects only the actual arm length below.
            self.state.zoom_offset = wanted - self.props.distance
        end
        local hit = Scene.sphere_cast(x, shoulder, z, bx, by, bz, camera_radius, wanted,
            { exclude = target, characters = false })
        local limit = if hit then math.max(0, hit.distance - wall_clearance) else wanted

        -- Clamp immediately when occluded; easing is only for the outward
        -- return, so even a fast orbit cannot leave the camera behind a wall.
        local arm = self.state.arm or wanted
        arm = if arm > limit then limit else limit + (arm - limit) * math.exp(-return_rate * dt)
        self.state.arm = arm
        self.entity:set_position(x + bx * arm, shoulder + by * arm, z + bz * arm)
        self.entity:set_rotation_euler(pitch, yaw, 0)
    end,
}
