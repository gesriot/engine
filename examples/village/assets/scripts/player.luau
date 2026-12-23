local movement = require("scripts/movement")
local combat = require("scripts/combat")
local back_to_ground = require("scripts/std/back_to_ground")

local lowest = -20 -- meters; the bed of the brook is above -1
local skill = 50 -- of 100; it changes the damage, not the chance to hit
local guarding_pace = 0.45 -- of the walking speed

-- Both scenes have a Player of their own, so the health lives in Game.state.
local function health()
    return Game.state.player_health or combat.player_health
end

-- A click in a menu, a conversation or the inventory is not a blow.
local function free()
    return not Game.state.village_menu_open and Dialogue.current() == nil
end

local function fight(self)
    local e = self.entity
    if combat.playing(e, "attack") then
        return
    end
    if free() and Input.action_just_pressed("attack") then
        combat.swing(e)
    elseif free() and Input.action_pressed("block") then
        if not combat.playing(e, "block") and not combat.playing(e, "hurt") then
            combat.guard(e)
        end
    elseif combat.playing(e, "block") then
        e:stop_overlay()
    end
end

return {
    on_update = function(self, dt)
        back_to_ground(self, dt, lowest)
        if health() <= 0 then
            self.entity:set_move_velocity(0, 0)
            return
        end
        -- Slots from before the character model have nobody to swing.
        if self.entity:animation() then
            fight(self)
        end
        local guarding = combat.playing(self.entity, "block")
        -- A fighter looks where the camera does, not where the feet go.
        local aims = guarding or combat.playing(self.entity, "attack")
        movement.on_update(self, dt, if guarding then guarding_pace else 1, aims)
    end,
    on_late_update = function(self, dt)
        if health() > 0 then
            movement.on_late_update(self, dt)
        end
    end,
    on_animation_event = function(self, clip, marker)
        combat.sound(self.entity, clip, marker)
        if clip == "attack" and marker == "hit" then
            combat.strike(self.entity, skill)
        end
    end,
    on_message = function(self, name, data, sender)
        local left = health()
        if name ~= "blow" or left <= 0 then
            return
        end
        left = math.max(0, left - combat.take(self.entity, data, sender))
        Game.state.player_health = left
        if left == 0 then
            combat.fall(self.entity)
        end
    end,
    on_scene_enter = function(self, spawn)
        self.entity:set_position(spawn:get_world_position())
        self.entity:set_move_velocity(0, 0)
        self.state.last_x, self.state.last_z, self.state.walk_speed = nil, nil, nil
    end,
}
