"""Drive the root-close smoke through AppKit or an X11 window manager."""

from __future__ import annotations

import argparse
from collections.abc import Callable
from pathlib import Path
import select
import subprocess
import sys
import time


def run_case(binary: Path, close: Callable[[int], None], case: str) -> None:
    with subprocess.Popen([str(binary), case], stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout is not None
            ready, _, _ = select.select([process.stdout], [], [], 15)
            if not ready or process.stdout.readline().strip() != "root-close-ready":
                raise RuntimeError(f"{case}: the root never presented a frame")
            close(process.pid)
            if process.wait(timeout=15):
                raise RuntimeError(f"{case}: root close smoke failed")
            print(process.stdout.read(), end="", flush=True)
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=3)


def close_on_x11(pid: int) -> None:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        inventory = subprocess.check_output(["wmctrl", "-lp"], text=True, timeout=3)
        for line in inventory.splitlines():
            window, _desktop, owner, _host, _title = line.split(maxsplit=4)
            if int(owner) == pid:
                subprocess.run(["wmctrl", "-ic", window], check=True, timeout=3)
                return
        time.sleep(0.05)
    raise RuntimeError("the root never appeared in the X11 window manager")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    cases = ("disabled", "locked", "veto", "deferred-veto", "deferred-allow",
             "auto-allow", "deferred-shutdown")
    if sys.platform == "darwin":
        from editor_docking_macos import Mouse

        mouse = Mouse()

        def close_on_macos(pid: int) -> None:
            windows = mouse.windows(pid, onscreen=True)
            if len(windows) != 1:
                raise RuntimeError("expected one visible root window")
            mouse.close_window(pid, windows[0]["kCGWindowNumber"])

        try:
            for case in cases:
                run_case(binary, close_on_macos, case)
        finally:
            mouse.restore()
    elif sys.platform == "linux":
        for case in cases:
            run_case(binary, close_on_x11, case)
    else:
        parser.error("this profile needs AppKit or an X11 window manager")


if __name__ == "__main__":
    main()
