return {
    on_interact = function()
        if not State.get("house.eloquence_book_read") then
            State.set("house.eloquence_book_read", true)
            State.add("player.eloquence", 20)
            Log.info("Read the eloquence book; player.eloquence = " .. tostring(State.get("player.eloquence")))
        end
    end,
}
