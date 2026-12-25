# Maintaining Dockspace (`v0.11`)

## Workspace layout and crate ownership

Dockspace lives in a Rust 2024 root workspace (`rust-version = "1.88"` for core/chrome/host/os, `"1.95"` for `gpui_dockspace`, `egui_dockspace`, and standalone `gpui_kit_dockspace`, dual-licensed `MIT OR Apache-2.0`) with six root workspace crates, one standalone adapter workspace (`crates/gpui_kit_dockspace`, isolated so `gpui-kit 1.1`'s `gpui_web =0.3.0` `unicode-properties =0.1.3` pin does not collide with `egui 0.38` in root `Cargo.lock`), three standalone demos, and separate allocation and fuzz test workspaces:

| Crate | Path | Safety & Dependency Boundary | Role |
| --- | --- | --- | --- |
| `dockspace` | `crates/dockspace` | `#![forbid(unsafe_code)]`; only `thiserror` (+ optional `serde`/`serde_json`) | Renderer-neutral layout solver (`solve_into` / `SolveBuffers`), gesture engine, policy/close plans, analytic `motion`, Schema v4 flat-arena `serde` persistence, and `multiview` protocol |
| `dockspace_chrome` | `crates/dockspace_chrome` | `#![forbid(unsafe_code)]`; only `dockspace` (+ optional `serde`) | Pure-math tab strip (`MeasuredTabStrip`, `NativeTabStrip`, `SolvedTabStrip`), `ChromeSurfaceState` 6-layer hit arbiter, overflow popup menu, hit-target expansion, concentric radius / WCAG contrast helpers, and `DockLabels` |
| `dockspace_host` | `crates/dockspace_host` | `#![forbid(unsafe_code)]`; `default = []` depends only on `dockspace` (no default features); optional `chrome`, `multiview` & `serde`; zero GUI/OS/async/clock/`serde_json` deps | Toolkit-independent session boundaries (`SessionState`), close cascades (`CloseCoordinator`), deferred drop guards (`PendingDropGuard`), declarative `menus`, cross-monitor `placement`, `ProvisionalCoordinator`, `ChromeInputStateMachine`/`PressTracker`, `GestureCoordinator`, drag pills, `HoverRevealTimer`/`FrameDemand`, `PlacementSync`, `PreviewMount`, and `a11y` |
| `dockspace_os` | `crates/dockspace_os` | Isolated FFI leaf (`unsafe_code = "warn"`, every `unsafe` block justified with `// SAFETY:` and lifetime-bound `WindowHandle<'_>`) | Minimal OS desktop cursor, TTL `MonitorCache` (probes OS outside the lock), `DesktopSampler`, ordered `apply_provisional_delta`, Z-order hit-test, X11 poison recovery + generation tracking, dark titlebar sync, and passthrough window control (`Win32`, `AppKit`, optional `X11`) |
| `gpui_dockspace` | `crates/gpui_dockspace` | `#![forbid(unsafe_code)]`; `dockspace`, `dockspace_chrome`, `dockspace_host`, `gpui 0.3`, optional `dockspace_os` / `serde` | Official standalone `gpui 0.3` adapter with vector icons, `DefaultGpuiDockSkin`, and native multi-window pop-outs |
| `egui_dockspace` | `crates/egui_dockspace` | `#![forbid(unsafe_code)]`; `dockspace`, `dockspace_chrome`, `dockspace_host`, `egui`, optional `eframe` / `dockspace_os` / `raw-window-handle` | Official `egui 0.38` / `eframe 0.38` adapter (`wasm32`-ready + `show_viewport_immediate` pop-outs + opt-in `NativeViewportHandles` live tear-off) |
| `gpui_kit_dockspace` | `crates/gpui_kit_dockspace` | Standalone workspace (`#![forbid(unsafe_code)]`); `dockspace`, `dockspace_chrome`, `dockspace_host`, `gpui-kit 1.1`, `raw-window-handle`, optional `dockspace_os` / `serde` | Dual-backend (`gpui-pre` -> official `gpui 0.3` / `gpui-fast 0.1.24`) GPUI + `gpui-component` adapter |
| `dockspace-gpui-demo` | `integration/gpui-demo` | Standalone workspace (`#![forbid(unsafe_code)]`) | Relay Workbench showcasing `gpui_dockspace` on `gpui 0.3` + `gpui_platform 0.3` |
| `dockspace-eframe-multiview-demo` | `integration/eframe-multiview-demo` | Standalone workspace (`#![forbid(unsafe_code)]`) | Optional local ~85-line `eframe` patch verification without modifying root `Cargo.lock` |
| `dockspace-ratatui-demo` | `integration/ratatui-demo` | Standalone workspace (`#![forbid(unsafe_code)]`) | Independent third-party TUI integration proof over `dockspace` + `dockspace_chrome` + `dockspace_host` |
| `dockspace-allocation-tests` | `crates/dockspace/tests/allocations` | Standalone test workspace | Isolates the counting allocator for zero-alloc solve, drag, resize, animation, and close preflight gates |
| `dockspace-fuzz` | `fuzz` | Standalone fuzz workspace | Fuzz targets for core and chrome |

## Core architecture invariants

1. **Zero UI/OS leakage into core, chrome, and host**: `python scripts/check_core_dependencies.py` enforces that `dockspace`, `dockspace_chrome`, and `dockspace_host` never pull in GUI toolkits, OS crates, `serde_json` (in `dockspace_host`), or heavy runtime dependencies.
2. **Single writer & atomic staging**: `dockspace::Dockspace` owns the authoritative `WorkspaceTree`; fallible mutations (`add_item`, `swap_nodes`, `float_source`, `pop_out`, `dock_back`, `dock_back_to_primary`, `commit_drag`, `set_edge_dock`, `load_document_with_policy`) stage changes on a clone and commit atomically on success.
3. **Zero cached raw OS handles**: adapters never store `RawWindowHandle` across frames; `gpui_kit_dockspace` tracks GPUI `AnyWindowHandle` + `WindowId` (cleaning up via `cx.on_window_closed`), `egui_dockspace` queries `NativeViewportHandles::with_window_handle` on demand, and `dockspace_os` accepts only lifetime-bound `WindowHandle<'_>`.
4. **Dual GPUI backend parity**: every feature and integration test in `gpui_kit_dockspace` must compile cleanly and pass on both `gpui-pre` (official `gpui 0.3.0`) and `--no-default-features --features gpui-fast,...` without leaking `gpui` / `gpui_platform` / `gpui-pre` into `gpui-fast` dependency trees.
5. **Clean crates.io root lockfile**: the root `Cargo.lock` depends exclusively on published crates.io releases; optional `eframe` live-tear-off patching stays isolated under `patches/eframe-0.38-viewport-handles.patch` and `scripts/apply_eframe_patch.py`.

## Pre-release verification checklist

Run the checks below before tagging or publishing. Confirm the GPUI dependency boundaries and both patched eframe builds (glow and wgpu) in `ci.yml`. Enable `include_macos` for the full macOS matrix.

```sh
set -e
# 1. Dependency boundary & formatting
python scripts/check_core_dependencies.py --self-test
python scripts/check_core_dependencies.py
cargo fmt --all -- --check
cargo fmt --manifest-path crates/dockspace/tests/allocations/Cargo.toml --all --check
cargo fmt --manifest-path crates/gpui_kit_dockspace/Cargo.toml --all -- --check
cargo fmt --manifest-path integration/gpui-demo/Cargo.toml --all --check
cargo fmt --manifest-path integration/ratatui-demo/Cargo.toml --all --check
cargo fmt --manifest-path integration/eframe-multiview-demo/Cargo.toml --all --check
cargo fmt --manifest-path fuzz/Cargo.toml --all --check

# 2. Core, chrome, host, OS bridge, and egui adapter tests + feature matrix
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os -p egui_dockspace --all-features --locked
cargo nextest run -p dockspace_host --no-default-features --locked
cargo nextest run -p egui_dockspace --no-default-features --locked
# Verify zero allocations during warmed solve, drag, resize, animation, and close preflight.
cargo nextest run --manifest-path crates/dockspace/tests/allocations/Cargo.toml --locked
cargo check -p dockspace --no-default-features --locked
cargo check -p dockspace --no-default-features --features motion --locked
cargo check -p dockspace --no-default-features --features serde --locked
cargo check -p dockspace --no-default-features --features multiview --locked
cargo check -p dockspace_chrome --no-default-features --locked
cargo check -p dockspace_chrome --all-features --locked
cargo check -p dockspace_host --no-default-features --locked
cargo check -p dockspace_host --no-default-features --features chrome --locked
cargo check -p dockspace_host --no-default-features --features serde --locked
cargo check -p dockspace_host --no-default-features --features multiview --locked
cargo check -p dockspace_host --all-features --locked
cargo clippy -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os -p egui_dockspace --all-features --all-targets --locked -- -D warnings
cargo clippy -p egui_dockspace --lib --no-default-features --locked -- -D warnings
cargo clippy -p egui_dockspace --lib --no-default-features --features serde --locked -- -D warnings
cargo clippy -p egui_dockspace --lib --no-default-features --features motion,serde --locked -- -D warnings

# 3. Official GPUI & Dual-backend GPUI Kit adapter tests, strict Clippy, and --all-features unification
cargo clippy -p gpui_dockspace --all-features --all-targets --locked -- -D warnings
cargo clippy -p gpui_dockspace --lib --no-default-features --locked -- -D warnings
cargo nextest run -p gpui_dockspace --all-features --locked
cargo clippy --manifest-path integration/gpui-demo/Cargo.toml --all-targets --locked -- -D warnings
cargo nextest run --manifest-path integration/gpui-demo/Cargo.toml --locked
for backend in gpui-pre gpui-fast; do
    for features in "$backend,motion,serde,test-support" "$backend,motion,serde,native-multiview,test-support"; do
        cargo clippy --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features "$features" --all-targets --locked -- -D warnings
        cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features "$features" --locked
    done
    # Also exercise the smaller motion-only configuration locally.
    cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features "$backend,motion,test-support" --locked
done
cargo check --manifest-path crates/gpui_kit_dockspace/Cargo.toml --all-features --all-targets --locked

# 4. Documentation & doctests (zero rustdoc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
RUSTDOCFLAGS="-D warnings" cargo doc -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os --all-features --no-deps --locked
RUSTDOCFLAGS="-D warnings" cargo doc -p egui_dockspace --all-features --no-deps --locked
RUSTDOCFLAGS="-D warnings" cargo doc -p gpui_dockspace --features motion,serde,native-multiview --no-deps --locked
RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-pre,motion,serde,native-multiview --no-deps --locked
cargo test --doc -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os --all-features --locked
cargo test --doc -p egui_dockspace --all-features --locked

# 5. Standalone integration workspaces, eframe patch self-test & WASM check
python3 scripts/apply_eframe_patch.py --self-test
cargo check --manifest-path fuzz/Cargo.toml --bins --locked
cargo check --target wasm32-unknown-unknown -p dockspace --all-features --locked
cargo check --target wasm32-unknown-unknown -p dockspace_chrome --all-features --locked
cargo check --target wasm32-unknown-unknown -p dockspace_host --all-features --locked
cargo check --target wasm32-unknown-unknown -p dockspace_host --no-default-features --locked
cargo check --target wasm32-unknown-unknown -p dockspace_os --all-features --locked
cargo check --target wasm32-unknown-unknown -p egui_dockspace --no-default-features --locked
cargo check --target wasm32-unknown-unknown -p egui_dockspace --no-default-features --features motion,serde --locked
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml --locked
cargo clippy --manifest-path integration/ratatui-demo/Cargo.toml --all-targets --locked -- -D warnings
cargo run --manifest-path integration/ratatui-demo/Cargo.toml --locked -- --smoke
```

## Release order

Publish crates to crates.io in dependency order:

1. `dockspace`
2. `dockspace_chrome` & `dockspace_os`
3. `dockspace_host`
4. `egui_dockspace`, `gpui_dockspace` & `gpui_kit_dockspace`

> **First-time crates.io OIDC prerequisite**: Crates.io OIDC Trusted Publishing rules (used by `.github/workflows/release.yml` via `rust-lang/crates-io-auth-action`) can only be bound to crates that already exist on crates.io. Whenever a brand-new publishable crate is added to the workspace (such as `dockspace_host` in `0.11.0`), bootstrap its initial crates.io publish and bind its Trusted Publishing rule (`Latias94/dockspace`, `release.yml`, environment `crates-io`) **before** dispatching `release.yml` with `publish: true`.
