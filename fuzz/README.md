# `dockspace` Fuzzing Suite

Coverage-guided `cargo-fuzz` / `libFuzzer` targets for the pure Rust `dockspace` core engine (`#![forbid(unsafe_code)]`).

This crate is intentionally excluded from the root Cargo workspace so fuzzing dependencies (`libfuzzer-sys`, `arbitrary`) never enter the main workspace `Cargo.lock` or downstream builds.

## Targets

1. **`fuzz_dock_document_json`**: feeds arbitrary bytes into `serde_json::from_slice::<DockDocument>`, runs `migrate_to_current()`, tests all `UnknownKeyPolicy` modes against a live `Dockspace`, verifies atomic rollback on error, solves every surface on success, and round-trips `save_document()`.
2. **`fuzz_dockspace_state_machine`**: drives all public `Dockspace` APIs (splits, tabs, nested layouts, grids, edge docks, floats, multiview pop-out/tear-off drags, splitters/junctions, deferred close plans, motion frames, and JSON document persistence) with structured `Arbitrary` operation streams while verifying item conservation against an independent reference oracle and full layout invariants at every step.

## Running Locally (Linux / macOS / WSL)

Requires a nightly toolchain and `cargo-fuzz` (`cargo install cargo-fuzz`):

```bash
# Optional: keep build artifacts and corpus outside the repository tree.
export CARGO_TARGET_DIR=/tmp/dockspace-fuzz-target

# Fuzz persisted DockDocument JSON parsing, migration, validation, and atomic rollback:
cargo +nightly fuzz run fuzz_dock_document_json -- -max_total_time=60 -max_len=8192

# Fuzz the full stateful Dockspace command machine + reference oracle:
cargo +nightly fuzz run fuzz_dockspace_state_machine -- -max_total_time=60 -max_len=4096
```

Do not commit `fuzz/corpus/`, `fuzz/artifacts/`, or `fuzz/target/` — translate any minimized crash reproducer directly into a deterministic regression test under `crates/dockspace/tests/`.
