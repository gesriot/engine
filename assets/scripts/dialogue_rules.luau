-- This project's mechanics are deliberately deterministic.
return {
    check = function(name, difficulty, _speaker)
        if name == "eloquence" then
            return State.get("player.eloquence") >= difficulty
        end
        error("Unknown demo dialogue check: " .. name)
    end,
}
