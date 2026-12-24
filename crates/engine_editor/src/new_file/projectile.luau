-- Something that a script throws or shoots. Attach it to a root object, make
-- the object a prefab and remove it from the scene. A shooter then calls
--     local shot = Scene.spawn_prefab("prefabs/shot.prefab.ron", x, y, z)
--     shot:send("launch", { velocity = { 0, 2, -20 } })
-- and the script of the object that was hit gets
--     on_message(self, "hit", data, sender)
-- where data has entity, point, normal, velocity and shooter.
return require("scripts/std/projectile")
