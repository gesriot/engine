-- Keep the authored camera orientation while following the player's visible pose.
local offset_x, offset_y, offset_z = 4.4, 5.4, 6.8

return {
    on_late_update = function(self, _dt)
        local player = self.state.player
        if not player or not player:is_valid() then
            player = Scene.find_by_name("Player")
            self.state.player = player
        end
        if player then
            local x, y, z = player:get_render_position()
            if x ~= nil then
                self.entity:set_position(x + offset_x, y + offset_y, z + offset_z)
            end
        end
    end,
}
