-- Someone who guards a spot and attacks the player: the bandit and the archer.
-- The engine knows the way around fences and over the bridge; whom to chase,
-- and for how long, is decided here. The state says what the foe is doing; the
-- position, the inventory and the switches of the components are saved with the
-- scene, so only the pose of the fallen has to be restored here.
local combat = require("scripts/combat")

local chase_speed = 3.1 -- m/s, slower than the player
local return_speed = 1.7 -- m/s
local walking_reference = 2.4 -- m/s at the authored walk rate
local turn_rate = math.rad(400) -- radians per second
local sight_cone = math.cos(math.rad(65)) -- half the field of view
local aim_cone = math.cos(math.rad(18)) -- half the sector for starting a blow
local rest_seconds = 1.1 -- between blows
local memory_seconds = 4 -- out of sight before giving up
local lost_seconds = 1.5 -- without a way before giving up
local stuck_seconds = 1.5
local pause_seconds = 2 -- after somebody stood in the way

local function stand(self)
    self.entity:set_move_velocity(0, 0)
    self.entity:play_animation("idle", 0.18, 1, true)
end

local function turn(self, dx, dz, dt)
    local _, yaw = self.entity:get_rotation_euler()
    local delta = (math.atan2(dx, dz) - yaw + math.pi) % (2 * math.pi) - math.pi
    local step = turn_rate * dt
    self.entity:set_rotation_euler(0, yaw + math.clamp(delta, -step, step), 0)
end

-- One frame of the way to a point. Returns the rest of it in meters, or nil if
-- there is no way.
local function walk(self, x, y, z, speed, dt)
    local e = self.entity
    local dx, dz, left = e:route_to(x, y, z)
    if not left or left == 0 then
        stand(self)
        return left
    end
    turn(self, dx, dz, dt)
    speed = math.min(speed, left / dt)
    e:set_move_velocity(dx * speed, dz * speed)
    e:play_animation("walk", 0.18, speed / walking_reference, true)
    return left
end

-- Whether walking has led nowhere for a while: somebody is in the way.
local function stuck(self, dt)
    local state = self.state
    local x, _, z = self.entity:get_world_position()
    local from = state.from
    if not from or (x - from.x) ^ 2 + (z - from.z) ^ 2 > 0.09 then
        state.from, state.walked = { x = x, z = z }, 0
    end
    state.walked += dt
    return state.walked > stuck_seconds
end

local function set_mode(self, mode)
    local state = self.state
    state.mode, state.from, state.unseen, state.lost, state.close = mode, nil, nil, nil, nil
end

local function sees(self, player)
    local _, _, distance = combat.toward(self.entity, player)
    return distance <= self.props.sight
        and combat.faces(self.entity, player, sight_cone)
        and combat.clear(self.entity, player)
end

-- Two steps away or nearer.
local function at_hand(self, player)
    local _, _, distance = combat.toward(self.entity, player)
    return distance <= 2 * combat.weapon(self.entity).reach
end

-- The way may be long, but not for a guard.
local function near(self, left)
    return left ~= nil and left <= 2.25 * self.props.sight
end

local function reachable(self, player)
    local _, _, left = self.entity:route_to(player:get_world_position())
    return near(self, left)
end

-- Whether the player is too far away, or was out of sight for too long.
local function gives_up(self, player, home_distance, dt)
    local state = self.state
    local _, _, distance = combat.toward(self.entity, player)
    state.unseen = if combat.clear(self.entity, player) then 0 else (state.unseen or 0) + dt
    if distance > 1.5 * self.props.sight or state.unseen > memory_seconds
        or home_distance > self.props.leash and not at_hand(self, player) then
        set_mode(self, "return")
        return true
    end
    return false
end

local function chase(self, player, home_distance, dt)
    local e, state = self.entity, self.state
    if combat.playing(e, "attack") then
        -- The blow goes where it was aimed; a quick step aside avoids it.
        stand(self)
        return
    end
    local dx, dz, distance = combat.toward(e, player)
    local reach = combat.weapon(e).reach
    if gives_up(self, player, home_distance, dt) then
        return
    end

    -- A target's surface is nearer than its center; stop well within reach.
    state.close = state.unseen == 0 and distance <= (if state.close then reach + 0.2 else reach)
    if state.close then
        state.from, state.lost = nil, nil
        stand(self)
        turn(self, dx, dz, dt)
        if state.rest <= 0 and combat.faces(e, player, aim_cone) then
            combat.swing(e, self.props.pace)
            state.rest = rest_seconds
        end
        return
    end

    local x, y, z = player:get_world_position()
    if near(self, walk(self, x, y, z, chase_speed, dt)) then
        state.lost = nil
        if stuck(self, dt) then
            set_mode(self, "return")
            state.pause = pause_seconds
        end
        return
    end
    -- On a roof or in the brook. Look at the player and wait a little.
    state.from = nil
    stand(self)
    turn(self, dx, dz, dt)
    state.lost = (state.lost or 0) + dt
    if state.lost > lost_seconds then
        set_mode(self, "return")
    end
end

-- The hooks of a foe. `fight(self, player, home_distance, dt)` is one frame of
-- the mode "chase". `reaches` tells whether to attack a player in sight.
local function hooks(fight, reaches)
    return {
        on_start = function(self)
            local x, y, z = self.entity:get_world_position()
            local _, yaw = self.entity:get_rotation_euler()
            self.state.home = { x = x, y = y, z = z, yaw = yaw }
            self.state.health = self.props.health
            self.state.rest = 0
            set_mode(self, "guard")
        end,
        on_update = function(self, dt)
            local e, state = self.entity, self.state
            if state.health <= 0 then
                -- A slot and a scene keep no clip time: lie down at once instead
                -- of falling again.
                if e:animation().name ~= "death" then
                    e:play_animation("death", 0, 1, false)
                    e:set_animation_time(60)
                end
                return
            end

            if not combat.playing(e, "attack") then
                state.rest = math.max(0, state.rest - dt)
            end
            state.pause = math.max(0, (state.pause or 0) - dt)
            local player = Scene.find_by_name("Player")
            local alive = player and (Game.state.player_health or combat.player_health) > 0
            local x, y, z = e:get_world_position()
            local home = state.home
            local hx, hz = home.x - x, home.z - z
            local home_distance = math.sqrt(hx * hx + hz * hz)

            if state.mode == "chase" then
                if alive then
                    fight(self, player, home_distance, dt)
                else
                    set_mode(self, "return")
                end
                return
            end
            -- Far from home only a player who stands in the way is attacked.
            if alive and state.pause == 0 and sees(self, player)
                and (home_distance < 0.5 * self.props.leash or at_hand(self, player)) then
                if reaches(self, player) then
                    set_mode(self, "chase")
                    return
                end
            end
            if state.mode == "return" then
                local left = walk(self, home.x, home.y or y, home.z, return_speed, dt)
                if not left or left == 0 or stuck(self, dt) then
                    set_mode(self, "guard")
                    state.pause = if left == 0 then 0 else pause_seconds
                end
                return
            end
            stand(self)
            turn(self, math.sin(home.yaw), math.cos(home.yaw), dt)
            if home_distance > 0.5 and state.pause == 0 then
                set_mode(self, "return")
            end
        end,
        on_animation_event = function(self, clip, marker)
            combat.sound(self.entity, clip, marker)
            local alive = (Game.state.player_health or combat.player_health) > 0
            if clip == "attack" and marker == "hit" and alive then
                combat.strike(self.entity, self.props.skill)
            end
        end,
        on_message = function(self, name, data, sender)
            local e, state = self.entity, self.state
            if name ~= "blow" or state.health <= 0 then
                return
            end
            state.health = math.max(0, state.health - combat.take(e, data, sender))
            Game.state.foe = {
                name = self.props.name,
                health = state.health / self.props.health,
                seconds = 6,
            }
            if state.health > 0 then
                if state.mode ~= "chase" then
                    set_mode(self, "chase")
                end
                return
            end
            combat.fall(e)
            e:set_character_enabled(false)
            e:set_interactable(true)
        end,
        on_interact = function(self, _actor)
            -- What was in the hand is found with the rest.
            self.entity:unequip("hand_right", self.entity:inventory())
            Game.state.village_chest_open = self.entity
            Game.state.village_inventory_open = true
            Game.set_ui_mode("menu")
        end,
    }
end

return {
    stand = stand,
    turn = turn,
    walk = walk,
    set_mode = set_mode,
    chase = chase,
    chase_speed = chase_speed,
    hooks = hooks,
    gives_up = gives_up,
    reachable = reachable,
}
