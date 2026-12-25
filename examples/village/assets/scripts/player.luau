local movement = require("scripts/movement")
local combat = require("scripts/combat")
local bow = require("scripts/bow")
local magic = require("scripts/magic")
local aim = require("scripts/aim")
local back_to_ground = require("scripts/std/back_to_ground")

local lowest = -20 -- meters; the bed of the brook is above -1
local skill = 50 -- of 100; it changes the damage, not the chance to hit
local guarding_pace = 0.45 -- of the walking speed
local weakest = 0.35 -- of a full draw; less than that is not a shot
local most_arrows = 30 -- lying in one scene
local watch_seconds = 0.5 -- after a shot

-- Both scenes have a Player of their own, so the health lives in Game.state.
local function health()
    return Game.state.player_health or combat.player_health
end

-- A click in a menu, a conversation or the inventory is not a blow.
local function free()
    return not Game.state.village_menu_open and Dialogue.current() == nil
end

-- What to do with something that is aimed while a button is held: "go" on, let
-- it "loose", or "stop". A window that opens takes the button away without a
-- release, and then nothing is shot.
local function trigger(self, action)
    -- A quick press of the block may be over before this frame.
    if not free() or Input.action_pressed("block") or Input.action_just_pressed("block") then
        -- The same press must not raise the guard at once.
        self.cancelled = true
        return "stop"
    elseif Input.action_just_released(action) then
        return "loose"
    end
    return if Input.action_pressed(action) then "go" else "stop"
end

local function shoot(self, drawn)
    local x, y, z = bow.from(self)
    local dx, dy, dz = aim.direction(self.entity, self.state.move_camera, x, y, z)
    Inventory.game("player"):remove(bow.arrow, 1)
    bow.shoot(self, dx, dy, dz, drawn, skill)
end

local function fight(self)
    local e = self.entity
    self.cancelled = self.cancelled and Input.action_pressed("block")
    local drawn = bow.strength(e)
    if drawn then
        local next = trigger(self, "attack")
        if next == "go" then
            bow.hold(e)
        elseif next == "loose" and drawn >= weakest then
            shoot(self, drawn)
        else
            e:stop_overlay()
        end
        return
    elseif magic.aiming(e) then
        local next = trigger(self, "fire")
        if next == "loose" then
            magic.cast(self, magic.fire, 1)
        elseif next == "stop" then
            e:stop_overlay()
        end
        return
    elseif combat.playing(e, "attack") or combat.playing(e, "shoot") or combat.playing(e, "cast") then
        return
    end

    if free() and Input.action_just_pressed("attack") then
        if not bow.held(e) then
            combat.swing(e)
        elseif Inventory.game("player"):count(bow.arrow) > 0 then
            bow.draw(e)
        end
    elseif free() and Input.action_pressed("block") and not self.cancelled then
        if not combat.playing(e, "block") and not combat.playing(e, "hurt") then
            combat.guard(e)
        end
    elseif free() and Input.action_just_pressed("fire") then
        if magic.affords(magic.fire) then
            -- A quick tap is already over: the fire goes at once.
            magic.cast(self, magic.fire, if Input.action_pressed("fire") then 0 else 1)
        end
    elseif free() and Input.action_just_pressed("heal") then
        if health() < combat.player_health and magic.affords(magic.heal) then
            magic.cast(self, magic.heal, 1)
        end
    elseif combat.playing(e, "block") then
        e:stop_overlay()
    end
end

-- The moment of the throw: only now the spell costs mana.
local function throw(self)
    local e, spell = self.entity, self.spell
    if not spell or not magic.spend(self) then
        return
    end
    if spell == magic.heal then
        Game.state.player_health = math.min(combat.player_health, health() + spell.health)
        Scene.spawn_prefab("prefabs/heal_glow.prefab.ron", e:get_world_position())
        return
    end
    local x, y, z = magic.from(self)
    local dx, dy, dz = aim.direction(e, self.state.move_camera, x, y, z)
    Scene.spawn_prefab("prefabs/fire.prefab.ron", x, y, z):send("launch", {
        velocity = { dx * spell.speed, dy * spell.speed, dz * spell.speed },
        damage = spell.damage * (0.5 + skill / 100),
        radius = spell.radius,
    })
end

-- The camera looks over the shoulder while something is aimed, and a little
-- longer, to see where it goes. It is told again after a load and in a new
-- scene: nothing of this is in the state.
local function aims(self, dt)
    local e, camera = self.entity, self.state.move_camera
    local wanted = bow.strength(e) ~= nil or magic.aiming(e) or combat.playing(e, "shoot")
        or self.spell == magic.fire and combat.playing(e, "cast")
    self.watched = if wanted then 0 else (self.watched or watch_seconds) + dt
    local watching = self.watched < watch_seconds
    if camera and camera:is_valid() and self.watching ~= watching then
        camera:send("aim", watching)
        self.watching = watching
    end
    return wanted
end

-- An arrow came to rest in the scene.
local function add_arrow(self, arrow)
    local lying = {}
    for _, other in ipairs(self.state.arrows or {}) do
        if other:is_valid() then
            table.insert(lying, other)
        end
    end
    table.insert(lying, arrow)
    if #lying > most_arrows then
        table.remove(lying, 1):destroy()
    end
    self.state.arrows = lying
end

return {
    on_update = function(self, dt)
        back_to_ground(self, dt, lowest)
        if health() <= 0 then
            self.entity:set_move_velocity(0, 0)
            aims(self, dt)
            bow.tend(self)
            magic.tend(self)
            return
        end
        magic.regain(dt)
        -- Slots from before the character model have nobody to swing.
        if self.entity:animation() then
            fight(self)
            bow.tend(self)
            magic.tend(self)
        end
        local slow = aims(self, dt) or combat.playing(self.entity, "block")
        -- A fighter looks where the camera does, not where the feet go.
        local turned = slow or combat.playing(self.entity, "attack")
        movement.on_update(self, dt, if slow then guarding_pace else 1, turned)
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
        elseif clip == "cast" and marker == "throw" then
            throw(self)
        end
    end,
    on_message = function(self, name, data, sender)
        if name == "arrow" then
            add_arrow(self, sender)
            return
        end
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
