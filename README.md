# engine

A 3D game engine project in Rust. See the [development plan](Plan.md).

## Phase 0: run the window

Use a current stable Rust toolchain (verified with Rust 1.100.1) and a desktop graphics session. On Linux, use X11 or Wayland with a working Vulkan or OpenGL driver.

```sh
cargo run --locked -p engine_editor
```

The editor opens a resizable blue-gray window. Close it with the window controls or Escape. This milestone contains only the window and clear pass; the editor UI and standalone runtime are later phases.

### Checks

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

The optional GPU smoke test reads back a pixel from the same clear pass without opening a window:

```sh
cargo test --locked -p engine_render clear_pass_writes_expected_pixel -- --ignored
```

The workspace pins one compatible egui/wgpu/winit stack. An editor-only test compiles the pinned UI adapters without pulling them into the standalone runtime.

## License

[MIT](LICENSE).
