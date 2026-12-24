-- The rules of melee in Alderbrook, shared by the player and the bandit. The
-- engine only names the moment of a blow, finds who is near and carries the
-- message; health and damage exist here and in the scripts that use this.
local fist = { damage = 5, reach = 0.95, speed = 1.15, block = 0.25 }
local player_health = 100

local branch = "spine" -- the legs keep walking under a blow
local blow_cone = math.cos(math.rad(60)) -- half the sector a blow covers
local guard_cone = math.cos(math.rad(75)) -- half the sector a block covers
local uninterrupted = { attack = true, draw = true, shoot = true, cast = true }

-- What the hand holds, if it is a weapon. A lantern hits like a fist.
local function weapon(entity)
    local held = entity:equipment().hand_right
    local item = held and Items.get(held.id)
    if item and type(item.props.damage) == "number" then
        return item.props
    end
    return fist
end

-- Direction and horizontal distance from one entity to another.
local function toward(entity, other)
    local x, _, z = entity:get_world_position()
    local ox, _, oz = other:get_world_position()
    local dx, dz = ox - x, oz - z
    return dx, dz, math.sqrt(dx * dx + dz * dz)
end

local function faces(entity, other, cone)
    local dx, dz, distance = toward(entity, other)
    local _, yaw = entity:get_rotation_euler()
    return dx * math.sin(yaw) + dz * math.cos(yaw) >= cone * distance
end

-- Nothing solid stands between the centers of two entities.
local function clear(entity, other)
    local x, y, z = entity:get_world_position()
    local ox, oy, oz = other:get_world_position()
    local dx, dy, dz = ox - x, oy - y, oz - z
    local distance = math.sqrt(dx * dx + dy * dy + dz * dz)
    if distance < 0.01 then
        return true
    end
    local hit = Scene.raycast(x, y, z, dx, dy, dz, distance, entity)
    return hit == nil or hit.entity == other
end

local function playing(entity, clip)
    local over = entity:overlay()
    return over ~= nil and over.name == clip
end

local function swing(entity, pace)
    entity:play_overlay("attack", {
        bone = branch,
        fade_in = 0.07,
        fade_out = 0.18,
        speed = weapon(entity).speed * (pace or 1),
    })
end

local function guard(entity)
    entity:play_overlay("block", { bone = branch, fade_in = 0.1, fade_out = 0.15, loop = true })
end

-- Call it at the "hit" marker of the clip: one blow, each target once.
local function strike(entity, skill)
    local held = weapon(entity)
    local x, y, z = entity:get_world_position()
    for _, near in ipairs(Scene.overlap_sphere(x, y, z, held.reach, entity)) do
        if faces(entity, near.entity, blow_cone) and clear(entity, near.entity) then
            near.entity:send("blow", { damage = held.damage * (0.5 + skill / 100) })
        end
    end
end

-- What is left of a blow for the one who took it, with its sound and flinch.
-- `shooter` is there when the blow came from afar.
local function take(entity, blow, attacker)
    local damage = blow.damage
    attacker = blow.shooter or attacker
    if playing(entity, "block") and not blow.unblockable
        and attacker and attacker:is_valid() and faces(entity, attacker, guard_cone) then
        entity:play_sound("audio/block.wav", 0.8)
        return damage * (1 - weapon(entity).block)
    end
    entity:play_sound("audio/hit.wav", 0.9)
    -- A blow already on its way and an aim are not interrupted, or whoever is
    -- faster would never let the other one strike.
    local over = entity:overlay()
    if not over or not uninterrupted[over.name] then
        entity:play_overlay("hurt", { bone = branch, fade_in = 0.03, fade_out = 0.12 })
    end
    return damage
end

local function fall(entity)
    entity:stop_overlay(0.1)
    entity:set_move_velocity(0, 0)
    entity:play_animation("death", 0.08, 1, false)
end

-- The sounds of the clips themselves.
local function sound(entity, clip, marker)
    if clip == "attack" and marker == "swing" then
        entity:play_sound("audio/swing.wav", 0.55)
    elseif clip == "death" and marker == "fall" then
        entity:play_sound("audio/fall.wav", 0.8)
    end
end

return {
    player_health = player_health,
    weapon = weapon,
    toward = toward,
    faces = faces,
    clear = clear,
    playing = playing,
    swing = swing,
    guard = guard,
    strike = strike,
    take = take,
    fall = fall,
    sound = sound,
}
