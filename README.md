# engine

A 3D game engine project in Rust. See the [development plan](Plan.md).

## Run the editor

Use Rust 1.100 or later (verified with Rust 1.100.1) and a desktop graphics session. On Linux, use X11 or Wayland with a working Vulkan or OpenGL driver.

```sh
cargo run --locked -p engine_editor
```

The dock opens around a rotating one-meter cube on a grid. Drag the dock dividers to resize the panels. Scene entities are not rendered in the viewport yet.

- Hold the right mouse button over **Viewport** to enter flight mode. Move the mouse to look around, use **W/A/S/D** to move relative to the view and **Q/E** to move down/up. Release the button to leave flight mode.
- Hover over **Viewport** and scroll with the mouse wheel or trackpad to move along the viewing direction without entering flight mode.
- Close the editor with the window controls. Escape does not exit the editor.

### Edit and save a scene

- Right-click **Hierarchy** to create an entity or primitive. Select a row to edit its components in **Inspector**, and drag it onto another row or the empty area to reparent it.
- Undo with Ctrl+Z (Cmd+Z on macOS). Redo with Ctrl+Y or Ctrl+Shift+Z (Cmd equivalents on macOS).
- **Save As** takes a path under `assets/`, such as `scenes/untitled.ron`. To reopen it, select the file in **Asset Browser** and click **Load**.
- **Play** edits an isolated copy of the scene. **Pause** keeps that copy available for edits, and **Stop** returns to the original.

See [manual checks](docs/manual-checks.md) for the visual acceptance checklist.

### Checks

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

The optional GPU smoke test renders the offscreen viewport and checks the cube and its gamma-encoded background without opening a window:

```sh
cargo test --locked -p engine_render preview_scene_draws_a_cube_into_a_gamma_viewport -- --ignored
```

The workspace pins one compatible egui/wgpu/winit stack. An editor-only test compiles the pinned UI adapters without pulling them into the standalone runtime.

## License

[MIT](LICENSE).
