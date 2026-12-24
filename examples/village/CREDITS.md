# Alderbrook / Ольховый ручей

This public example is self-contained. No asset is fetched when the game runs.
No content from a private game is used.

| Art or audio | Source | License |
|---|---|---|
| Village and mill geometry (with the meadow fence and the haystack), palette, names, quest and translations | Original work for this example. Geometry and placements: `crates/engine_game/examples/support/village.rs`; palette: `tools/generate_village_palette.py`. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `assets/terrains/` and `assets/models/terrain_layers.glb` | Original procedural height and weight maps, tiled albedo/normal/ORM textures, and decorative brook geometry. Source: `tools/generate_village_terrain.py`; no third-party textures. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| Item prefab geometry and `assets/items/*.png` | Original work for this example. Prefabs come from `crates/engine_game/examples/support/village.rs`; PNGs use the editor's Generate Icon renderer. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `assets/models/skinned_townsfolk.glb` | Original procedural mesh, rig, animations (idle, walk, strike, block, flinch, fall, draw, shoot and cast) and cloth palettes, derived from the engine's public example pack with dedicated traveler and bandit palettes and mesh binding. The moments in `skinned_townsfolk.markers.ron` were set by hand. Source: `crates/engine_assets/tests/support/skinned_townsfolk.rs`. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `assets/audio/` | Original synthesized door, pickup and UI sounds, well loop, swing, hit, block and fall sounds, bowstring, arrow, fire and healing sounds, and two scores. Source: `tools/generate_save_demo_audio.py`; no third-party samples or recordings. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `assets/ui/crosshair.png` | Original drawing for this example. | [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `fonts/` | Subsets of [Noto Sans](https://github.com/notofonts/latin-greek-cyrillic) and [Noto Sans Math](https://github.com/notofonts/math). See [font notes](fonts/README.md) and [license](fonts/OFL.txt). | SIL Open Font License 1.1 |
| Lua scripts and software generators | This repository, including adaptations of the public engine demo. | [MIT](https://github.com/gesriot/engine/blob/main/LICENSE) |

## Play and regenerate

```sh
cargo run --release --locked -p engine_runtime -- --project examples/village
```

Look and walk with the mouse and WASD, interact with E, open the journal with
Tab, open your pack with I, and pause with Escape. F5/F9 save/load the quick slot;
`]` waits one hour.
In the morning, start with Elin by the notice board. Ask about the mill bell,
retrieve the brass counterweight from the mill, then return it to Elin. An
insult lowers reputation and hides the bell topic. Repair the crooked sign
near the starting path (or apologize) to regain trust. Open the mill supply chest
with E and drag items between the two grids. Take the straw hat and satchel
from that chest, and the traveler lantern from a roadside crate. Drag them
onto the head, back and hand slots, respectively. Leave the hat on to get
Elin's special greeting.

The oak club is in the same chest: put it in the right hand, strike with the left
mouse button and hold the right one to block. The bandit across the bridge carries
a short sword and comes around the meadow fence through its gate; after he falls,
search him with E.

A bow and arrows are next to the club. Hold the left button to draw the bow and let
go to shoot, or press the right one to lower it. Hold Q to aim a ball of fire and
let go to throw it; R heals. Both take mana, which comes back by itself. A bandit
archer waits in the clearing behind the mill.

To regenerate checked-in geometry, from the repository root:

```sh
python3 tools/generate_village_palette.py
python3 tools/generate_village_terrain.py
cargo run --locked -p engine_assets --example write_skinned_townsfolk
cargo run --locked -p engine_game --example write_village
```

**Generate Icon** in the item Inspector regenerates each checked-in icon:
`apple`, `counterweight`, `ribbon`, `straw_hat`, `lantern`, `satchel`, `club`,
`short_sword`, `bow`, and `arrow`.
The icon is rendered from the matching prefab, not captured from the active
viewport.

Use `python3 tools/generate_village_terrain.py --check` to compare the
checked-in terrain assets with the generator without writing files.

To regenerate the copied audio assets, run
`python3 tools/generate_save_demo_audio.py` and copy the six files from
`assets/audio/save_demo/` into `assets/audio/` in this directory. The sounds of
fights and spells are written there directly; `--combat` writes only them. The townsfolk generator writes both
model variants directly into their respective projects. FFmpeg with libvorbis
is only needed to regenerate the audio.

## MIT notice for the copied Lua scripts

MIT License

Copyright (c) 2026 gesriot

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
