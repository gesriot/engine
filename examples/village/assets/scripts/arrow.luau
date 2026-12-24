-- An arrow. In flight it is a projectile; what it meets decides the rest: in a
-- body it is gone, in anything else it stays and can be picked up.
local projectile = require("scripts/std/projectile")

local function land(self, hit)
    if not hit then
        return
    end
    local e = self.entity
    e:play_sound("audio/arrow_hit.wav", 0.8)
    -- The fighters are animated themselves, a resident stands on the ground.
    if hit.entity:animation() or hit.entity:is_grounded() then
        hit.entity:send("blow", { damage = self.state.damage, shooter = hit.shooter })
        e:destroy()
        return
    end
    e:set_interactable(true)
    -- The player keeps count of the arrows that lie in the scene.
    local player = Scene.find_by_name("Player")
    if player then
        player:send("arrow", nil)
    end
end

return {
    on_message = function(self, name, data, sender)
        if name == "launch" then
            self.state.damage = data.damage
            land(self, projectile.launch(self, data.velocity, sender))
        end
    end,
    on_update = function(self, dt)
        land(self, projectile.fly(self, dt))
    end,
    on_interact = function(self, _actor)
        if Items.pick_up(self.entity, Inventory.game("player")) > 0 then
            Audio.play("audio/token.wav", "sfx")
        end
    end,
}
