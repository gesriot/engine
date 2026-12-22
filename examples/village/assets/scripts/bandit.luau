-- Guards a spot on the meadow. The state says what the bandit is doing; the
-- position, the inventory and the switches of the components are saved with
-- the scene, so only the pose of the fallen has to be restored here.
local combat = require("scripts/combat")

local chase_speed = 3.1 -- m/s, slower than the player
local return_speed = 1.7 -- m/s
local walking_reference = 2.4 -- m/s at the authored walk rate
local turn_rate = math.rad(400) -- radians per second
local sight_cone = math.cos(math.rad(65)) -- half the field of view
local aim_cone = math.cos(math.rad(18)) -- half the sector for starting a blow
local rest_seconds = 1.1 -- between blows
local memory_seconds = 4 -- out of sight before giving up
local stuck_seconds = 1.5
local ledge = 0.35 -- meters down that are not worth following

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

-- One frame of walking straight in a direction. False once it leads nowhere.
local function walk(self, dx, dz, speed, dt)
    local e, state = self.entity, self.state
    local x, y, z = e:get_world_position()
    local length = math.sqrt(dx * dx + dz * dz)
    dx, dz = dx / length, dz / length
    turn(self, dx, dz, dt)
    local ground = Terrain.height_at(x + dx * 0.7, z + dz * 0.7)
    if ground and ground > y - self.props.height / 2 - ledge then
        e:set_move_velocity(dx * speed, dz * speed)
        e:play_animation("walk", 0.18, speed / walking_reference, true)
    else
        stand(self)
    end

    state.walked = (state.walked or 0) + dt
    if state.walked == dt then
        state.from_x, state.from_z = x, z
    elseif state.walked >= stuck_seconds then
        local mx, mz = x - state.from_x, z - state.from_z
        state.walked = nil
        return mx * mx + mz * mz > 0.09
    end
    return true
end

local function set_mode(self, mode)
    self.state.mode, self.state.walked, self.state.unseen, self.state.close = mode, nil, nil, nil
end

local function sees(self, player)
    local _, _, distance = combat.toward(self.entity, player)
    return distance <= self.props.sight
        and combat.faces(self.entity, player, sight_cone)
        and combat.clear(self.entity, player)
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
    state.unseen = if combat.clear(e, player) then 0 else (state.unseen or 0) + dt
    if distance > 1.5 * self.props.sight or state.unseen > memory_seconds
        or home_distance > self.props.leash and distance > 2 * reach then
        set_mode(self, "return")
        return
    end

    -- A target's surface is nearer than its center; stop well within reach.
    state.close = distance <= (if state.close then reach + 0.2 else reach)
    if not state.close then
        if not walk(self, dx, dz, chase_speed, dt) then
            set_mode(self, "return")
        end
        return
    end
    state.walked = nil
    stand(self)
    turn(self, dx, dz, dt)
    if state.rest <= 0 and state.unseen == 0 and combat.faces(e, player, aim_cone) then
        combat.swing(e, self.props.pace)
        state.rest = rest_seconds
    end
end

return {
    on_start = function(self)
        local x, _, z = self.entity:get_world_position()
        local _, yaw = self.entity:get_rotation_euler()
        self.state.home = { x = x, z = z, yaw = yaw }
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
        local player = Scene.find_by_name("Player")
        local alive = player and (Game.state.player_health or combat.player_health) > 0
        local x, _, z = e:get_world_position()
        local hx, hz = state.home.x - x, state.home.z - z
        local home_distance = math.sqrt(hx * hx + hz * hz)

        if state.mode == "chase" then
            if alive then
                chase(self, player, home_distance, dt)
            else
                set_mode(self, "return")
            end
        elseif alive and home_distance < 0.5 * self.props.leash and sees(self, player) then
            set_mode(self, "chase")
        elseif state.mode == "return" then
            if home_distance < 0.25 or not walk(self, hx, hz, return_speed, dt) then
                set_mode(self, "guard")
            end
        else
            stand(self)
            turn(self, math.sin(state.home.yaw), math.cos(state.home.yaw), dt)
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
