# engine

A 3D game engine project in Rust. See the [development plan](Plan.md).

## Переносимая сборка / Portable build

Собрать на целевой ОС из корня репозитория:

```sh
cargo run --locked -p xtask -- dist --out dist --zip
```

Перенеси **всю** папку `engine-<commit>-<target>` или распакуй архив на
другом компьютере. Клон, Rust и интернет для запуска не нужны. На Windows
открой `engine_editor.exe` или `engine_runtime.exe`; на macOS 14.2+
открой `EngineEditor.app` или `EngineRuntime.app`. Не отделяй их от
`projects/`: там лежат Engine Demo и Alderbrook. На macOS перенеси
папку на диск и открывай приложение из неё, а не из предпросмотра архива.

Без аргументов редактор показывает проекты пакета и недавние проекты.
В рантайме один найденный проект открывается сразу, из нескольких можно
выбрать. В редакторе **File → Open Project… / New Project… / Recent**
переключает проекты. В Linux нативный выбор папки использует `zenity`
или `kdialog`; без них на стартовом экране можно ввести путь. Можно передать `--project PATH` или перетащить папку
проекта либо `project.ron` на Windows-программу. В терминале
`engine_runtime --check` проверяет оба проекта пакета без окна даже из
другой рабочей директории. В интерактивном cmd можно дождаться
кода выхода через `start /wait "" engine_runtime.exe --check`.
На macOS для CLI запусти
`EngineRuntime.app/Contents/MacOS/engine_runtime --check`.

Готовую игру делает сам пакет: **File → Export Game…** в редакторе проверяет
проект и собирает папку для игрока. Rust и клон для этого не нужны.

Сохранённые в редакторе сцены и ассеты остаются в `projects/…`. Игровые
слоты и настройки используют [системные каталоги проекта](#open-or-create-a-project),
как и экспорт игры. `runtime.log` лежит в каталоге данных проекта,
`editor.log` и недавние проекты в общем каталоге настроек `Gesriot/Engine`
(Windows: `%APPDATA%`, macOS: `~/Library/Application Support/`, Linux:
`$XDG_CONFIG_HOME` или `~/.config/`). Предыдущие логи имеют суффикс `.prev.log`.

Пакет не подписан. Открывай только сборку из доверенного источника.
Если срабатывает SmartScreen, открой **More info → Run anyway**, если
это разрешено политикой ПК. На macOS воспользуйся **Privacy & Security →
Open Anyway** для конкретного приложения, если кнопка доступна.
Не отключай системную защиту. Размеры пакета и архива записаны в его
`README.txt`; для пересборки существующего пакета нужен `--force` и
маркер прежней сборки.

## Run the editor from source

Use Rust 1.100 or later (verified with Rust 1.100.1) and a desktop graphics session. On Linux, use X11 or Wayland with a working Vulkan or OpenGL driver. Building the audio backend requires ALSA development headers and pkg-config (for example, `libasound2-dev pkg-config` on Debian); running headless tests does not require an audio device.

```sh
cargo run --locked -p engine_editor
```

A development launch from the checkout’s `target/` opens the engine demo project. To start an empty scene with the reference grid, choose **File → New Scene**. Drag the dock dividers to resize the panels, then add a primitive from the **Create** menu to see it in Viewport.

- Hold the right mouse button over **Viewport** to enter flight mode. Move the mouse to look around, use **W/A/S/D** to move relative to the view and **Q/E** to move down/up. Release the button to leave flight mode.
- Hover over **Viewport** and scroll with the mouse wheel or trackpad to move along the viewing direction without entering flight mode.
- The **Viewport** header holds the Move, Rotate and Scale tools (**W/E/R**), World/Local axes and snapping. Grid, colliders, waypoints, antialiasing, exposure and shadow options are in the **View** menu.
- Close the editor with the window controls (Cmd+Q also works on macOS). It asks about unsaved work. Escape does not exit the editor.

### Edit and save a scene

- Use the **Create** menu or right-click **Hierarchy** to create an entity or primitive. In **Hierarchy**, a triangle folds children, **F2** renames, a double-click frames the entity in Viewport, and the field on top searches by name.
- **Asset Browser** shows the folder tree on the left and the open folder on the right. Double-click a folder to enter it, or an asset to open it: a scene, prefab, dialogue, blueprint or item. The path on top leads back to any parent folder; the search looks through all assets. To import glTF, right-click a `.glb` or `.gltf` and choose **Add to Scene**, or drag it into **Hierarchy**. See the [FerriteCAD conversion guide](docs/ferritecad.md). Select a row to edit its components in **Inspector**, and drag it onto another row or the empty area to reparent it.
- Save the active scene, blueprint, or dialogue with Ctrl+S (Cmd+S on macOS).
- Undo with Ctrl+Z (Cmd+Z on macOS). Redo with Ctrl+Y or Ctrl+Shift+Z (Cmd equivalents on macOS).
- **File → Save Scene As…** takes a path under the project’s asset root (usually `assets/`), such as `scenes/untitled.ron`. To reopen it, double-click the file in **Asset Browser**. If the current scene has changes, the editor offers to save them first.
- Add **EnvironmentComponent** in Inspector to override the procedural sky. Choose the built-in, or enter a Radiance `.hdr` path relative to `assets/`. Change its intensity independently of the viewport's EV100.
- **Play** edits an isolated copy of the scene. **Pause** keeps that copy available for edits, and **Stop** returns to the original. To try physics, open `scenes/physics_demo.ron` from Asset Browser, start **Play**, and toggle **View → Colliders** to inspect the collision shapes. Luau files under the project asset root hot reload in Play; edit the acceleration in `player.luau` to try it. `print` and `Log.info`, `Log.warn`, `Log.error` write to **Console** and to the log of the runtime.
- During Play and Pause, **Viewport** shows the camera and HUD of the game. Click it to give the game the mouse and keyboard; **Shift+Esc** or **Shift+F1** takes them back and leaves the game on screen. Switch **Game / Scene** above the picture to fly around with the editor camera, select and move objects while the game runs. A scene without a camera shows the Scene view. **Stop** puts the editor camera back where it was.
- Drag tabs and borders to arrange the panels. The panels, the size and place of the window and whether it was maximized are kept for the next launch in `editor-layout.ron`, beside the list of recent projects in your user data. **View → Reset Layout** brings the standard panels back.

See [manual checks](docs/manual-checks.md) for the visual acceptance checklist.

### Open or create a project

The project folder contains `project.ron`, its asset root and `locales/`. The runtime window uses the project name. The editor and runtime both log the resolved project root and its OS-specific user data directory at startup. The data path uses only the project ID, without a publisher or engine prefix:

| Platform | Data directory | Settings directory |
| --- | --- | --- |
| Windows | `%APPDATA%/<id>/data` | `%APPDATA%/<id>/config` |
| macOS | `~/Library/Application Support/<id>` | Same as data directory |
| Linux | `$XDG_DATA_HOME/<id>` (default `~/.local/share/<id>`) | `$XDG_CONFIG_HOME/<id>` (default `~/.config/<id>`) |

Save slots go in the data directory's `saves/` subdirectory; settings use a separate `settings.ron` file.

```sh
cargo run --locked -p engine_editor -- --new-project my-village --name MyVillage
cargo run --locked -p engine_editor -- --project my-village
cargo run --locked -p engine_runtime -- --project my-village
```

Creation does not overwrite any files. An existing folder with unrelated files such as a `.git` folder and README is allowed. Use `--id forest-village` to set the project ID explicitly. Tests cover paths with spaces and Cyrillic to support players whose Windows profile or install folder contains those characters, such as `C:\Users\Иван\` or `C:\Игры\`.

Luau modules resolve from the project asset root: `local items = require("data/items")` loads `assets/data/items.luau` when the asset root is `assets/`. All scripts in one VM share the cached result; edits to a module reload its dependents in Play. Mutable state held in a module will not be included in saves. Keep per-entity state in `self.state`; the shared persistence APIs are planned for V2-2. To try module reload, open `scenes/modules_demo.ron`, start Play and change `speed` in `assets/data/spin.luau`. Both cubes change speed without resetting their current angle.

### Write a script

**Create → Script** in Asset Browser makes a script in the open folder, and
**New Script…** at a Script component also assigns it. Start from an empty
script with all hooks, a third-person player, a third-person camera or a
projectile; the last three bring the files of `scripts/std` they need. Nothing
is ever replaced.
Double-click a script, a schedule or another text file to open it in the
program your system uses for it. **Show in Folder** is in the context menu of
every file and folder. The “…” button beside a path lists the assets that fit
there and searches them.

### Game input

Rebind controls in `project.ron` and reopen the project. Omitting `actions` uses the defaults below; specifying it replaces the full map. A button can also bind a mouse button, for example `Mouse(Left)`.

```ron
actions: (
    buttons: {
        "jump": [Key("Space")],
        "interact": [Key("E")],
        "menu": [Key("Escape")],
    },
    axes: {
        "move_x": Keys(negative: "A", positive: "D"),
        "move_y": Keys(negative: "S", positive: "W"),
        "look_x": MouseDelta(axis: X, sensitivity: 0.002),
        "look_y": MouseDelta(axis: Y, sensitivity: 0.002),
        "zoom": MouseWheel(sensitivity: 0.5),
    },
),
```

The runtime captures the mouse while focused. Use the menu binding (Escape by default) to release it, then click the window to capture again. In Editor Play, click the Viewport to capture and press Shift+Esc to return to editor controls. Losing focus clears held inputs in both hosts.

Scripts ask `Input.action_pressed(name)`, `Input.action_just_pressed(name)` and `Input.action_just_released(name)`. Only the player releases an action: a window that loses its focus, a menu or a pause takes it away without a release. A bow that shoots on a release therefore stays silent when the player opens a menu with the string drawn.

### Standalone demo

From the repository root, run `cargo run -p engine_runtime` to open the mini-game. Use WASD to move, Space to jump and mouse motion to orbit the third-person camera. The standard game camera applies its script property `sensitivity` to the project’s look axes (default multiplier 0.125; 0.00025 radians per count with the bundled bindings). Tune that property on the chase camera or adjust the look bindings; this does not change editor navigation. The courtyard has ramps, steps and a narrow passage to try. Pass a project-relative scene path such as `assets/scenes/main.ron` to override the project start scene. The legacy `--assets <dir>` flag still overrides the asset root without `--project`; with that flag, an explicit scene path resolves from the working directory as before. For a short noninteractive run, use `cargo run -p engine_runtime -- --frames 120`: it prints FPS and CPU timings after 120 frames.

To regenerate the demo assets from source, run `cargo run --locked -p engine_assets --example write_demo_level`, then `cargo run --locked -p engine_game --example write_main_demo`.

Open `scenes/hdr_test.ron` in Asset Browser, or run `cargo run --locked -p engine_runtime -- assets/scenes/hdr_test.ron`, to compare the synthetic HDR sky with four spheres. No external download is needed. To regenerate this set, run:

```sh
cargo run --locked -p engine_assets --example write_orientation_hdr
cargo run --locked -p engine_assets --example write_material_spheres
cargo run --locked -p engine_game --example write_hdr_test
cargo run --locked -p engine_assets --example write_dialogue_capsule
cargo run --locked -p engine_assets --example write_skinned_townsfolk
```

### Save and scene-transition demo

Open `scenes/save_demo.ron` in the editor and enter Play, or run
`cargo run --locked -p engine_runtime -- assets/scenes/save_demo.ron`.
Aim the camera at a door or the item within reach and follow the localized HUD prompt (E is the default Interact binding). Escape opens or closes the pause menu: choose Continue, Save, Load, English or Russian, UI scale and mixer volumes, rebind Jump or Interact, enter a character name, or quit. In a small window, an enlarged UI is drawn smaller so that it still fits. F5/F9 still quick-save/load during play. In the editor, click the viewport to give the game control and use **Shift+Esc** (or Shift+F1) to return to the editor. The **Game State** tab shows the current interaction target, active/visited scenes, facts and script state.
Play and runtime use the same project slots; the startup log points to the
user-data directory, with slots under `saves/`.

The turquoise street fountain is a positional sound source; approach and
circle it with stereo headphones. The doors and token play short cues, and
the street and house scores crossfade when you travel. The pause menu leaves
music and UI sounds active while freezing the fountain. The demo audio is
[synthesized and CC0](assets/audio/save_demo/README.md); regenerate it with
`python3 tools/generate_save_demo_audio.py`.

**Saves contain full snapshots of visited scenes.** Editing an authoring
scene later does not update that scene inside an existing save. Unvisited
scenes still load from their current authored files. Start a fresh game to hear all demo sounds: old snapshots may lack the HUD, fountain, or music assignments. Slots remember the current music track, not its playback time or one-shot effects.

### Dialogues and journal

In `save_demo.ron`, aim at either of the two colored NPCs and press **E** to
talk. They share one dialogue, but only the guard offers the guard topic,
and each remembers which topics they have already discussed. Ask again for
the skill-check option. The default score is below the check's difficulty;
read the book in the house once to raise it. **Tab** opens the journal during
play or beside a dialogue. It records that an NPC knows about the token,
not the detail about its hiding place. Edit a game entry or add your own
note to remember the detail; **Revert text** restores the game's wording.
**Escape** ends the conversation. Use **Close** in the journal when its
text field has keyboard focus.

Write dialogue assets as `*.dialogue.ron` under the asset root. Each graph
has a stable start ID and Say, Branch and Check nodes. Conditions and effects
use the typed Rust expression language, not Lua snippets. The game's
optional `facts.ron` gives defaults and types for global facts and NPC
memory. The rules module, if configured in `project.ron`, supplies
`check(name, difficulty, speaker)`. Quest progress and all rules belong to
the game; no engine quest or journal files are required: quests use game facts and scripts, and journal groups display their progress.

```ron
// facts.ron
(
    version: 1,
    facts: { "player.eloquence": Number(30.0) },
    speaker: { "disposition": Number(50.0) },
    journal: { "token": (title: "journal-token-title") },
)
```

Open the file from **Asset Browser** in the dialogue graph editor. Edit text
in all project languages in the node inspector. **Problems** shares the
runtime `--check` validator and jumps to the faulty node; **Find Uses**
searches dialogue fact and memory expressions. The graph editor writes its
own per-language FTL files and stages them together with the RON before
replacement. Do not mix unrelated hand-authored translations into its
managed files.

`Dialogue.current()` returns localization keys and arguments for
`Loc.t` plus only the choices the player can actually select. Pass a stable
choice ID to `Dialogue.choose(id)`, not a list index. Use dialogue effects
`journal("token", "journal-token-known")` and
`journal_status("token", "done")`, or call
`Journal.add(group, key[, args])` and `Journal.set_status(group, status)`
from Lua. A group appears when its first entry is added. Game entries are
unique by group and key, and snapshot their arguments when first added.
Translation follows the current language; a player's override does not.

Slots v2 preserve a live conversation, NPC memory, journal groups, unread
count, stable IDs, and the player's edits and notes. Slots v1 load with no
dialogue or journal data. `Journal.entries(group | nil)` reads one section;
`nil` is the ungrouped notes section. `Journal.edit` and `Journal.revert`
alter or restore the display text; only own notes from `Journal.add_note`
can be removed. The read-only **Game State** panel also shows the journal.

### Game audio

Add `AudioSource` in Inspector for a WAV or Ogg Vorbis clip under the asset root. An explicit `AudioListener` takes precedence over the active game camera. Play and the standalone runtime play sound; Edit does not. Editor Pause freezes all voices, while the in-game pause freezes 3D voices and leaves music and UI audio running.

```lua
Audio.play("audio/click.wav", "ui", 0.7)
self.entity:play_sound("audio/door.wav") -- attached to the entity
Audio.music("audio/theme.ogg", 1.0) -- loop and crossfade for one second
Audio.set_volume("music", 0.6)
```

Pass `nil` to `Audio.music` to fade out, or call `Audio.current_music()` to read the selected clip. `Audio.volume(bus)` reads the saved gain for `master`, `music`, `sfx`, or `ui`. Without an audio device the game continues silently.

### Skeletal animation

Select a glTF model in the Asset Browser to see its named clips. Importing a
skinned model gives the rendered mesh an `Animator`. In Edit it shows the
first pose; choose any clip in **Preview clip** in the Inspector to play it
without starting the game, or drag **Time** to stop at a moment. The preview
changes neither **Default clip** nor the scene. Configure a `BoneAttachment` with
the owner's UUID, bone and local offset. It changes the visible pose, not the
physics body.

```lua
self.entity:play_animation("walk", 0.2, 1.0, true)
local current = self.entity:animation() -- { name, time, speed, loop }, or nil
self.entity:set_animation_speed(0.75)
lantern:attach_to(self.entity, "right.hand")
lantern:detach()
```

A second clip can play over the current one, on one branch of the skeleton:

```lua
self.entity:play_overlay("attack", { bone = "chest", fade_in = 0.05, fade_out = 0.2, speed = 1.1 })
self.entity:play_overlay("block", { bone = "chest", loop = true }) -- holds until it is stopped
self.entity:stop_overlay(0.15)
local over = self.entity:overlay() -- as animation(), or nil once it ended or was stopped
self.entity:set_animation_time(0.4) -- seek the current clip
```

`bone` covers that bone and everything below it; without it the overlay covers the
whole body. Both fades last 0.1 s by default. Calling `play_overlay` again starts
the clip over, and there is one overlay per Animator.

Name the moments of a clip in `<model>.markers.ron` beside the model, in clip
seconds at speed 1. A name may repeat:

```ron
(version: 1, clips: {
    "attack": [(name: "swing", time: 0.32), (name: "hit", time: 0.44)],
})
```

The script on the entity with the Animator receives each of them once per pass,
at any frame rate, for the current clip and for the overlay:

```lua
on_animation_event = function(self, clip, marker)
    if clip == "attack" and marker == "hit" then strike(self) end
end
```

The Inspector lists the markers of the previewed clip; click one to see its pose.
A clip without a loop sends `end` when it stops, so a file cannot use that name.
Clips that fade out, seeking and the Edit preview send nothing. The hook runs
after the poses and bone attachments of the frame, before `on_late_update`. An
edited marker file is picked up without a restart; an invalid one is reported
and changes nothing. `--check` finds unknown clips and times outside a clip.

An unknown clip reports the available names. Edit-mode picking uses the deformed
mesh’s conservative bounds (not individual skinned triangles). Saving keeps Animator settings
and attachments, not live clip time or crossfade; loading starts the authored
autoplay clip from the beginning. In a new `save_demo` game the two townsfolk
have distinct idle phases and the guard's prop follows the right hand.

```sh
cargo run --release --locked -p engine_runtime --example skinned_crowd -- --count 50
```

See [BENCHMARKS.md](BENCHMARKS.md#v2-8-скелетная-анимация) for the 1080p benchmark procedure.

### Strikes and messages

A script finds who is near and tells it what happened; the other script decides
what that means. The engine knows neither health nor damage:

```lua
local function strike(self)
    local x, y, z = self.entity:get_world_position()
    local yaw = select(2, self.entity:get_rotation_euler())
    for _, near in Scene.overlap_sphere(x, y, z, 1.4, self.entity) do
        local tx, ty, tz = near.entity:get_world_position()
        local dx, dz = tx - x, tz - z
        local reach = math.sqrt(dx * dx + dz * dz)
        local ahead = dx * math.sin(yaw) + dz * math.cos(yaw) > 0.5 * reach
        local wall = Scene.raycast(x, y, z, dx, 0, dz, reach, self.entity)
        if ahead and not (wall and wall.entity ~= near.entity) then
            near.entity:send("hit", { damage = 12 })
        end
    end
end

-- In the script of the one who is hit:
on_message = function(self, name, data, sender)
    if name == "hit" then self.state.health -= data.damage end
end
```

`Scene.overlap_sphere(x, y, z, radius[, exclude])` lists every entity with a solid
collider in the sphere as `{ entity, distance }`, from the nearest surface to the
farthest. `Scene.raycast` and `Scene.sphere_cast` take the same optional last
argument to leave one entity out, or a table:
`{ exclude = self.entity, characters = false }` also passes through every
character. The standard third-person camera does so, and nobody who walks behind
the player moves it.

Messages carry the same values as `Game.state` and arrive in order at the frame
boundary, next to `on_equipment_changed`. What a handler sends arrives at the
next boundary. A removed receiver is not an error; a scene change or loading
drops messages on their way.

`entity:set_character_enabled(false)` takes the capsule away and stops the
character, `entity:set_interactable(false)` withdraws the action. Both are the
**Enabled** checkbox of the component in the Inspector and are saved.

### Shooting and aiming

`scripts/std/projectile.luau` flies and tells what it hit. **New Script… →
Projectile** makes a script of it. Attach the script to a root object without a
Collider, whose model points along +Z, and save the object as a prefab. The
properties are `gravity`, `radius` and `lifetime`. The shooter puts it in the
scene and sends it on its way:

```lua
local shot = Scene.spawn_prefab("prefabs/stone.prefab.ron", x, y, z)
shot:send("launch", { velocity = { vx, vy, vz } })

-- In the script of the object that is hit:
on_message = function(self, name, data, sender)
    if name == "hit" then
        -- data.entity, data.point, data.normal, data.velocity, data.shooter
    end
end
```

Every frame checks the whole way flown with a sphere, so a thin wall is never
skipped and the place of the hit does not depend on the frame rate. The way from
the shooter to the start is checked too: nothing starts behind a wall. The
shooter is never hit, and a slot keeps the flight. A script that does more, like
an arrow that stays in a wall, calls `launch` and `fly` of the module itself; see
`arrow.luau` in Alderbrook.

`Scene.spawn_prefab` reads each file once. Play in the editor picks up later
edits of it; an invalid version is reported and the previous one stays in use.

The standard camera aims on request: after `camera:send("aim", true)` it comes
closer and looks over the right shoulder of its target, and after `false` it
returns. Its properties `aim_distance` and `aim_side` set the place, and walls
stop it on both ways. A crosshair is a panel without a frame:

```lua
ui:panel("crosshair", "center", 24, true):image("ui/crosshair.png", 24, 24)
```

### Finding the way

When a scene is entered, the engine makes a map of the places where a character
fits: the terrain and every solid collider without a `RigidBody`, or with a fixed
one. Doors, crates and other moving things are not on it. `entity:route_to`
leads a root `CharacterController` over this map; whom to follow, and when to
give up, is the script's business:

```lua
on_fixed_update = function(self, dt)
    local player = Scene.find_by_name("Player")
    local dx, dz, left = self.entity:route_to(player:get_world_position())
    if not left or left > 25 or left < 1.2 then
        self.entity:set_move_velocity(0, 0)       -- no way, too far, or near enough
    else
        self.entity:set_move_velocity(dx * 3, dz * 3)
    end
end
```

`dx, dz` point to the next turn, `left` is the rest of the way in meters, and at
the goal all three are zero. Call it every frame: the route is kept and searched
again only when the goal has moved or the character has left it. The goal is the
nearest place within a meter to the side; for somebody in a jump it is the place
below. A roof or a stream bed that no way leads to gives `nil`, like a disabled
character.

### Clocks and resident schedules

Open `assets/scenes/save_demo.ron` in a fresh game. Both NPCs walk across the
same passage in opposite directions at 08:00 and 20:00. The HUD uses the
current game language; `]` advances one hour. To watch the evening walk,
advance to 19:00 and let the clock run through 20:00. An explicit time jump
past the change places scheduled residents at their new activity instead.
At night the guard has a different Chatter line.

The optional manifest field `clock: (day: 1, time: "08:00", scale: 30.0)`
sets the starting time and game seconds per real second. Lua reads
`Clock.time()`, `Clock.scale()`, and the read-only facts `time.day`,
`time.hour`, and `time.minute`. `Clock.set_scale(0)` freezes normal time;
`Clock.advance(hours)` explicitly jumps forward. Game pause and editor
Pause freeze fixed steps.

Place uniquely named Waypoints at foot height, one for each goal of a schedule.
Turn on **Waypoints** in the **View** menu to see them. **Navigation** in the
same menu lays the map over the scene in Edit, for the size of the selected
character; waypoints off the map turn red. It follows every edit and Undo by
itself. Residents find their own way around walls, water and each other. Assign
a root CharacterController and Resident with a schedule relative to the assets
root. For example:

```ron
(version: 1, entries: [
    (at: "08:00", point: "fountain", activity: "chat"),
    (at: "20:00", point: "home", activity: "rest"),
])
```

The schedule can be made and edited at the resident: **New Schedule…** creates
the file, and the rows below it hold the time, a waypoint of the open scene and
the activity. A waypoint that this scene does not have is marked and kept,
because scenes may share a schedule. **Ctrl/Cmd+S** saves schedules together
with the scene.

The previous day's final entry applies before the first entry today.
`entity:go_to(point)` requests a manual route and returns a boolean;
`entity:follow_schedule()` resumes the schedule.
`entity:resident()` reports `point`, `activity`, `moving`, and `scheduled`.
A script can handle `on_arrive(self, point, activity)`; manual arrival has no
activity. Schedules reload in Play and the runtime; an invalid edit keeps the
last working one. Residents turn with a fixed angular speed limit while walking
or speaking. Game State shows the clock and residents in Play;
`engine_runtime --check` names points off the map and goals of a schedule with
no way between them. Links between waypoints from older versions are read and
ignored. Slot v3 saves the clock and resident intent; routes are rebuilt. v2
slots use the project's starting time.

### Player settings

The project settings directory in the startup log contains `settings.ron`.
The game writes preferences atomically; it does not change `project.ron`.
Omitted bindings use project defaults. To invert vertical mouse look, use a
negative Y sensitivity (game and editor Play use the same settings):

```ron
(
    version: 1,
    language: Some("ru"),
    ui_scale: Some(1.25),
    audio_volumes: { "music": 0.6, "sfx": 0.8 },
    actions: (
        buttons: { "jump": [Key("J")] },
        axes: { "look_y": MouseDelta(axis: Y, sensitivity: -0.002) },
    ),
)
```

Rebinding replaces the selected action's alternatives. An input may be shared
by different actions, with a warning; games can use that for different contexts.
Escape cancels in-progress capture, and Restore Project Defaults removes the
overrides. Restart to apply hand-edited settings.

### Prefab and placement demo

Open `assets/scenes/prefab_demo.ron`, enter Play, focus the viewport and
press **P** to spawn a new instance. The existing spinners use different
per-instance `speed` values declared in `assets/scripts/prefab_spin.props.ron`.
Regenerate the two prefab templates and the demo scene with
`cargo run --locked -p engine_game --example write_prefab_demo`.

For the V1 rendering stress workload, run `cargo run --release -p engine_runtime -- --stress 50000 --frames 600`. See [BENCHMARKS.md](BENCHMARKS.md) for the CPU workload, measurement details, and results.

### Checks

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

The ignored GPU tests render offscreen without a window and save PNGs under `target/render-tests/`:

```sh
cargo test --locked -p engine_render -- --ignored --nocapture --test-threads=1
```

Use `cargo run --locked -p engine_runtime -- --project DIR --check` in CI to
validate the manifest, locales, fonts, fact catalog, and dialogue assets without opening a window.
Omit `--project DIR` to check the repository demo.

The workspace pins one compatible egui/wgpu/winit stack. The editor and
runtime share the game UI host; dock, node graph, and gizmo adapters stay
editor-only. The `engine_ui` model does not depend on the windowing or
rendering stack.

## Alderbrook village and standalone export

`examples/village/` is a complete English/Russian game project. Its scenes,
fonts, scripts, schedules, dialogue, journal, and sound work without the
engine demo's `assets/`. The asset sources and generation commands are in
[village credits](examples/village/CREDITS.md).

```sh
cargo run --locked -p engine_runtime -- --project examples/village --check
cargo run --release --locked -p engine_runtime -- --project examples/village --stats
cargo run --locked -p xtask -- export --project examples/village --out dist
```

The editor of a portable build does the same without Rust: **File → Export
Game…** saves your work if you agree, runs the checks of `--check` and copies
the project beside the runtime of the package. Problems appear in **Problems**;
double-click one to go to the file or the object. An earlier export of the same
project is replaced only after a question, even if you renamed its folder, and
it keeps working if anything goes wrong. The game is for the system that the editor runs on.

Export on the platform you want to ship, using its native Rust toolchain.
Open `village.exe` on Windows or `village.app` on macOS 14.2+ in
`dist/village-<target>/`. Keep the exported project alongside the executable
(on macOS it is inside the app). Neither the checkout nor the working
directory matters. The player needs no Rust, Cargo, or editor. `BUILD.txt`
records the engine revision, target triple, and build date. The package also
contains the engine license, separately from any project license. With no console,
look for `runtime.log` in the game's [system data directory](#open-or-create-a-project).
At startup, the previous log becomes `runtime.prev.log`; only those two
generations are kept. macOS displays the project name (Alderbrook), while the
app and executable filenames use the project id (`village`). Saves and player
settings are not included in the exported folder.

An existing output is never replaced by default. To rebuild an export,
pass `--force`; the destination must contain a matching export marker. Do not
put personal files in that folder: replacing a package replaces the entire
marked folder.

The builds are not signed for distribution or notarized. Only open a build
you made or whose source and integrity you trust. If macOS Gatekeeper warns,
try opening the app, then use **System Settings → Privacy & Security →
Open Anyway** for that app, as described in
[Apple's instructions](https://support.apple.com/en-us/102445).
If [Windows SmartScreen](https://support.microsoft.com/en-gb/windows/security/windows-security/app-browser-control-in-the-windows-security-app)
reports an unrecognized app, verify the publisher/source before choosing
**More info → Run anyway** if available. Do not turn off protections or
override malware warnings; managed policy may require a signed build.

In the village, use WASD and mouse to move, E to interact, Tab for the journal,
I for inventory, the mouse buttons to strike and block, and Escape for the pause
menu. Start with Elin by the notice board. **F6**
compares the camera's stylized look with the baseline, and **]** advances the
clock an hour. Outside, the sun rises at 06:00 and sets at 20:30; at night,
moonlight and warm lanterns light the street. The mill keeps its authored
lighting. F6 toggles only camera effects, not the daylight cycle.

### Terrain

In Edit, use **New Terrain** to choose a sample size and spacing. Select
the terrain entity and enable **Terrain** in the viewport tools. Raise,
Lower, Smooth, Flatten (to the initial stroke height) and Paint use the
same visible brush outline. One stroke is one Undo step. **Ctrl/Cmd+S**
saves terrain assets together with the scene.

A `Terrain` points to a project-relative `terrains/<name>.terrain.ron`.
Place a 16-bit grayscale `<name>.height.png` and an RGBA8
`<name>.splat.png` beside it. Both maps are `2^k + 1` samples square.
Up to four PBR layers use their own material and repeats per meter.
The grid is centered on the entity; it may be moved but not rotated or
scaled. Terrain assets reload from disk and ship with the project.
Slots retain the scene reference, not copies of the terrain images.

Luau can query the first terrain at a world X/Z point with
`Terrain.height_at(x, z)`, `Terrain.normal_at(x, z)` and
`Terrain.layer_at(x, z)`. The normal is returned as `nx, ny, nz`;
the layer index is one-based. All three return `nil` outside the
terrain. Overlapping terrains resolve by ascending entity UUID. Raycasts and walking use its matching
heightfield collider. Run `engine_runtime --check` to validate the maps
and layer materials.

Alderbrook uses a 513×513 terrain with a flat village center, hills and
a brook bank. Its CC0 asset generation commands are in the
[village credits](examples/village/CREDITS.md). For native 1080p test
settings and reporting, see [BENCHMARKS.md](BENCHMARKS.md).

### Items and inventories

In **Asset Browser**, create an item and edit its texts, icon, world prefab,
stack limit, tags and typed properties in the **Item** tab. The name and the
description are written there in every language of the project. New texts go to
`locales/<language>/items.ftl`; a text that is already in another file is
changed in its place, and nothing around it moves. An item ID is the filename
in `assets/items/<id>.item.ron`. **Make from “…”** turns the selected object
into the world prefab.
**Generate Icon** renders a transparent 128×128 PNG independently of the
current viewport. Use `engine_runtime --check` to verify assets, item
links, translations and stack limits.

Add the **Inventory** component to a chest or another entity. Named game
inventories such as `Inventory.game("player")` persist across scenes.
`entity:inventory()` refers to an entity's own component; the inventory
methods are `add(id, n[, state])`, `remove(id, n)`, `count(id)`,
`stacks()` and `move(index, other, n)`. A failed move leaves both inventories
unchanged. A stack can carry instance state with the same values as
`Game.state`. Lua stack indices are one-based.

Use `Items.get(id)` or `Items.list([tag])` for descriptions and typed
properties, `Items.spawn(id, position[, n])` for a world pickup, and
`Items.pick_up(entity, inventory)` or
`Items.drop(inventory, index, n, position)` to cross between the world
and an inventory. Positions are tables `{x = ..., y = ..., z = ...}`.
The dialogue expression `item("id")` reads the player count, and
`give_item("id", n)` and `take_item("id", n)` change it.

`panel:item_grid(id, inventory, options)` shows localized item
information. Drag a stack, or click to pick it up and click the other
grid to put it down. **Shift+click** sends it to the open neighboring
inventory. The same `from`, `to`, `index` and `count` event reaches your
Luau move logic. For input diagnostics start with `RUST_LOG=engine_ui=debug`
and look for `Item pointer pressed` and `Item transfer` in the runtime log.
Alderbrook uses **I** for the player pack and **E** on the mill supply
chest to open a second grid. The tooltip weight is computed in Luau;
the engine never enforces a game-specific weight limit. Returning the
counterweight to Elin consumes the item. Slot v4 saves game inventories;
opening a v3 slot starts with an empty player inventory. Start a fresh
Alderbrook game to see the new chest and pickups: old slots keep their
saved scene snapshots.

### Equipment and the player model

List slot IDs in `equipment_slots` in `project.ron`. An item's optional
`equip` section names its slot, worn prefab, bone, and bone-local TRS
offset. A worn prefab contributes only its mesh and transform hierarchy;
scripts and physics are not instantiated. Add **Equipment** to an entity
with **Animator** and choose items in the Inspector to preview them in
Edit. The generated bone attachments are not serialized. Use
`game: Some("player")` on each scene's player to share equipment across
scene changes; NPC equipment stays with the scene. The **Equipment**
component and the item's **Equip** section both support Undo.

Use `entity:equipment()` to read the current slots. Call
`entity:equip(inventory, index)` (one-based item row) or
`entity:unequip(slot, inventory)` to move one item. A replacement returns the
old item to that inventory; a failed move changes neither side. Use
`on_equipment_changed(self, slot, id)` for game rules. The hook runs at the
frame boundary after UI and dialogue; removal passes `nil`. Changes from the
hook itself are reported at the next boundary.
Dialogue condition `equipped("straw_hat")` checks the player's worn items.
Slot v5 saves game equipment; a v4 slot begins with empty equipment.

`panel:equipment_slots(id, owner, options)` renders a slot grid. Use the same
`columns`, `cell_size` and `tooltip` options as `item_grid`, and pass
localized `labels` keyed by slot ID. Its transfer event arrives at the source
widget on the next `on_ui`. A drag or click-drop onto a matching slot transfers one item;
from equipment, `index` is the one-based position in `equipment_slots`.

Open **I** in a new Alderbrook game or press **E** on the mill supply chest.
Drag the hat or satchel onto its slot and back to a grid to remove it.
Pick up a lantern from the roadside crate for the right hand. Elin has a
different greeting when you wear the straw hat. The player's cloak has
its own material and the walk animation follows actual movement speed.

### Fighting in Alderbrook

Take the oak club from the mill supply chest and drag it onto the right hand
slot. The left mouse button strikes, also on the move; the right one holds a
block, which weakens blows from the front and slows the step. Both are in
**Escape** next to the other bindings. Empty hands and the lantern are a weak
fist. A bandit with a short sword guards the meadow across the bridge: he comes
when he sees you in front of him or when you hit him, and goes back when he
loses you. After his fall press **E** to search him. If you fall, load the last
save or start again. Start a new game to meet him: old slots keep their saved
scene snapshots.

A bow and arrows are in the same chest. With the bow in the hand slot hold the
left button to draw it and let go to shoot at the crosshair; the right button
lowers it. A longer draw makes a faster and heavier arrow, and arrows that did
not hit a body can be picked up. Magic needs nothing in the hands: hold **Q** to
aim a ball of fire and let go to throw it, press **R** to heal. Both take mana,
which comes back by itself. Fire burns everybody near the place it hits, you too,
unless a wall is between. A bandit archer waits in the clearing behind the mill.
He keeps his distance and shoots at the place where you are at that moment: step
aside when he draws.

All the rules are Luau. `assets/scripts/combat.luau` decides who is hit
(in reach, in front, no wall between) and how much is left of a blow;
`player.luau` and `foe.luau` keep the health. A weapon is an item whose
`props` have `damage`, `reach` in meters, `speed` of the clip, and `block`, the
share of a blow it stops. The damage is `damage × (0.5 + skill / 100)`. A bow
also has `shot`, the damage of a full draw, and `arrow_speed`. The spells and
their mana are in `magic.luau`.

### Day and night

Add **DayCycle** to the first directional light in hierarchy order. Set
sunrise and sunset (`HH:MM`), sunrise azimuth (0° points along −Z, 90° along
+X), maximum solar elevation, and time/linear-RGB/lux/environment keys.
Keys interpolate through midnight. The light and sky disk follow the game
clock; the direction advances in one in-game-minute steps to keep cascaded
shadows stable between updates. The authored light does not move, and
loading a slot restores the same visible light from the saved clock.

In Edit, use the light's **Preview time** slider to see daylight without
entering Play. It does not dirty the scene. The **View → Post-processing** toggle
continues to control the separate camera-effects preview.

### Camera post-processing

Add **PostProcess** to a camera in the Inspector and enable Bloom, Fog,
and Grading independently. Put it in a camera prefab to share a look across
scenes. In Edit, **View → Post-processing** previews the first scene
camera's look without moving the editor camera or changing the scene.
A camera with no effects uses the baseline; the game UI is composed afterward.

Lua returns the camera's settings with `camera:post_process()`, or `nil`
if no component exists. Changes are saved with the scene snapshot:

```luau
camera:set_post_process({ grading = { temperature = 0.18 }, fog = { density = 0.04 } })
camera:set_post_process({ fog = false }) -- keep bloom and grading
camera:set_post_process(nil)             -- remove the component
```

### Particles

Add **Particle Emitter** to an object for sparks, smoke or a trail. It throws
particles along the local +Y axis of the object: `rate` per second and `burst` at
once when it appears, within `spread` degrees of the axis. Size and color change
from the start to the end of the `lifetime`. **Glowing** particles add their
light to what is behind them, and `brightness` above 1 feeds Bloom. Without a
picture (PNG or JPEG) a particle is a soft round dot. **Preview Particles** shows
the emitter in Edit without changing the scene.

Particles always face the camera and stay in the world: those of a flying arrow
form a trail, and those of a removed object burn out. A scene shows up to 4096 at
a time. They are not saved, and a pause stops them. For an effect in the middle of
the game, make a prefab with the emitter and spawn it.

`--stats` logs FPS and frame timings after 60 presented frames; `--frames N`
can also limit the run for repeatable measurements. See
[BENCHMARKS.md](BENCHMARKS.md) for what the CPU and GPU intervals include.

## License

[MIT](LICENSE).
