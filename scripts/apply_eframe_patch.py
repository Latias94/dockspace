#!/usr/bin/env python3
"""Apply patches/eframe-0.38-viewport-handles.patch to a local copy of crates.io eframe 0.38.0.

Usage:
    python3 scripts/apply_eframe_patch.py --output <dir>
    python3 scripts/apply_eframe_patch.py --source <eframe-0.38.0-dir> --output <dir>

This script never modifies Cargo's global registry cache or the root workspace Cargo.lock.
"""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

EFRAME_DIR_NAME = "eframe-0.38.0"
PATCH_MARKERS = {
    "src/epi.rs": "pub fn viewport_window(",
    "src/native/epi_integration.rs": "viewport_windows: Arc::new(",
    "src/native/glow_integration.rs": "glutin.viewport_windows = Arc::clone(",
    "src/native/wgpu_integration.rs": "viewport_windows: Arc::clone(&integration.frame.viewport_windows)",
}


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


def apply_patch(source: Path, output: Path, patch_file: Path, force: bool) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    # A separate Git directory keeps apply rooted at the crate, even inside a worktree.
    git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    with tempfile.TemporaryDirectory(prefix="eframe-patch-", dir=output.parent) as tmp:
        staging = Path(tmp)
        work_tree = staging / "crate"
        git_dir = staging / "git"
        shutil.copytree(source, work_tree, ignore=shutil.ignore_patterns(".git"))
        (work_tree / ".cargo-checksum.json").unlink(missing_ok=True)

        subprocess.run(
            ["git", "init", "--bare", "--quiet", "--template=", str(git_dir)],
            cwd=staging,
            env=git_env,
            check=True,
        )
        git_apply = [
            "git",
            f"--git-dir={git_dir}",
            f"--work-tree={work_tree}",
            "apply",
            "--ignore-whitespace",
        ]
        for options in (["--check"], [], ["--check", "--reverse"]):
            subprocess.run(
                [*git_apply, *options, str(patch_file)],
                cwd=work_tree,
                env=git_env,
                check=True,
            )
        for file, marker in PATCH_MARKERS.items():
            if marker not in (work_tree / file).read_text(encoding="utf-8"):
                raise ValueError(f"missing expected patch change in {file}: {marker}")

        if output.exists():
            if not force:
                raise FileExistsError(output)
            shutil.rmtree(output)
        # On Windows the staging directory may have owner-only ACLs. Copy into the destination
        # so the published crate inherits normal permissions for Cargo and its compiler wrapper.
        shutil.copytree(work_tree, output)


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
        help="Destination directory (defaults to the demo's ignored .patched-eframe).",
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

    try:
        source = source.resolve(strict=True)
        output = args.output.resolve()
        git_metadata = repo_root / ".git"
        if output == source or output in source.parents or source in output.parents:
            raise ValueError(f"output overlaps the source directory: {output}")
        if output == repo_root or output in repo_root.parents:
            raise ValueError(f"output would replace the repository: {output}")
        if output == git_metadata or git_metadata in output.parents:
            raise ValueError(f"output overlaps repository metadata: {output}")
        if output.exists() and (not args.force or not output.is_dir()):
            raise ValueError(f"output already exists: {output} (use --force to replace a directory)")
        apply_patch(source, output, patch_file, args.force)
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    config = f"patch.crates-io.eframe.path={json.dumps(output.as_posix(), ensure_ascii=False)}"
    quoted_config = "'" + config.replace("'", "''") + "'" if os.name == "nt" else shlex.quote(config)
    print(f"Applied {patch_file.name} cleanly to: {output}")
    print("\nRun the live OS tear-off demo with:")
    print(
        f'  cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml '
        f"--config {quoted_config}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
