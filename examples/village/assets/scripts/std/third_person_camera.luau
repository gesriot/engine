-- Attach to a root camera. The authored orientation is its initial heading;
-- min_pitch/max_pitch are in degrees, the look axes are in radians and
-- distance limits and the zoom axis are in meters.
--
-- Another script aims with camera:send("aim", true) and stops with false: the
-- camera comes closer and looks over the right shoulder of its target, so that
-- the target does not cover the middle of the screen.
local style = require("scripts/village_look")

local camera_radius = 0.22
local wall_clearance = 0.06
local return_rate = 12.0
local aim_rate = 10.0

-- How far a sphere gets from a point in a direction. Only the scenery is in
-- the way: a character behind the target must not move the camera.
local function reach(target, x, y, z, dx, dy, dz, distance)
    local hit = Scene.sphere_cast(x, y, z, dx, dy, dz, camera_radius, distance,
        { exclude = target, characters = false })
    return if hit then math.max(0, hit.distance - wall_clearance) else distance
end

-- Clamp immediately when occluded; easing is only for the outward return, so
-- even a fast orbit cannot leave the camera behind a wall.
local function ease(length, limit, dt)
    return if length > limit then limit else limit + (length - limit) * math.exp(-return_rate * dt)
end

return {
    on_message = function(self, name, data)
        if name == "aim" then
            self.state.aiming = data == true
        end
    end,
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
        -- target toward the desired camera center.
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

        local goal = if self.state.aiming then 1 else 0
        local aim = self.state.aim or 0
        aim = goal + (aim - goal) * math.exp(-aim_rate * dt)
        aim = if math.abs(aim - goal) < 0.001 then goal else aim
        self.state.aim = aim
        if aim > 0 then
            -- To the side first, then back from there: both ways may be short.
            local rx, rz = math.cos(yaw), -math.sin(yaw)
            local room = reach(target, x, shoulder, z, rx, 0, rz, self.props.aim_side)
            room = ease(self.state.room or room, room, dt)
            self.state.room = room
            local side = math.min(room, self.props.aim_side * aim)
            x, z = x + rx * side, z + rz * side
            wanted += (math.min(wanted, self.props.aim_distance) - wanted) * aim
        else
            self.state.room = nil
        end

        local limit = reach(target, x, shoulder, z, bx, by, bz, wanted)
        local arm = ease(self.state.arm or wanted, limit, dt)
        self.state.arm = arm
        self.entity:set_position(x + bx * arm, shoulder + by * arm, z + bz * arm)
        self.entity:set_rotation_euler(pitch, yaw, 0)
    end,
}
