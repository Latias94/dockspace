# Patched `eframe 0.38` Live OS Multiview Demo

This standalone crate (excluded from the root workspace so the root `Cargo.lock` stays 100% pure crates.io) demonstrates full **Dear ImGui-parity live OS drag tear-off** in `egui_dockspace` by pairing:

1. `egui_dockspace` with `features = ["native-multiview"]` (`dockspace_os`), and
2. The minimal ~85-line upstreamable patch [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch), which adds a single read-only accessor to `eframe::Frame`:

```rust
pub fn viewport_window(&self, id: egui::ViewportId) -> Option<Arc<winit::window::Window>>
```

Zero changes are made to `egui`, `egui-winit`, or `winit`, and both `glow` and `wgpu` renderers are supported.

## Running locally

1. Ensure `eframe 0.38.0` is in your local Cargo registry cache (`cargo fetch` from the repository root).
2. Apply the patch to a local temporary directory (never touching Cargo's global cache or the root `Cargo.lock`):

```sh
python3 scripts/apply_eframe_patch.py --output /tmp/patched-eframe-0.38 --force
```

3. Run with `glow` (default) or `wgpu`:

```sh
# Glow backend (default)
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --config 'patch.crates-io.eframe.path="/tmp/patched-eframe-0.38"'

# Wgpu backend
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --no-default-features --features wgpu \
  --config 'patch.crates-io.eframe.path="/tmp/patched-eframe-0.38"'
```

> **Prefer zero patches?** Use `cargo run -p egui_dockspace --example eframe_workbench` for pure crates.io `eframe 0.38` (full single-window docking, contained floats, and programmatic OS Pop-Out), or host `egui-winit` + `winit` directly and implement `NativeViewportHandles` with zero patches at all.
