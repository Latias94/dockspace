# Contributing

Use Rust `1.88+` for core/chrome/host/os crates (`1.95+` when building `gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`, Edition 2024) with `rustfmt` and `clippy`, Python `3.11+` for repository scripts (`3.9+` for `check_core_dependencies.py`), and [cargo-nextest](https://nexte.st/) for tests. Start with [docs/EXAMPLES.md](docs/EXAMPLES.md) to run the official `gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`, or `ratatui` workbenches, and see [docs/HOST_INTEGRATION_GUIDE.md](docs/HOST_INTEGRATION_GUIDE.md) when integrating a new UI toolkit.

## Repository layout

| Path | Responsibility |
| --- | --- |
| `crates/dockspace` | Renderer-neutral core layout solver, gesture engine, policy/close plans, analytic `motion`, Schema v4 flat-arena `serde` persistence, and `multiview` protocol (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_chrome` | Opt-in horizontal tab-strip, 6-layer surface hit arbitration, visual-craft helpers, and overflow-menu geometry solver (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_host` | Toolkit-independent session boundaries, close cascades, deferred drop guards, chrome input state machines, gesture arbitration, and window lifecycle coordination (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_os` | Thin zero-fork OS desktop probing, `MonitorCache`, `DesktopSampler`, `apply_provisional_delta`, & window-control bridge over lifetime-bound `raw-window-handle` |
| `crates/gpui_dockspace` | Official pure `gpui 0.3` adapter with vector icons, `DefaultGpuiDockSkin`, and native multi-window tear-off (`#![forbid(unsafe_code)]`) |
| `crates/egui_dockspace` | Official zero-fork `egui 0.38` / `eframe 0.38` adapter with `wasm32` support, `show_viewport_immediate` pop-outs, and opt-in `NativeViewportHandles` live tear-off (`#![forbid(unsafe_code)]`) |
| `crates/gpui_kit_dockspace` | Standalone dual-backend (`gpui-pre` -> official `gpui 0.3` / `gpui-fast`, `gpui-kit 1.1`) GPUI + `gpui-component` adapter (`#![forbid(unsafe_code)]`) |
| `patches` | Optional upstreamable ~85-line `eframe-0.38-viewport-handles.patch` applied locally via `scripts/apply_eframe_patch.py` |
| `integration/gpui-demo` | Standalone Relay Workbench showcasing `gpui_dockspace` on `gpui 0.3` |
| `integration/eframe-multiview-demo` | Standalone demo verifying optional patched `eframe 0.38` live OS tear-off without touching the root `Cargo.lock` |
| `integration/ratatui-demo` | Standalone third-party TUI adapter built on `dockspace` + `dockspace_chrome` + `dockspace_host` with `TestBackend` integration tests |
| `docs` | Host integration guide, theming guide, platform support matrix, maintenance docs, and architecture decision records |
| `scripts` | Core dependency boundary verification (`check_core_dependencies.py`) and local patch helper (`apply_eframe_patch.py`) |

Keep `crates/dockspace`, `crates/dockspace_chrome`, and `crates/dockspace_host` completely independent of any GUI toolkit, async runtime, or OS API. Keep `#![forbid(unsafe_code)]` on all crates except `crates/dockspace_os`, isolating FFI strictly inside `crates/dockspace_os` with explicit `// SAFETY:` comments.

## Local checks

```sh
cargo fmt --all -- --check
python scripts/check_core_dependencies.py

# Core, chrome solver, host coordinator, OS bridge, and adapters
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os -p egui_dockspace --all-features
cargo nextest run --manifest-path crates/dockspace/tests/allocations/Cargo.toml --locked
cargo nextest run -p gpui_dockspace --all-features
cargo clippy -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os -p egui_dockspace -p gpui_dockspace --all-features --all-targets -- -D warnings
cargo clippy -p egui_dockspace --no-default-features -- -D warnings

# Flagship GPUI Kit adapter on BOTH gpui-pre and gpui-fast (with and without native-multiview)
cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview,test-support
cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support
cargo clippy --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview,test-support --all-targets -- -D warnings
cargo clippy --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support --all-targets -- -D warnings

# Documentation (zero rustdoc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os -p egui_dockspace -p gpui_dockspace --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview --no-deps

# Standalone demos
cargo clippy --manifest-path integration/gpui-demo/Cargo.toml --all-targets -- -D warnings
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
cargo clippy --manifest-path integration/ratatui-demo/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

## Bug reports & pull requests

Include the revision, crate/example, OS/backend (`gpui-pre` vs `gpui-fast`, pure `egui`/`eframe` vs patched `native-multiview`, Windows/macOS/Linux X11/Wayland), enabled Cargo features, reproduction steps, and observed vs expected behavior. See [docs/ADAPTER_TESTING.md](docs/ADAPTER_TESTING.md) and [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for testing contracts and platform limits.
