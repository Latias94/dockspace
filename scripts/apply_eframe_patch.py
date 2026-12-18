#!/usr/bin/env python3
"""Apply the eframe 0.38.1 viewport handles patch to a local crate copy (Python 3.11+).

Usage:
    python3 scripts/apply_eframe_patch.py --output <dir>
    python3 scripts/apply_eframe_patch.py --source <eframe-0.38.1-dir> --output <dir>
    python3 scripts/apply_eframe_patch.py --self-test

This script never modifies Cargo's global registry cache or the root workspace Cargo.lock.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

CRATE_NAME = "eframe"
CRATE_VERSION = "0.38.1"
EFRAME_DIR_NAME = f"{CRATE_NAME}-{CRATE_VERSION}"
MARKER_FILE = ".dockspace-eframe-patch.json"
MARKER_IDENTITY = {
    "generator": "dockspace.apply_eframe_patch",
    "crate": CRATE_NAME,
    "version": CRATE_VERSION,
}
PATCH_MARKERS = {
    "src/epi.rs": "pub fn with_viewport_window<R>(",
    "src/native/epi_integration.rs": "viewport_windows: Arc::new(",
    "src/native/glow_integration.rs": "glutin.viewport_windows = Arc::clone(",
    "src/native/wgpu_integration.rs": "viewport_windows: Arc::clone(&integration.frame.viewport_windows)",
}


def cargo_registry() -> Path:
    return Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry"


def find_cached_eframe() -> Path | None:
    registry_src = cargo_registry() / "src"
    if not registry_src.is_dir():
        return None
    for index_dir in sorted(registry_src.iterdir()):
        candidate = index_dir / EFRAME_DIR_NAME
        if (candidate / "Cargo.toml").is_file():
            return candidate
    return None


def non_link_stat(path: Path) -> os.stat_result:
    info = path.lstat()
    # lstat exposes junctions as reparse points even on Python without os.path.isjunction.
    if stat.S_ISLNK(info.st_mode) or (
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    ):
        raise ValueError(f"symlink, junction, or other reparse point is unsafe: {path}")
    return info


def checked_output_path(raw: Path) -> Path:
    if raw.anchor and not raw.is_absolute():
        raise ValueError(f"use a fully qualified or relative output path: {raw}")
    raw = Path.cwd() / raw
    # Preserve '..' while walking the supplied path so it cannot conceal a link.
    for component in (*reversed(raw.parents), raw):
        try:
            non_link_stat(component)
        except FileNotFoundError:
            pass
    return raw.resolve()


def regular_text(path: Path) -> str:
    if not stat.S_ISREG(non_link_stat(path).st_mode):
        raise ValueError(f"expected a regular file: {path}")
    return path.read_text(encoding="utf-8")


def check_eframe_manifest(directory: Path, version: str = CRATE_VERSION) -> None:
    manifest = directory / "Cargo.toml"
    package = tomllib.loads(regular_text(manifest)).get("package")
    if not isinstance(package, dict) or (
        package.get("name"), package.get("version")
    ) != (CRATE_NAME, version):
        raise ValueError(f"expected package {CRATE_NAME} {version} in {manifest}")


def check_generated_crate(directory: Path) -> None:
    marker = directory / MARKER_FILE
    try:
        data = json.loads(regular_text(marker))
        version = data.get("version") if isinstance(data, dict) else None
        if (
            not isinstance(version, str)
            or not re.fullmatch(r"0\.38\.[0-9]+", version)
            or data.get("generator") != MARKER_IDENTITY["generator"]
            or data.get("crate") != CRATE_NAME
        ):
            raise ValueError(f"invalid generator, crate or version in {marker}")
        digest = data.get("patch_sha256")
        # Allow earlier revisions of the patch so --force can upgrade them.
        if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
            raise ValueError(f"invalid patch SHA-256 in {marker}")
        check_eframe_manifest(directory, version)
    except (OSError, ValueError) as exc:
        raise ValueError(f"refusing to replace {directory} without a valid {MARKER_FILE} "
                         f"and matching Cargo.toml ({exc})") from exc


def check_output(output: Path, force: bool) -> bool:
    if checked_output_path(output) != output:
        raise ValueError(f"output path changed: {output}")
    try:
        info = non_link_stat(output)
    except FileNotFoundError:
        return False
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError(f"output exists and is not a directory: {output}")
    if not force:
        raise FileExistsError(f"output already exists: {output} (use --force for generated output)")
    check_generated_crate(output)
    return True


def remove_sibling_tree(path: Path, parent: Path) -> None:
    if checked_output_path(path) != path or path.parent != parent:
        raise ValueError(f"refusing to remove directory outside {parent}: {path}")
    shutil.rmtree(path)


def publish(staging: Path, output: Path, backup: Path, force: bool) -> None:
    lock = output.with_name(f".{output.name}.patch-lock")
    try:
        lock.mkdir()
    except FileExistsError as exc:
        raise FileExistsError(f"another patch publication holds {lock}") from exc

    try:
        had_output = check_output(output, force)
        if had_output:
            output.rename(backup)
        try:
            staging.rename(output)
        except BaseException as publish_error:
            if had_output:
                try:
                    backup.rename(output)
                except OSError as rollback_error:
                    raise RuntimeError(f"could not publish {output} or restore its previous contents. "
                                       f"The backup is at {backup} ({rollback_error})") from publish_error
            raise
        if had_output:
            check_generated_crate(backup)
            remove_sibling_tree(backup, output.parent)
    finally:
        lock.rmdir()


def apply_patch(source: Path, output: Path, patch_file: Path, force: bool) -> Path:
    output = checked_output_path(output)
    source = source.resolve(strict=True)
    if output == source or output in source.parents or source in output.parents:
        raise ValueError(f"output overlaps the source directory: {output}")
    registry = cargo_registry().resolve()
    if output == registry or registry in output.parents:
        raise ValueError(f"output is inside the Cargo registry cache: {output}")
    repo = Path(__file__).resolve().parent.parent
    if output == repo or output in repo.parents:
        raise ValueError(f"output would replace the repository: {output}")
    git_metadata = repo / ".git"
    if output == git_metadata or git_metadata in output.parents:
        raise ValueError(f"output overlaps repository metadata: {output}")

    check_output(output, force)
    check_eframe_manifest(source)
    patch_bytes = patch_file.read_bytes()
    marker = {**MARKER_IDENTITY, "patch_sha256": hashlib.sha256(patch_bytes).hexdigest()}
    # Match the registry's LF source even if the patch was checked out with CRLF.
    patch_input = patch_bytes.replace(b"\r\n", b"\n")

    output.parent.mkdir(parents=True, exist_ok=True)
    # A separate Git directory keeps apply rooted at the crate, even inside a worktree.
    git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    with tempfile.TemporaryDirectory(prefix=".eframe-patch-", dir=output.parent) as tmp:
        git_dir = Path(tmp)
        staging = git_dir.with_name(f"{git_dir.name}-crate")
        backup = git_dir.with_name(f"{git_dir.name}-backup")
        # Use a sibling of the private Git directory so the crate inherits the output parent's ACL.
        staging.mkdir()
        try:
            shutil.copytree(
                source, staging, dirs_exist_ok=True,
                ignore=shutil.ignore_patterns(".git", ".cargo-checksum.json", MARKER_FILE),
            )
            subprocess.run(
                ["git", "init", "--bare", "--quiet", "--template=", str(git_dir)],
                cwd=output.parent, env=git_env, check=True,
            )
            git_apply = ["git", f"--git-dir={git_dir}", f"--work-tree={staging}", "apply"]
            for options in (["--check"], [], ["--check", "--reverse"]):
                subprocess.run(
                    [*git_apply, *options, "-"], input=patch_input,
                    cwd=staging, env=git_env, check=True,
                )
            for file, expected in PATCH_MARKERS.items():
                if expected not in (staging / file).read_text(encoding="utf-8"):
                    raise ValueError(f"missing expected patch change in {file}: {expected}")
            check_eframe_manifest(staging)
            (staging / MARKER_FILE).write_text(json.dumps(marker, indent=2) + "\n", encoding="utf-8")
            publish(staging, output, backup, force)
        finally:
            if staging.exists():
                remove_sibling_tree(staging, output.parent)
    return output


def self_test() -> int:
    import unittest
    from unittest.mock import patch

    class PatchTests(unittest.TestCase):
        def setUp(self):
            temporary = tempfile.TemporaryDirectory(prefix="eframe-patch-test-")
            self.addCleanup(temporary.cleanup)
            self.root = Path(temporary.name).resolve()
            self.source = self.root / "source"
            self.output = self.root / "output"
            self.patch_file = self.root / "fixture.patch"
            self.source.mkdir()
            (self.source / "Cargo.toml").write_text(
                '[package]\nname = "eframe"\nversion = "0.38.1"\n', encoding="utf-8",
            )
            diff = []
            for name, expected in PATCH_MARKERS.items():
                file = self.source / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(b"upstream\n")
                diff.extend([f"--- a/{name}", f"+++ b/{name}", "@@ -1 +1,2 @@", " upstream", f"+{expected}"])
            self.patch_file.write_bytes(("\n".join(diff) + "\n").encode())

        def run_patch(self, force=False, output=None):
            return apply_patch(self.source, output or self.output, self.patch_file, force)

        def mark_old_output(self):
            self.output.mkdir()
            shutil.copyfile(self.source / "Cargo.toml", self.output / "Cargo.toml")
            (self.output / MARKER_FILE).write_text(
                json.dumps({**MARKER_IDENTITY, "patch_sha256": "0" * 64}), encoding="utf-8",
            )
            old_file = self.output / "previous.txt"
            old_file.write_text("working output", encoding="utf-8")
            return old_file

        def assert_no_staging_files(self):
            self.assertEqual(set(self.root.iterdir()), {self.source, self.output, self.patch_file})

        def symlink(self, link, target, *, directory=False):
            try:
                link.symlink_to(target, target_is_directory=directory)
            except (NotImplementedError, OSError) as exc:
                if isinstance(exc, NotImplementedError) or getattr(exc, "winerror", None) == 1314:
                    self.skipTest(f"symlinks unavailable: {exc}")
                raise

        def test_refuses_unmarked_output_even_with_force(self):
            shutil.copytree(self.source, self.output)
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                self.run_patch(force=True)
            self.assertTrue((self.output / "Cargo.toml").is_file())
            self.assert_no_staging_files()

        def test_refuses_invalid_marker(self):
            old_file = self.mark_old_output()
            marker = self.output / MARKER_FILE
            for change in ({"generator": "other"}, {"crate": "other"}, {"version": "0.37.0"},
                           {"patch_sha256": "z" * 64}, {"patch_sha256": None}):
                with self.subTest(change=change):
                    marker.write_text(json.dumps({**MARKER_IDENTITY, "patch_sha256": "0" * 64, **change}),
                                      encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "refusing to replace"):
                        self.run_patch(force=True)
                    self.assertEqual(old_file.read_text(), "working output")
            marker.write_text("{", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                self.run_patch(force=True)
            self.assert_no_staging_files()

        def test_requires_package_identity_in_manifest(self):
            old_file = self.mark_old_output()
            manifest = self.output / "Cargo.toml"
            for content in ('[package]\nname = "other"\nversion = "0.38.1"\n[metadata]\nname = "eframe"',
                            '[package]\nname = "eframe"\nversion = "0.37.0"',
                            '[package]\nname = "eframe"\nversion = "0.38.1"\ninvalid'):
                with self.subTest(content=content):
                    manifest.write_text(content, encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "matching Cargo.toml"):
                        self.run_patch(force=True)
                    self.assertEqual(old_file.read_text(), "working output")

        def test_force_upgrades_0380_output(self):
            old_file = self.mark_old_output()
            marker = self.output / MARKER_FILE
            data = json.loads(marker.read_text())
            marker.write_text(json.dumps({**data, "version": "0.38.0"}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "matching Cargo.toml"):
                self.run_patch(force=True)
            manifest = self.output / "Cargo.toml"
            manifest.write_text(manifest.read_text().replace("0.38.1", "0.38.0"), encoding="utf-8")
            self.run_patch(force=True)
            self.assertFalse(old_file.exists())
            self.assertEqual(json.loads(marker.read_text())["version"], "0.38.1")
            check_eframe_manifest(self.output)
            self.assert_no_staging_files()

        def test_requires_force_for_marked_output(self):
            old_file = self.mark_old_output()
            with self.assertRaisesRegex(FileExistsError, "--force"):
                self.run_patch()
            self.assertEqual(old_file.read_text(), "working output")

        def test_fresh_publish_and_valid_marked_replacement(self):
            self.assertEqual(self.run_patch(), self.output)
            old_file = self.output / "previous.txt"
            old_file.write_text("working output", encoding="utf-8")
            self.patch_file.write_bytes(self.patch_file.read_bytes().replace(b"\n", b"\r\n"))
            self.assertEqual(self.run_patch(force=True), self.output)
            self.assertFalse(old_file.exists())
            self.assertEqual(json.loads((self.output / MARKER_FILE).read_text()), {
                **MARKER_IDENTITY,
                "patch_sha256": hashlib.sha256(self.patch_file.read_bytes()).hexdigest(),
            })
            for name, expected in PATCH_MARKERS.items():
                self.assertEqual((self.output / name).read_text(), f"upstream\n{expected}\n")
            self.assert_no_staging_files()

        def test_refuses_leaf_dangling_and_ancestor_symlinks(self):
            old_file = self.mark_old_output()
            link = self.root / "alias"
            self.symlink(link, self.output, directory=True)
            dangling = self.root / "dangling"
            self.symlink(dangling, self.root / "missing", directory=True)
            for output in (link, dangling, link / "nested" / "output", link / ".." / self.output.name):
                with self.subTest(output=output), self.assertRaisesRegex(ValueError, "symlink|junction"):
                    self.run_patch(force=True, output=output)
            self.assertEqual(old_file.read_text(), "working output")
            self.assertFalse((self.output / "nested").exists())

        def test_refuses_symlinked_marker_and_manifest(self):
            self.mark_old_output()
            for name in (MARKER_FILE, "Cargo.toml"):
                original = self.output / name
                moved = self.root / name
                original.rename(moved)
                self.symlink(original, moved)
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "symlink|junction"):
                    self.run_patch(force=True)
                original.unlink()
                moved.rename(original)

        @unittest.skipUnless(os.name == "nt", "Windows junctions")
        def test_refuses_leaf_and_ancestor_junctions(self):
            old_file = self.mark_old_output()
            junction = self.root / "junction"
            subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/j", "junction", "output"],
                           cwd=self.root, capture_output=True, check=True)
            self.addCleanup(junction.rmdir)
            for output in (junction, junction / "nested" / "output", junction / ".." / self.output.name):
                with self.subTest(output=output), self.assertRaisesRegex(ValueError, "symlink|junction"):
                    self.run_patch(force=True, output=output)
            self.assertEqual(old_file.read_text(), "working output")

        def test_copy_failure_preserves_output(self):
            old_file = self.mark_old_output()
            def fail_copy(_source, staging, **_kwargs):
                (staging / "partial").touch()
                raise OSError("simulated copy failure")
            with patch.object(shutil, "copytree", side_effect=fail_copy):
                with self.assertRaisesRegex(OSError, "simulated copy failure"):
                    self.run_patch(force=True)
            self.assertEqual(old_file.read_text(), "working output")
            self.assert_no_staging_files()

        def test_patch_failure_preserves_output(self):
            old_file = self.mark_old_output()
            self.patch_file.write_bytes(b"invalid patch\n")
            with self.assertRaises(subprocess.CalledProcessError):
                self.run_patch(force=True)
            self.assertEqual(old_file.read_text(), "working output")
            self.assert_no_staging_files()

        def test_failed_final_rename_rolls_back(self):
            old_file = self.mark_old_output()
            real_rename = Path.rename
            def fail_swap(path, target):
                if target == self.output and path.name.endswith("-crate"):
                    raise OSError("simulated swap failure")
                return real_rename(path, target)
            with patch.object(Path, "rename", fail_swap):
                with self.assertRaisesRegex(OSError, "simulated swap failure"):
                    self.run_patch(force=True)
            self.assertEqual(old_file.read_text(), "working output")
            self.assert_no_staging_files()

        def test_failed_rollback_leaves_the_backup_intact(self):
            self.mark_old_output()
            real_rename = Path.rename
            def fail_swap_and_rollback(path, target):
                if target == self.output:
                    raise OSError("simulated rename failure")
                return real_rename(path, target)
            with patch.object(Path, "rename", fail_swap_and_rollback):
                with self.assertRaisesRegex(RuntimeError, "The backup is at"):
                    self.run_patch(force=True)
            self.assertFalse(self.output.exists())
            backups = list(self.root.glob(".eframe-patch-*-backup"))
            self.assertEqual(len(backups), 1)
            self.assertEqual((backups[0] / "previous.txt").read_text(), "working output")
            check_generated_crate(backups[0])

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(PatchTests)
    return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    patch_file = repo_root / "patches" / "eframe-0.38-viewport-handles.patch"
    parser = argparse.ArgumentParser(
        description="Copy crates.io eframe 0.38.1 and apply the secondary viewport handle patch."
    )
    parser.add_argument(
        "--source", type=Path,
        help="Path to an unpacked eframe-0.38.1 directory (defaults to Cargo registry cache).",
    )
    parser.add_argument(
        "--output", type=Path,
        default=repo_root / "integration" / "eframe-multiview-demo" / ".patched-eframe",
        help="Destination directory (defaults to the demo's ignored .patched-eframe).",
    )
    parser.add_argument("--force", action="store_true", help="Replace previously generated output.")
    parser.add_argument("--self-test", action="store_true", help="Run the patch script's regression tests.")
    args = parser.parse_args()
    if args.self_test:
        return self_test()

    source = args.source or find_cached_eframe()
    if source is None:
        print(
            "error: could not locate eframe-0.38.1 in Cargo registry cache.\n"
            "Run `cargo fetch` in the workspace first or pass --source <path-to-eframe-0.38.1>.",
            file=sys.stderr,
        )
        return 1
    try:
        output = apply_patch(source, args.output, patch_file, args.force)
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    config = f"patch.crates-io.eframe.path={json.dumps(output.as_posix(), ensure_ascii=False)}"
    quoted_config = "'" + config.replace("'", "''") + "'" if os.name == "nt" else shlex.quote(config)
    print(f"Applied {patch_file.name} cleanly to: {output}")
    print("\nRun the live OS tear-off demo with:")
    print(
        f"  cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml "
        f"--config {quoted_config}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
