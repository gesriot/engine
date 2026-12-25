-- The engine calls these functions. Fill in what you need, delete the rest.
-- self.entity is this object, self.state is saved with the game, and
-- self.props comes from the .props.ron file beside the script.
return {
    on_start = function(self)
    end,

    -- Every frame; dt is in seconds.
    on_update = function(self, dt)
    end,

    -- Every step of the physics.
    -- on_fixed_update = function(self, dt) end,
    -- After everything has moved: a good place for a camera.
    -- on_late_update = function(self, dt) end,
    -- Draws the interface of the game.
    -- on_ui = function(self, ui) end,

    -- The player used this object; it needs an Interactable.
    -- on_interact = function(self, actor) end,
    -- on_collision_enter = function(self, other) end,
    -- on_collision_exit = function(self, other) end,
    -- Another script called entity:send(name, data).
    -- on_message = function(self, name, data, sender) end,

    -- The player came from another scene; spawn is the point of arrival.
    -- on_scene_enter = function(self, spawn) end,
    -- A dialogue reached event("name"); info has path, node and speaker.
    -- on_dialogue_event = function(self, name, info) end,
    -- A Resident came to a point of its schedule.
    -- on_arrive = function(self, point, activity) end,
    -- id is nil when the slot has become empty.
    -- on_equipment_changed = function(self, slot, id) end,
    -- A moment named in the .markers.ron file of the model.
    -- on_animation_event = function(self, clip, marker) end,
    -- This file was edited while the game runs.
    -- on_reload = function(self) end,
}
