-- Something thrown or shot: a stone, an arrow, a spell. It is the root of a
-- prefab, needs no Collider, and its model points along +Z. The one who
-- shoots puts it in the scene and sends it on its way:
--     local shot = Scene.spawn_prefab("prefabs/stone.prefab.ron", x, y, z)
--     shot:send("launch", { velocity = { vx, vy, vz } })
-- What it meets gets the message "hit" with the table that `fly` returns.
-- What a hit means is up to the script that gets it.
--
-- A script that does more, like an arrow that stays in a wall, calls `launch`
-- and `fly` itself. It needs the same three properties.
local step = 1 / 60 -- seconds of the flight checked as one straight line

-- The first thing solid on the way of the projectile between two points.
local function meet(self, x, y, z, tx, ty, tz)
    local dx, dy, dz = tx - x, ty - y, tz - z
    local length = math.sqrt(dx * dx + dy * dy + dz * dz)
    if length == 0 then
        return nil
    end
    return Scene.sphere_cast(x, y, z, dx, dy, dz, self.props.radius, length, self.state.flight.shooter)
end

-- Ends the flight. The projectile stays where it touched.
local function land(self, hit, vx, vy, vz)
    local flight = self.state.flight
    self.state.flight = nil
    self.entity:set_position(hit.position.x, hit.position.y, hit.position.z)
    return {
        entity = hit.entity,
        point = hit.position,
        normal = hit.normal,
        velocity = { vx, vy, vz },
        shooter = flight.shooter,
    }
end

-- From the current position. Returns a hit if something stands between the
-- shooter and that place: nothing can be shot from behind a wall.
local function launch(self, velocity, shooter)
    local vx, vy, vz = velocity[1], velocity[2], velocity[3]
    local x, y, z = self.entity:get_world_position()
    self.state.flight = { x = x, y = y, z = z, vx = vx, vy = vy, vz = vz, age = 0, shooter = shooter }
    if shooter and shooter:is_valid() then
        local sx, sy, sz = shooter:get_world_position()
        local hit = meet(self, sx, sy, sz, x, y, z)
        if hit then
            return land(self, hit, vx, vy, vz)
        end
    end
    return nil
end

-- One frame of the flight. Returns the hit that ended it, if any. After its
-- lifetime the projectile disappears.
local function fly(self, dt)
    local flight = self.state.flight
    if not flight then
        return nil
    end
    -- The way depends on the age alone, so the frame rate cannot bend it.
    local gravity, till = self.props.gravity, math.min(flight.age + dt, self.props.lifetime)
    local x, y, z = self.entity:get_world_position()
    while flight.age < till do
        local age = math.min(flight.age + step, till)
        local tx = flight.x + flight.vx * age
        local ty = flight.y + flight.vy * age - 0.5 * gravity * age * age
        local tz = flight.z + flight.vz * age
        local hit = meet(self, x, y, z, tx, ty, tz)
        if hit then
            return land(self, hit, flight.vx, flight.vy - gravity * age, flight.vz)
        end
        flight.age = age
        x, y, z = tx, ty, tz
    end
    if flight.age >= self.props.lifetime then
        self.entity:destroy()
        return nil
    end
    local vy = flight.vy - gravity * flight.age
    local flat = math.sqrt(flight.vx * flight.vx + flight.vz * flight.vz)
    self.entity:set_position(x, y, z)
    self.entity:set_rotation_euler(-math.atan2(vy, flat), math.atan2(flight.vx, flight.vz), 0)
    return nil
end

local function report(self, hit)
    if hit then
        hit.entity:send("hit", hit)
        self.entity:destroy()
    end
end

return {
    launch = launch,
    fly = fly,
    on_message = function(self, name, data, sender)
        if name == "launch" then
            report(self, launch(self, data.velocity, sender))
        end
    end,
    on_update = function(self, dt)
        report(self, fly(self, dt))
    end,
}
