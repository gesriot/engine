-- Where the player shoots: the point under the middle of the screen.
local far = 60 -- meters
local near = 0.3 -- meters

-- The way from a hand to that point. The camera is behind the hand, so what
-- stands between the two is not aimed at.
local function direction(entity, camera, x, y, z)
    local cx, cy, cz = camera:get_world_position()
    local pitch, yaw = camera:get_rotation_euler()
    local fx, fy, fz = -math.sin(yaw) * math.cos(pitch), math.sin(pitch), -math.cos(yaw) * math.cos(pitch)
    local ahead = math.max(0, (x - cx) * fx + (y - cy) * fy + (z - cz) * fz)
    cx, cy, cz = cx + fx * ahead, cy + fy * ahead, cz + fz * ahead
    local hit = Scene.raycast(cx, cy, cz, fx, fy, fz, far, entity)
    local distance = if hit then hit.distance else far
    -- Right in front of the hand the point says nothing about the way.
    if distance < near then
        return fx, fy, fz
    end
    local dx, dy, dz = cx + fx * distance - x, cy + fy * distance - y, cz + fz * distance - z
    local length = math.sqrt(dx * dx + dy * dy + dz * dz)
    return dx / length, dy / length, dz / length
end

-- Where something held in a hand is seen. Its own position stays where it was
-- spawned, only its picture follows the hand.
local function held_at(entity, held)
    if held and held:is_valid() then
        local x, y, z = held:get_render_position()
        if x then
            return x, y, z
        end
    end
    return entity:get_world_position()
end

return { direction = direction, held_at = held_at }
