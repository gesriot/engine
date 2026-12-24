-- Keeps away from the player and shoots at the place where the player is at
-- that moment, so a step aside saves. Without arrows, or with the player next
-- to him, he fights like the other foes, with whatever is in his hand.
local foe = require("scripts/foe")
local combat = require("scripts/combat")
local bow = require("scripts/bow")

local near, far = 5, 14 -- meters; he goes back or comes closer outside of them
local arm = 2 -- meters; no time for a bow
local aim_seconds = 1.25 -- from the first pull to the shot
local rest_seconds = 1.3 -- between shots
local aim_cone = math.cos(math.rad(8))
local fall = 4.5 -- m/s², the gravity of an arrow

local function shoot(self, player)
    local e = self.entity
    local arrows = e:inventory()
    if arrows:remove(bow.arrow, 1) == 0 then
        return
    end
    local x, y, z = bow.from(self)
    local tx, ty, tz = player:get_world_position()
    local dx, dy, dz = tx - x, ty - y, tz - z
    local time = math.sqrt(dx * dx + dy * dy + dz * dz) / bow.held(e).arrow_speed
    dy += 0.5 * fall * time * time
    local length = math.sqrt(dx * dx + dy * dy + dz * dz)
    bow.shoot(self, dx / length, dy / length, dz / length, 1, self.props.skill)
end

local function fight(self, player, home_distance, dt)
    local e, state = self.entity, self.state
    local dx, dz, distance = combat.toward(e, player)
    local drawn = bow.strength(e)
    if combat.playing(e, "attack") or distance < arm or not combat.clear(e, player)
        or not bow.held(e) or e:inventory():count(bow.arrow) == 0 then
        if drawn then
            e:stop_overlay()
        end
        foe.chase(self, player, home_distance, dt)
        return
    end
    if foe.gives_up(self, player, home_distance, dt) then
        if drawn then
            e:stop_overlay()
        end
        return
    end

    if drawn or combat.playing(e, "shoot") then
        foe.stand(self)
        foe.turn(self, dx, dz, dt)
        if drawn then
            bow.hold(e)
            state.aimed = (state.aimed or 0) + dt
            if state.aimed >= aim_seconds and drawn == 1 and combat.faces(e, player, aim_cone) then
                shoot(self, player)
                state.rest = rest_seconds
            end
        end
        return
    end

    -- Back to a good distance, but not too far from home.
    state.backs = distance < (if state.backs then near + 2 else near) and home_distance < 0.7 * self.props.leash
    local x, y, z = e:get_world_position()
    if state.backs then
        local step = 2 / math.max(distance, 0.1)
        if foe.walk(self, x - dx * step, y, z - dz * step, foe.chase_speed, dt) then
            return
        end
    elseif distance > far then
        local px, py, pz = player:get_world_position()
        if foe.walk(self, px, py, pz, foe.chase_speed, dt) then
            return
        end
    end
    foe.stand(self)
    foe.turn(self, dx, dz, dt)
    if state.rest <= 0 and combat.faces(e, player, aim_cone) then
        bow.draw(e)
        state.aimed = 0
    end
end

-- An arrow needs no way to the player.
local hooks = foe.hooks(fight, function()
    return true
end)
local update = hooks.on_update
hooks.on_update = function(self, dt)
    update(self, dt)
    if self.state.mode ~= "chase" and bow.strength(self.entity) then
        self.entity:stop_overlay()
    end
    bow.tend(self)
end
return hooks
