"""Enforce the allowlist for dockspace's normal and build dependency graphs."""

import argparse
import json
import subprocess
import sys
from itertools import combinations
from pathlib import Path
from typing import Optional

ROOT = Path(__file__).resolve().parent.parent
ALLOWED_PACKAGES = frozenset({
    "dockspace", "thiserror", "thiserror-impl", "serde", "serde_core", "serde_derive",
    "serde_json", "proc-macro2", "quote", "syn", "unicode-ident", "itoa", "memchr",
    "ryu", "zmij",
})


def graph_error(output: str) -> Optional[str]:
    packages = {line.split()[0] for line in output.splitlines() if line.strip()}
    if not packages:
        return "cargo tree returned an empty graph"
    unexpected = packages - ALLOWED_PACKAGES
    if unexpected:
        return "unexpected core dependencies: " + ", ".join(sorted(unexpected))
    if "dockspace" not in packages:
        return "cargo tree did not include dockspace"
    return None


def cargo_output(*args: str) -> str:
    return subprocess.run(
        ["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8",
    ).stdout


def check_dependencies() -> int:
    metadata = json.loads(cargo_output("metadata", "--format-version", "1", "--no-deps", "--locked"))
    core = next(package for package in metadata["packages"] if package["name"] == "dockspace")
    features = sorted(core["features"])
    for count in range(len(features) + 1):
        for enabled in combinations(features, count):
            # Cargo exposes `default` as a feature too, so this also visits the default graph.
            flags = ["--no-default-features"]
            if enabled:
                flags.extend(["--features", ",".join(enabled)])
            output = cargo_output(
                "tree", "--package", "dockspace", "--target", "all", "--edges", "normal,build",
                "--prefix", "none", "--format", "{p}", "--locked", *flags,
            )
            error = graph_error(output)
            if error:
                feature_names = ", ".join(enabled) or "no features"
                print(f"Core dependency check failed ({feature_names}): {error}", file=sys.stderr)
                return 1
    print(f"Core dependency boundary passed (normal/build, {2 ** len(features)} feature sets, all targets).")
    return 0


def self_test() -> int:
    allowed = "dockspace v0.4.0\nthiserror v2.0.21\nthiserror-impl v2.0.21 (proc-macro)\nsyn v3.0.10 (*)\n"
    cases = [(allowed, None), ("", "empty graph"), (" \n\t", "empty graph")]
    for package in ("tokio", "windows-sys", "dockspace_os", "egui"):
        cases.append((allowed + f"{package} v1.0.0\n", package))
    for output, expected_error in cases:
        error = graph_error(output)
        if (expected_error is None and error is not None) or (
            expected_error is not None and (error is None or expected_error not in error)
        ):
            print(
                f"Dependency check self-test failed for {output!r}: "
                f"got {error!r}, expected {expected_error!r}",
                file=sys.stderr,
            )
            return 1
    print("Core dependency check self-test passed.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="check the graph validator without Cargo")
    if parser.parse_args().self_test:
        return self_test()
    try:
        return check_dependencies()
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Core dependency check could not run Cargo: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
