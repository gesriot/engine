-- The spells of the player. The clip `cast` stands still at its first moment
-- while the player aims, and its marker "throw" is the moment that costs mana.
local combat = require("scripts/combat")
local aim = require("scripts/aim")

local most = 100
local regained = 4 -- per second
local fire = { cost = 25, damage = 30, radius = 1.5, speed = 17, sound = "audio/fire_throw.wav" }
local heal = { cost = 40, health = 35 } -- its glow has the sound

-- An older slot starts with all of it.
local function mana()
    return Game.state.player_mana or most
end

local function aiming(entity)
    local over = entity:overlay()
    return over ~= nil and over.name == "cast" and over.speed == 0
end

-- Tells the HUD when there is too little.
local function affords(spell)
    if mana() >= spell.cost then
        return true
    end
    Game.state.mana_short = 1.5 -- seconds
    return false
end

local function regain(dt)
    if mana() < most then
        Game.state.player_mana = math.min(most, mana() + regained * dt)
    end
end

-- With a speed of 0 the hand is only raised, until the cast at full speed.
local function cast(self, spell, speed)
    self.spell, self.thrown = spell, false
    self.entity:play_overlay("cast", { bone = "spine", fade_in = 0.14, fade_out = 0.2, speed = speed })
end

-- The flame in the hand, from the first moment of the aim to the throw.
local function tend(self)
    local e, state = self.entity, self.state
    local lit = self.spell == fire and combat.playing(e, "cast") and not self.thrown
    if not lit then
        if state.flame and state.flame:is_valid() then
            state.flame:destroy()
        end
        state.flame, self.flame = nil, nil
    elseif not state.flame then
        state.flame = Scene.spawn_prefab("prefabs/flame.prefab.ron", e:get_world_position())
    elseif not self.flame and state.flame:is_valid() then
        state.flame:attach_to(e, "left.hand")
        self.flame = true
    end
end

-- The throw itself. Returns false if there is no mana for it.
local function spend(self)
    local spell = self.spell
    if not affords(spell) then
        return false
    end
    Game.state.player_mana = mana() - spell.cost
    self.thrown = true
    if spell.sound then
        self.entity:play_sound(spell.sound, 0.8)
    end
    return true
end

-- Where the fire leaves from.
local function from(self)
    return aim.held_at(self.entity, self.flame and self.state.flame)
end

return {
    most = most,
    fire = fire,
    heal = heal,
    mana = mana,
    affords = affords,
    aiming = aiming,
    regain = regain,
    cast = cast,
    tend = tend,
    spend = spend,
    from = from,
}
