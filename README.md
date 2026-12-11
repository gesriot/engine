# engine

A 3D game engine project in Rust. See the [development plan](Plan.md).

## Run the editor

Use Rust 1.100 or later (verified with Rust 1.100.1) and a desktop graphics session. On Linux, use X11 or Wayland with a working Vulkan or OpenGL driver.

```sh
cargo run --locked -p engine_editor
```

The dock opens on an empty scene with a reference grid. Drag the dock dividers to resize the panels, then create a primitive in Hierarchy to see it in Viewport.

- Hold the right mouse button over **Viewport** to enter flight mode. Move the mouse to look around, use **W/A/S/D** to move relative to the view and **Q/E** to move down/up. Release the button to leave flight mode.
- Hover over **Viewport** and scroll with the mouse wheel or trackpad to move along the viewing direction without entering flight mode.
- The **Viewport** header provides **MSAA**, **EV100**, culling mode and directional shadow distance, plus draw counters.
- Close the editor with the window controls. Escape does not exit the editor.

### Edit and save a scene

- Right-click **Hierarchy** to create an entity or primitive. To import glTF, select a `.glb` or `.gltf` in **Asset Browser** and click **Import into Scene** or drag it into **Hierarchy**. See the [FerriteCAD conversion guide](docs/ferritecad.md). Select a row to edit its components in **Inspector**, and drag it onto another row or the empty area to reparent it.
- Undo with Ctrl+Z (Cmd+Z on macOS). Redo with Ctrl+Y or Ctrl+Shift+Z (Cmd equivalents on macOS).
- **Save As** takes a path under `assets/`, such as `scenes/untitled.ron`. To reopen it, select the file in **Asset Browser** and click **Load**.
- Add **EnvironmentComponent** in Inspector to override the procedural sky. Choose the built-in, or enter a Radiance `.hdr` path relative to `assets/`. Change its intensity independently of the viewport's EV100.
- **Play** edits an isolated copy of the scene. **Pause** keeps that copy available for edits, and **Stop** returns to the original. To try physics, load `scenes/physics_demo.ron` from Asset Browser, start **Play**, and toggle **Collider wireframe** in the toolbar to inspect the collision shapes. Click **Viewport** to focus the demo, then use WASD and Space. Files under `assets/scripts/` hot reload in Play; edit the acceleration in `player.luau` to try it.

See [manual checks](docs/manual-checks.md) for the visual acceptance checklist.

### Standalone demo

From the repository root, run `cargo run -p engine_runtime` to open the mini-game. Move with WASD and jump with Space. Pass a scene path to replace `assets/scenes/main.ron`, and use `--assets <dir>` for a different asset root. For a short noninteractive run, use `cargo run -p engine_runtime -- --frames 120`: it prints FPS and CPU timings after 120 frames.

To regenerate the demo assets from source, run `cargo run --locked -p engine_assets --example write_demo_level`, then `cargo run --locked -p engine_game --example write_main_demo`.

Open `scenes/hdr_test.ron` in Asset Browser, or run `cargo run --locked -p engine_runtime -- assets/scenes/hdr_test.ron`, to compare the synthetic HDR sky with four spheres. No external download is needed. To regenerate this set, run:

```sh
cargo run --locked -p engine_assets --example write_orientation_hdr
cargo run --locked -p engine_assets --example write_material_spheres
cargo run --locked -p engine_game --example write_hdr_test
```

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

The workspace pins one compatible egui/wgpu/winit stack. An editor-only test compiles the pinned UI adapters without pulling them into the standalone runtime.

## License

[MIT](LICENSE).
