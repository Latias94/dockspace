# Maintaining Dockspace (`v0.3.0`)

## Workspace layout and crate ownership

Dockspace lives in a single Rust 2024 workspace (`rust-version = "1.88"`, dual-licensed `MIT OR Apache-2.0`) with four focused crates plus one standalone third-party verification workspace:

| Crate | Path | Safety & Dependency Boundary | Role |
| --- | --- | --- | --- |
| `dockspace` | `crates/dockspace` | `#![forbid(unsafe_code)]`; only `thiserror` (+ optional `serde`/`serde_json`) | Renderer-neutral layout solver, gesture engine, policy/close plans, analytic `motion`, `serde` persistence, and `multiview` protocol |
| `dockspace_chrome` | `crates/dockspace_chrome` | `#![forbid(unsafe_code)]`; only `dockspace` | Pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) solver |
| `dockspace_os` | `crates/dockspace_os` | Isolated FFI leaf (`unsafe_code = "warn"`, every `unsafe` block justified with `// SAFETY:` and lifetime-bound `WindowHandle<'_>`) | Minimal zero-fork OS desktop cursor, monitor DPI, Z-order hit-test, and passthrough window control (`Win32`, `AppKit`, optional `X11`) |
| `gpui_kit_dockspace` | `crates/gpui_kit_dockspace` | `#![forbid(unsafe_code)]`; `dockspace`, `gpui-kit`, `raw-window-handle`, optional `dockspace_os` / `serde` | Flagship dual-backend (`gpui-pre` / `gpui-fast`) GPUI + `gpui-component` adapter |
| `dockspace-ratatui-demo` | `integration/ratatui-demo` | Standalone workspace (`#![forbid(unsafe_code)]`) | Independent third-party TUI integration proof |

## Core architecture invariants

1. **Zero UI/OS leakage into core**: `python scripts/check_core_dependencies.py` enforces that `crates/dockspace` never depends on GUI toolkits, OS crates, or heavy runtime dependencies.
2. **Single writer & atomic staging**: `dockspace::Dockspace` owns the authoritative `WorkspaceTree`; fallible mutations (`add_item`, `swap_nodes`, `float_source`, `pop_out`, `dock_back`, `commit_drag`, `set_edge_dock`, `load_document_with_policy`) stage changes on a clone and commit atomically on success.
3. **Zero cached raw OS handles**: `gpui_kit_dockspace` never stores `RawWindowHandle` across frames; it stores GPUI `AnyWindowHandle` + `WindowId`, cleans up via `cx.on_window_closed`, and borrows `WindowHandle<'_>` on demand from live windows.
4. **Dual GPUI backend parity**: Every feature and integration test in `gpui_kit_dockspace` must compile cleanly and pass on both `gpui-pre` and `--no-default-features --features gpui-fast,...` without leaking `gpui-pre` into `gpui-fast` dependency trees.

## Pre-release verification checklist

Run all gates before tagging or publishing:

```sh
# 1. Dependency boundary & formatting
python scripts/check_core_dependencies.py
cargo fmt --all -- --check

# 2. Core, chrome, and OS bridge tests + feature matrix
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_os --all-features
cargo check -p dockspace --no-default-features
cargo check -p dockspace --no-default-features --features motion
cargo check -p dockspace --no-default-features --features serde
cargo check -p dockspace --no-default-features --features multiview

# 3. Dual-backend GPUI adapter tests & strict Clippy
cargo nextest run -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support
cargo nextest run -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support
cargo clippy -p dockspace -p dockspace_chrome -p dockspace_os --all-features --all-targets -- -D warnings
cargo clippy -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support --all-targets -- -D warnings
cargo clippy -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support --all-targets -- -D warnings

# 4. Documentation (zero rustdoc warnings)
RUSTDOCFLAGS="-D warnings" cargo doc -p dockspace -p dockspace_chrome -p dockspace_os --all-features --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview --no-deps

# 5. Standalone Ratatui integration workspace
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
cargo clippy --manifest-path integration/ratatui-demo/Cargo.toml --all-targets -- -D warnings
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

## Release order

Publish crates to crates.io in dependency order:

1. `dockspace`
2. `dockspace_chrome` & `dockspace_os`
3. `gpui_kit_dockspace`
