-- Click the Play viewport for WASD / Space. E interacts near a door or the item;
-- F5 saves the quick slot and F9 loads it. Messages go to the developer log.
local controller = require("scripts/player")
local pickup_fact = "house.item_taken"
local interaction_radius = 1.55
local reported = false

local function report_state()
    reported = true
    local inventory = Game.state.inventory or {}
    Log.info("Game.state.inventory = [" .. table.concat(inventory, ", ") .. "]")
    Log.info("State.house.item_taken = " .. tostring(State.get(pickup_fact)))
end

local function nearby(player, target_name)
    local target = Scene.find_by_name(target_name)
    if not target then
        return nil
    end
    local x, y, z = player:get_world_position()
    local tx, ty, tz = target:get_world_position()
    if x ~= nil and tx ~= nil then
        local dx, dy, dz = x - tx, y - ty, z - tz
        if dx * dx + dy * dy + dz * dz <= interaction_radius * interaction_radius then
            return target
        end
    end
    return nil
end

local function interact(player)
    local item = nearby(player, "House item")
    if item then
        Game.state.inventory = Game.state.inventory or {}
        table.insert(Game.state.inventory, "brass_token")
        State.set(pickup_fact, true)
        item:destroy()
        Log.info("Picked up the brass token")
        report_state()
    elseif nearby(player, "Street door") then
        Log.info("Transition requested: street → house")
        Game.change_scene("scenes/save_demo_house.ron", "Arrival")
    elseif nearby(player, "House door") then
        Log.info("Transition requested: house → street")
        Game.change_scene("scenes/save_demo.ron", "Arrival")
    end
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
            Game.save("quick", "Quick save")
        elseif Input.is_key_just_pressed("F9") then
            Log.info("Loading slot quick")
            Game.load("quick")
        elseif Input.is_key_just_pressed("E") then
            interact(self.entity)
        end
    end,
    on_scene_enter = function(self, spawn)
        local x, y, z = spawn:get_world_position()
        self.entity:set_position(x, y, z)
        self.entity:set_linear_velocity(0, 0, 0)
        Log.info("Entered the destination at Arrival")
        report_state()
    end,
}
