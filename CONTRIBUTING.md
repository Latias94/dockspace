# Contributing

Use Rust `1.88+` for core/GPUI crates (`1.95+` when building `egui_dockspace`, Edition 2024) with `rustfmt` and `clippy`, Python `3.9+` for repository scripts, and [cargo-nextest](https://nexte.st/) for tests. Start with [docs/EXAMPLES.md](docs/EXAMPLES.md) to run the flagship `gpui_kit_dockspace` workbench, the zero-fork `egui_dockspace` workbench, or the `ratatui` terminal workbench.

## Repository layout

| Path | Responsibility |
| --- | --- |
| `crates/dockspace` | Renderer-neutral core layout solver, gesture engine, policy/close plans, analytic `motion`, Schema v4 flat-arena `serde` persistence, and `multiview` protocol (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_chrome` | Opt-in horizontal tab-strip and overflow-menu geometry solver (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_os` | Thin zero-fork OS desktop probing & window-control bridge over lifetime-bound `raw-window-handle` |
| `crates/egui_dockspace` | Official zero-fork `egui 0.38` / `eframe 0.38` adapter with `wasm32` support, `show_viewport_immediate` pop-outs, and opt-in `NativeViewportHandles` live tear-off (`#![forbid(unsafe_code)]`) |
| `crates/gpui_kit_dockspace` | Flagship dual-backend (`gpui-pre` / `gpui-fast`, `gpui-kit 0.13`) GPUI + `gpui-component` adapter (`#![forbid(unsafe_code)]`) |
| `patches` | Optional upstreamable ~85-line `eframe-0.38-viewport-handles.patch` applied locally via `scripts/apply_eframe_patch.py` |
| `integration/eframe-multiview-demo` | Standalone demo verifying optional patched `eframe 0.38` live OS tear-off without touching the root `Cargo.lock` |
| `integration/ratatui-demo` | Standalone third-party TUI adapter built on `dockspace` + `dockspace_chrome` with `TestBackend` integration tests |
| `docs` | Integration guides, platform support matrix, maintenance docs, and architecture decision records |
| `scripts` | Core dependency boundary verification (`check_core_dependencies.py`) and local patch helper (`apply_eframe_patch.py`) |

Keep `crates/dockspace` completely independent of any GUI toolkit, async runtime, or OS API. Keep `#![forbid(unsafe_code)]` on `dockspace`, `dockspace_chrome`, `egui_dockspace`, `gpui_kit_dockspace`, and `integration/ratatui-demo`, isolating FFI strictly inside `crates/dockspace_os` with explicit `// SAFETY:` comments.

## Local checks

```sh
cargo fmt --all -- --check
python scripts/check_core_dependencies.py

# Core, chrome solver, OS bridge, and egui adapter
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_os -p egui_dockspace --all-features
cargo clippy -p dockspace -p dockspace_chrome -p dockspace_os -p egui_dockspace --all-features --all-targets -- -D warnings
cargo clippy -p egui_dockspace --no-default-features -- -D warnings

# Flagship GPUI adapter on BOTH gpui-pre and gpui-fast (with and without native-multiview)
cargo nextest run -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support
cargo nextest run -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support
cargo clippy -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support --all-targets -- -D warnings
cargo clippy -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support --all-targets -- -D warnings

# Documentation (zero rustdoc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc -p egui_dockspace --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview --no-deps

# Standalone Ratatui integration workspace
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
cargo clippy --manifest-path integration/ratatui-demo/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

## Bug reports & pull requests

Include the revision, crate/example, OS/backend (`gpui-pre` vs `gpui-fast`, pure `egui`/`eframe` vs patched `native-multiview`, Windows/macOS/Linux X11/Wayland), enabled Cargo features, reproduction steps, and observed vs expected behavior. See [docs/ADAPTER_TESTING.md](docs/ADAPTER_TESTING.md) and [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for testing contracts and platform limits.
