#!/usr/bin/env python3
"""Apply patches/eframe-0.38-viewport-handles.patch to a local copy of crates.io eframe 0.38.0.

Usage:
    python3 scripts/apply_eframe_patch.py --output <dir>
    python3 scripts/apply_eframe_patch.py --source <eframe-0.38.0-dir> --output <dir>

This script never modifies Cargo's global registry cache or the root workspace Cargo.lock.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

EFRAME_DIR_NAME = "eframe-0.38.0"


def find_cached_eframe() -> Path | None:
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    registry_src = cargo_home / "registry" / "src"
    if not registry_src.is_dir():
        return None
    for index_dir in sorted(registry_src.iterdir()):
        candidate = index_dir / EFRAME_DIR_NAME
        if (candidate / "Cargo.toml").is_file():
            return candidate
    return None


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    patch_file = repo_root / "patches" / "eframe-0.38-viewport-handles.patch"
    if not patch_file.is_file():
        print(f"error: patch file not found: {patch_file}", file=sys.stderr)
        return 1

    parser = argparse.ArgumentParser(
        description="Copy crates.io eframe 0.38.0 and apply the secondary viewport handle patch."
    )
    parser.add_argument(
        "--source",
        type=Path,
        default=None,
        help="Path to an unpacked eframe-0.38.0 directory (defaults to Cargo registry cache).",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=repo_root / "integration" / "eframe-multiview-demo" / ".patched-eframe",
        help="Destination directory for the patched eframe crate.",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="Overwrite --output if it already exists.",
    )
    args = parser.parse_args()

    source = args.source or find_cached_eframe()
    if source is None or not (source / "Cargo.toml").is_file():
        print(
            "error: could not locate eframe-0.38.0 in Cargo registry cache.\n"
            "Run `cargo fetch` in the workspace first or pass --source <path-to-eframe-0.38.0>.",
            file=sys.stderr,
        )
        return 1

    output: Path = args.output.resolve()
    if output.exists():
        if not args.force:
            print(
                f"error: output directory already exists: {output} (pass --force to replace)",
                file=sys.stderr,
            )
            return 1
        shutil.rmtree(output)

    output.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(source, output)

    # Remove Cargo checksum metadata from the copied crate so Cargo treats it as a local path crate.
    checksum = output / ".cargo-checksum.json"
    if checksum.exists():
        checksum.unlink()

    check_cmd = ["git", "apply", "--check", "--ignore-whitespace", str(patch_file)]
    apply_cmd = ["git", "apply", "--ignore-whitespace", str(patch_file)]
    for cmd in (check_cmd, apply_cmd):
        proc = subprocess.run(cmd, cwd=output, capture_output=True, text=True)
        if proc.returncode != 0:
            print(f"error: {' '.join(cmd)} failed:\n{proc.stderr}", file=sys.stderr)
            return proc.returncode

    posix_out = output.as_posix()
    print(f"Applied {patch_file.name} cleanly to: {output}")
    print("\nRun the live OS tear-off demo with:")
    print(
        f'  cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml '
        f'--config \'patch.crates-io.eframe.path="{posix_out}"\''
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
