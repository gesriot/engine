-- Brings a character that fell off the map back to where it stood a moment
-- ago. Call it from on_update; no ground of the scene is as low as `depth`.
local interval = 1 -- seconds between the remembered places

return function(self, dt, depth)
    local e, state = self.entity, self.state
    local x, y, z = e:get_world_position()
    if y < depth then
        local back = state.stood_before
        if back then
            e:set_position(back[1], back[2], back[3])
        else
            -- A slot that was saved during the fall remembers no ground.
            local arrival = Scene.find_by_name("Arrival")
            if arrival then
                e:set_position(arrival:get_world_position())
            end
        end
    elseif e:is_grounded() then
        state.stood_for = (state.stood_for or interval) + dt
        if state.stood_for >= interval then
            -- Not the last place: that one is at the very edge.
            state.stood_before = state.stood or { x, y, z }
            state.stood = { x, y, z }
            state.stood_for = 0
        end
    end
end
