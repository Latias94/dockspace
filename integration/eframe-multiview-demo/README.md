# Patched `eframe 0.38` Live OS Multiview Demo

This standalone crate (excluded from the root workspace so the root `Cargo.lock` stays unmodified) demonstrates **live OS drag tear-off** in `egui_dockspace` by pairing:

1. `egui_dockspace` with `features = ["native-multiview"]` (`dockspace_os`), and
2. The optional patch [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch), which adds a read-only accessor to `eframe::Frame`. It only returns windows registered after renderer initialization:

```rust
pub fn viewport_window(&self, id: egui::ViewportId) -> Option<Arc<winit::window::Window>>
```

Zero changes are made to `egui`, `egui-winit`, or `winit`, and both `glow` and `wgpu` renderers are supported.

## Running locally

1. Ensure `eframe 0.38.0` is in your local Cargo registry cache (`cargo fetch` from the repository root).
2. Run the patch script from the repository root. It defaults to the ignored `.patched-eframe` directory in this demo and prints the matching Cargo command. Cargo's global cache and the root `Cargo.lock` are left unchanged.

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

The demo accepts root close requests and calls `on_primary_viewport_closing` to close its pop-outs. If your app may cancel a root close, call the hook only after accepting it. Standard `eframe` still shuts down all windows when its root exits.
