-- Optional look over the camera's authored values. Game.state makes F6
-- apply on both sides of the mill door; the authored sections stay in the
-- camera's state so a disabled look can be restored even from a slot.
local function ramp(x, low, high)
    local t = math.clamp((x - low) / (high - low), 0, 1)
    return t * t * (3 - 2 * t)
end

local function update(self)
    local camera = self.entity
    local authored = self.state.authored_post
    if not authored then
        authored = camera:post_process()
        if not authored then
            return
        end
        self.state.authored_post = authored
    end

    if Input.action_just_pressed("compare_look") then
        Game.state.village_base_look = not Game.state.village_base_look
        Log.info(if Game.state.village_base_look then "Alderbrook look: baseline" else "Alderbrook look: stylized")
    end
    if Game.state.village_base_look then
        if not self.state.showing_base then
            camera:set_post_process(nil)
            self.state.showing_base = true
        end
        return
    end

    if self.state.showing_base then
        camera:set_post_process(authored)
        self.state.showing_base = false
        self.state.minute = nil
    end
    -- Only the street has an outdoor atmosphere profile. The mill keeps
    -- its lamp-lit authored grade at every time, including after F6 or load.
    local fog = authored.fog
    if not fog then
        -- An older slot can contain an interior grade already patched for night.
        if self.state.minute ~= nil then
            camera:set_post_process(authored)
            self.state.minute = nil
        end
        return
    end

    local minute = State.get("time.hour") * 60 + State.get("time.minute")
    if self.state.minute == minute then
        return
    end
    self.state.minute = minute

    local hours = minute / 60
    local night = math.max(ramp(hours, 19, 22), 1 - ramp(hours, 5, 8))
    local sunset = ramp(hours, 14, 18) * (1 - night)
    local patch = {
        grading = {
            temperature = authored.grading.temperature + 0.18 * sunset - 0.33 * night,
            saturation = authored.grading.saturation - 0.12 * night,
        },
    }
    -- Fog is exposed HDR; dim its color with the night, or dense fog
    -- would brighten the horizon again after the sky darkens.
    local color = fog.color
    local light = 1 - 0.85 * night
    patch.fog = {
        density = fog.density * (1 + 1.15 * night),
        color = {color[1] * light, color[2] * light, color[3] * light},
    }
    camera:set_post_process(patch)
end

return { update = update }
