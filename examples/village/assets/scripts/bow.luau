-- Shooting with a bow, for the player and the archer alike. The clip `draw`
-- bends the bow, the first moment of `shoot` keeps it bent, and the rest of it
-- lets the arrow go. The clip itself is the state: a slot keeps none, so a
-- loaded game starts with the bow lowered and the arrow in the quiver.
local combat = require("scripts/combat")
local aim = require("scripts/aim")

local full_draw = 0.8 -- seconds; the clip keeps the pose for a moment longer
local arrow = "arrow"

-- The properties of the bow in the hand, if there is one.
local function held(entity)
    local slot = entity:equipment().hand_right
    local item = slot and Items.get(slot.id)
    return if item and type(item.props.arrow_speed) == "number" then item.props else nil
end

-- From 0 to 1 while the bow is being drawn, otherwise nil.
local function strength(entity)
    local over = entity:overlay()
    if over and over.name == "draw" then
        return math.min(1, over.time / full_draw)
    end
    return if over and over.name == "shoot" and over.speed == 0 then 1 else nil
end

local function draw(entity)
    entity:play_overlay("draw", { bone = "spine", fade_in = 0.12, fade_out = 0.2 })
end

-- Call it in every frame until the shot.
local function hold(entity)
    if strength(entity) == 1 and combat.playing(entity, "draw") then
        entity:play_overlay("shoot", { bone = "spine", fade_in = 0.05, fade_out = 0.2, speed = 0 })
    end
end

-- The arrow on the string is a thing of its own. It is there only while the
-- bow is drawn; one left over from a slot disappears. Call it in every frame.
local function tend(self)
    local state = self.state
    local drawn = strength(self.entity) ~= nil
    if not drawn then
        if state.nocked and state.nocked:is_valid() then
            state.nocked:destroy()
        end
        state.nocked, self.nocked = nil, nil
    elseif not state.nocked then
        -- Until the next frame it is hidden in the body.
        state.nocked = Scene.spawn_prefab("prefabs/nocked_arrow.prefab.ron", self.entity:get_world_position())
    elseif not self.nocked and state.nocked:is_valid() then
        state.nocked:attach_to(self.entity, "right.hand")
        self.nocked = true
    end
end

-- Where the arrow leaves from.
local function from(self)
    return aim.held_at(self.entity, self.nocked and self.state.nocked)
end

-- Lets the arrow go along a direction.
local function shoot(self, dx, dy, dz, drawn, skill)
    local e = self.entity
    local bow = held(e)
    local x, y, z = from(self)
    local speed = bow.arrow_speed * (0.4 + 0.6 * drawn)
    local shot = Scene.spawn_prefab("prefabs/arrow.prefab.ron", x, y, z)
    shot:send("launch", {
        velocity = { dx * speed, dy * speed, dz * speed },
        damage = bow.shot * drawn * (0.5 + skill / 100),
    })
    e:play_overlay("shoot", { bone = "spine", fade_in = 0.05, fade_out = 0.2 })
    e:play_sound("audio/bow.wav", 0.8)
end

return {
    arrow = arrow,
    held = held,
    strength = strength,
    draw = draw,
    hold = hold,
    tend = tend,
    from = from,
    shoot = shoot,
}
