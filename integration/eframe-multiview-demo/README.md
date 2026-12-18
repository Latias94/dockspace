# Patched `eframe 0.38` Live OS Multiview Demo

This standalone crate (excluded from the root workspace so the root `Cargo.lock` stays unmodified) demonstrates **live OS drag tear-off** in `egui_dockspace` by pairing:

1. `egui_dockspace` with `features = ["native-multiview"]` (`dockspace_os`), and
2. The optional patch [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch), which adds scoped access to live viewport windows on `eframe::Frame`. The callback borrows a registered window for the duration of the call.

```rust
pub fn with_viewport_window<R>(
    &self,
    id: egui::ViewportId,
    f: impl FnOnce(&winit::window::Window) -> R,
) -> Option<R>
```

Zero changes are made to `egui`, `egui-winit`, or `winit`, and both `glow` and `wgpu` renderers are supported.

## Running locally

1. Ensure `eframe 0.38.1` is in your local Cargo registry cache (`cargo fetch` from the repository root).
2. Run the patch script from the repository root. It defaults to the ignored `.patched-eframe` directory in this demo, prints the matching Cargo command, and `--force` cleanly upgrades previously generated `0.38.0` patch outputs to `0.38.1`. Cargo's global cache and the root `Cargo.lock` are left unchanged.

```sh
python3 scripts/apply_eframe_patch.py --force
```

3. Run with `glow` (default) or `wgpu`:

```sh
# Glow backend (default)
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --config 'patch.crates-io.eframe.path="integration/eframe-multiview-demo/.patched-eframe"'

# Wgpu backend
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --no-default-features --features wgpu \
  --config 'patch.crates-io.eframe.path="integration/eframe-multiview-demo/.patched-eframe"'
```

> **Without patching `eframe`:** Use `cargo run -p egui_dockspace --example eframe_workbench` for standard `eframe 0.38` (full single-window docking, contained floats, and programmatic OS Pop-Out), or host `egui-winit` + `winit` directly and implement `NativeViewportHandles`.

The demo calls `handle_primary_viewport_close_request` from `eframe::App::logic`. With `PopOutCloseBehavior::CloseWithMain`, root shutdown includes pane close approvals across every pop-out. If your viewer defers confirmation, present `pending_close_plans()` and pass each decision to `resolve_close`. Once all affected panes approve, the workspace closes the pop-outs and resumes root shutdown.
