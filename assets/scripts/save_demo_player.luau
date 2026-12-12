-- Click the Play viewport for WASD / Space. Look at a nearby door or token and press E;
-- F5 saves the quick slot and F9 loads it. Messages go to the developer log.
local controller = require("scripts/player")
local pickup_fact = "house.item_taken"
local reported = false

local function report_state()
    reported = true
    local inventory = Game.state.inventory or {}
    Log.info("Game.state.inventory = [" .. table.concat(inventory, ", ") .. "]")
    Log.info("State.house.item_taken = " .. tostring(State.get(pickup_fact)))
end

return {
    on_start = function()
        report_state()
    end,
    on_update = function(self, dt)
        -- A loaded slot resumes without on_start or on_scene_enter.
        if not reported then
            report_state()
        end
        controller.on_update(self, dt)
        if Input.is_key_just_pressed("F5") then
            Log.info("Saving slot quick")
            Game.save("quick", Loc.t("save-demo-quick-label"))
        elseif Input.is_key_just_pressed("F9") then
            Log.info("Loading slot quick")
            Game.load("quick")
        end
    end,
    on_scene_enter = function(self, spawn)
        local x, y, z = spawn:get_world_position()
        self.entity:set_position(x, y, z)
        self.entity:set_move_velocity(0, 0)
        Log.info("Entered the destination at Arrival")
        report_state()
    end,
}
