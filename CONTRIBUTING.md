# Contributing

Use Rust `1.88+` (Edition 2024) with `rustfmt` and `clippy`, Python `3.9+` for repository scripts, and [cargo-nextest](https://nexte.st/) for tests. Start with [docs/EXAMPLES.md](docs/EXAMPLES.md) to run the flagship `gpui_kit_dockspace` desktop workbench or the `ratatui` terminal workbench.

## Repository layout

| Path | Responsibility |
| --- | --- |
| `crates/dockspace` | Renderer-neutral core layout solver, gesture engine, policy/close plans, analytic `motion`, `serde` persistence, and `multiview` protocol (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_chrome` | Opt-in horizontal tab-strip and overflow-menu geometry solver (`#![forbid(unsafe_code)]`) |
| `crates/dockspace_os` | Thin zero-fork OS desktop probing & window-control bridge over lifetime-bound `raw-window-handle` |
| `crates/gpui_kit_dockspace` | Flagship dual-backend (`gpui-pre` / `gpui-fast`) GPUI + `gpui-component` adapter (`#![forbid(unsafe_code)]`) |
| `integration/ratatui-demo` | Standalone third-party TUI adapter built on `dockspace` + `dockspace_chrome` with `TestBackend` integration tests |
| `docs` | Integration guides, platform support matrix, maintenance docs, and architecture decision records |
| `scripts` | Core dependency boundary verification (`check_core_dependencies.py`) |

Keep `crates/dockspace` completely independent of any GUI toolkit, async runtime, or OS API. Keep `#![forbid(unsafe_code)]` on `dockspace`, `dockspace_chrome`, `gpui_kit_dockspace`, and `integration/ratatui-demo`, isolating FFI strictly inside `crates/dockspace_os` with explicit `// SAFETY:` comments.

## Local checks

```sh
cargo fmt --all -- --check
python scripts/check_core_dependencies.py

# Core, chrome solver, and OS bridge
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_os --all-features
cargo clippy -p dockspace -p dockspace_chrome -p dockspace_os --all-features --all-targets -- -D warnings

# Flagship GPUI adapter on BOTH gpui-pre and gpui-fast
cargo nextest run -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support
cargo nextest run -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support
cargo clippy -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support --all-targets -- -D warnings
cargo clippy -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support --all-targets -- -D warnings

# Documentation (zero rustdoc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc -p dockspace -p dockspace_chrome -p dockspace_os --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview --no-deps

# Standalone Ratatui integration workspace
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
cargo clippy --manifest-path integration/ratatui-demo/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

## Bug reports & pull requests

Include the revision, crate/example, OS/backend (`gpui-pre` vs `gpui-fast`, Windows/macOS/Linux X11/Wayland), enabled Cargo features, reproduction steps, and observed vs expected behavior. See [docs/ADAPTER_TESTING.md](docs/ADAPTER_TESTING.md) and [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) for testing contracts and platform limits.
