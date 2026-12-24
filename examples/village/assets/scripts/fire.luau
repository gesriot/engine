-- A ball of fire. It bursts at the first thing it meets and burns everybody
-- near, the thrower too, unless something solid stands between.
local projectile = require("scripts/std/projectile")

local function open(x, y, z, other)
    local ox, oy, oz = other:get_world_position()
    local dx, dy, dz = ox - x, oy - y, oz - z
    local distance = math.sqrt(dx * dx + dy * dy + dz * dz)
    if distance < 0.01 then
        return true
    end
    local hit = Scene.raycast(x, y, z, dx, dy, dz, distance)
    return hit == nil or hit.entity == other
end

local function burst(self, hit)
    if not hit then
        return
    end
    -- A little away from the surface, or it would hide everybody.
    local x = hit.point.x + 0.1 * hit.normal.x
    local y = hit.point.y + 0.1 * hit.normal.y
    local z = hit.point.z + 0.1 * hit.normal.z
    for _, near in ipairs(Scene.overlap_sphere(x, y, z, self.state.radius)) do
        if open(x, y, z, near.entity) then
            near.entity:send("blow", { damage = self.state.damage, shooter = hit.shooter, unblockable = true })
        end
    end
    Scene.spawn_prefab("prefabs/fire_burst.prefab.ron", x, y, z)
    self.entity:destroy()
end

return {
    on_message = function(self, name, data, sender)
        if name == "launch" then
            self.state.damage, self.state.radius = data.damage, data.radius
            burst(self, projectile.launch(self, data.velocity, sender))
        end
    end,
    on_update = function(self, dt)
        burst(self, projectile.fly(self, dt))
    end,
}
