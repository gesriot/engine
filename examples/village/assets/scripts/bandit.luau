-- Comes up to the player and strikes. All of it is common to the foes.
local foe = require("scripts/foe")

return foe.hooks(foe.chase, foe.reachable)
