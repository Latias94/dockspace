"""Exercise tab docking and live tear-off in the native basic example.

Run in an isolated X11 display with a window manager and xdotool. Pass the built
basic executable. Coordinates come from read-only completed-pass diagnostics;
the application checks actual committed tab membership and presentation.
Each case starts a fresh editor and uses only physical mouse input.
The two drain cases also leave/re-enter the client area with primary held, drain
both contained tabs, and resize both surviving dividers from their hit padding.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import ctypes
import ctypes.util
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time

from editor_live_docking import LIVE_CASES, Bounds, Point, Window, run_live_case, wait_for


def xdotool(*arguments: object) -> str:
    return subprocess.check_output(
        ["xdotool", *(str(argument) for argument in arguments)],
        text=True,
        timeout=3,
    ).strip()


Display = ctypes.c_void_p
Xid = ctypes.c_ulong
Int = ctypes.c_int
UInt = ctypes.c_uint
Long = ctypes.c_long
Ptr = ctypes.POINTER


class XWindowAttributes(ctypes.Structure):
    _fields_ = [
        ("x", Int), ("y", Int), ("width", Int), ("height", Int), ("border_width", Int),
        ("depth", Int), ("visual", ctypes.c_void_p), ("root", Xid), ("class", Int),
        ("bit_gravity", Int), ("win_gravity", Int), ("backing_store", Int),
        ("backing_planes", Xid), ("backing_pixel", Xid), ("save_under", Int),
        ("colormap", Xid), ("map_installed", Int), ("map_state", Int), ("all_event_masks", Long),
        ("your_event_mask", Long), ("do_not_propagate_mask", Long), ("override_redirect", Int),
        ("screen", ctypes.c_void_p),
    ]


class XSetWindowAttributes(ctypes.Structure):
    _fields_ = [
        ("background_pixmap", Xid), ("background_pixel", Xid), ("border_pixmap", Xid),
        ("border_pixel", Xid), ("bit_gravity", Int), ("win_gravity", Int), ("backing_store", Int),
        ("backing_planes", Xid), ("backing_pixel", Xid), ("save_under", Int), ("event_mask", Long),
        ("do_not_propagate_mask", Long), ("override_redirect", Int), ("colormap", Xid), ("cursor", Xid),
    ]


class XErrorEvent(ctypes.Structure):
    _fields_ = [
        ("type", Int), ("display", Display), ("resourceid", Xid), ("serial", Xid),
        ("error_code", ctypes.c_ubyte), ("request_code", ctypes.c_ubyte), ("minor_code", ctypes.c_ubyte),
    ]


class LiveX11:
    adopts_in_place = False

    def __init__(self) -> None:
        library = ctypes.util.find_library("X11")
        if library is None:
            raise RuntimeError("the live docking journeys require libX11")
        self.x11 = ctypes.CDLL(library)
        for name, arguments, result in [
            ("XOpenDisplay", [ctypes.c_char_p], Display),
            ("XCloseDisplay", [Display], Int),
            ("XDefaultRootWindow", [Display], Xid),
            ("XSetErrorHandler", [ctypes.c_void_p], ctypes.c_void_p),
            ("XFree", [ctypes.c_void_p], Int),
            ("XSync", [Display, Int], Int),
            ("XGetWindowAttributes", [Display, Xid, Ptr(XWindowAttributes)], Int),
            ("XTranslateCoordinates", [Display, Xid, Xid, Int, Int, Ptr(Int), Ptr(Int), Ptr(Xid)], Int),
            ("XQueryTree", [Display, Xid, Ptr(Xid), Ptr(Xid), Ptr(Ptr(Xid)), Ptr(UInt)], Int),
            ("XQueryPointer", [Display, Xid, Ptr(Xid), Ptr(Xid), Ptr(Int), Ptr(Int),
                               Ptr(Int), Ptr(Int), Ptr(UInt)], Int),
            ("XGetInputFocus", [Display, Ptr(Xid), Ptr(Int)], Int),
            ("XCreateWindow", [Display, Xid, Int, Int, UInt, UInt, UInt, Int, UInt,
                               ctypes.c_void_p, Xid, Ptr(XSetWindowAttributes)], Xid),
            ("XStoreName", [Display, Xid, ctypes.c_char_p], Int),
            ("XMapRaised", [Display, Xid], Int),
            ("XDestroyWindow", [Display, Xid], Int),
        ]:
            function = getattr(self.x11, name)
            function.argtypes = arguments
            function.restype = result
        pointer = dict(line.split("=", 1) for line in xdotool("getmouselocation", "--shell").splitlines())
        self.original = (int(pointer["X"]), int(pointer["Y"]))
        self.held = False
        self.display = self.x11.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError("could not open the X11 display for live docking")
        self.root = self.x11.XDefaultRootWindow(self.display)
        self.error = None
        self.error_handler = ctypes.CFUNCTYPE(Int, Display, Ptr(XErrorEvent))(self._record_error)
        self.previous_error_handler = self.x11.XSetErrorHandler(self.error_handler)

    def _record_error(self, _display, event) -> int:
        error = event.contents
        self.error = error.error_code, error.request_code, error.resourceid
        return 0

    def _check_error(self, *, vanished: bool = False) -> None:
        error, self.error = self.error, None
        if error and (not vanished or error[0] != 3):  # BadWindow when an observed XID retires.
            raise RuntimeError(f"X11 error {error[0]} on request {error[1]} for XID {error[2]}")

    def close(self) -> None:
        try:
            self.release()
            self.move(self.original)
        finally:
            self.x11.XCloseDisplay(self.display)
            self.x11.XSetErrorHandler(self.previous_error_handler)

    def _window(self, window: int) -> Window | None:
        attrs = XWindowAttributes()
        status = self.x11.XGetWindowAttributes(self.display, window, ctypes.byref(attrs))
        self._check_error(vanished=not status)
        if not status:
            return None
        x, y, child = Int(), Int(), Xid()
        translated = self.x11.XTranslateCoordinates(
            self.display, window, self.root, 0, 0, ctypes.byref(x), ctypes.byref(y), ctypes.byref(child),
        )
        self._check_error(vanished=not translated)
        if not translated:
            return None
        return Window(Bounds(x.value, y.value, attrs.width, attrs.height),
                      attrs.map_state == 2, bool(attrs.override_redirect))  # IsViewable

    def window_for_marker(self, pid: int, _log: Path, _viewport: str, winit_id: int) -> int:
        if winit_id not in self.windows(pid):
            raise RuntimeError(f"fixture XID {winit_id} does not belong to process {pid}")
        return winit_id

    def client_point(self, _pid: int, _log: Path, _viewport: str, window: int,
                     x: float, y: float) -> Point:
        observed = self._window(window)
        if observed is None or not observed.visible:
            raise RuntimeError(f"fixture client XID {window} is no longer visible")
        bounds = observed.bounds
        point = (round(bounds.x + x), round(bounds.y + y))
        if not bounds.contains(point):
            raise RuntimeError(f"fixture point {point} lies outside XID {window}'s client area")
        return point

    def windows(self, pid: int) -> dict[int, Window]:
        # Keep unmapped clients in the census to distinguish hiding from destruction.
        search = subprocess.run(["xdotool", "search", "--pid", str(pid)],
                                capture_output=True, text=True, timeout=3)
        if search.returncode == 1 and not search.stdout.strip() and not search.stderr.strip():
            return {}
        search.check_returncode()
        windows = {}
        for number in map(int, search.stdout.split()):
            if (window := self._window(number)) is not None:
                windows[number] = window
        return windows

    def exists(self, _pid: int, window: int) -> bool:
        return self._window(window) is not None

    def screen(self) -> Bounds:
        width, height = map(int, xdotool("getdisplaygeometry").split())
        return Bounds(0, 0, width, height)

    def occupied(self) -> list[Bounds]:
        root, parent, children, count = Xid(), Xid(), Ptr(Xid)(), UInt()
        status = self.x11.XQueryTree(self.display, self.root, ctypes.byref(root), ctypes.byref(parent),
                                     ctypes.byref(children), ctypes.byref(count))
        self._check_error()
        if not status:
            raise RuntimeError("could not enumerate the X11 desktop windows")
        try:
            return [window.bounds for i in range(count.value)
                    if (window := self._window(children[i])) is not None and window.visible]
        finally:
            if children:
                self.x11.XFree(children)

    def focused(self, _pid: int, window: int) -> bool:
        focus, revert = Xid(), Int()
        self.x11.XGetInputFocus(self.display, ctypes.byref(focus), ctypes.byref(revert))
        self._check_error()
        return focus.value == window

    def activate(self, pid: int, window: int) -> None:
        xdotool("windowactivate", "--sync", window)
        wait_for(f"XID {window} to receive key focus", lambda: self.focused(pid, window))

    def hovered(self) -> int | None:
        # Follow the actual X server pointer sprite, including reparenting frames.
        root, child, rx, ry, x, y, mask = Xid(), Xid(), Int(), Int(), Int(), Int(), UInt()
        window = self.root
        for _ in range(32):
            status = self.x11.XQueryPointer(
                self.display, window, ctypes.byref(root), ctypes.byref(child), ctypes.byref(rx),
                ctypes.byref(ry), ctypes.byref(x), ctypes.byref(y), ctypes.byref(mask),
            )
            self._check_error(vanished=not status)
            if not status or root.value != self.root:
                return None
            if not child.value:
                return window if window != self.root else None
            window = child.value
        raise RuntimeError("could not resolve the native X11 pointer window")

    def over_desktop(self) -> bool:
        return self.hovered() is None

    def move(self, point: Point) -> None:
        xdotool("mousemove", round(point[0]), round(point[1]))

    def press(self) -> None:
        xdotool("mousedown", 1)
        self.held = True

    def release(self) -> None:
        if self.held:
            xdotool("mouseup", 1)
            self.held = False

    def escape(self) -> None:
        xdotool("key", "Escape")

    def append_text(self, text: str) -> None:
        xdotool("key", "--clearmodifiers", "ctrl+End")
        xdotool("type", "--clearmodifiers", "--delay", 12, "--", text)

    @contextmanager
    def deactivated(self, pid: int, root: int):
        # On X11 an active pointer grab can outlive keyboard focus. Unmapping
        # the exact source loses the grab while keeping its XID available.
        xdotool("windowunmap", "--sync", root)
        try:
            yield
        finally:
            xdotool("windowmap", "--sync", root)
            self.activate(pid, root)

    @contextmanager
    def foreign_window(self, bounds: Bounds):
        # This display connection is independent of the editor. Bypass the WM for
        # the cover so it stays above the source without requesting keyboard focus.
        attrs = XSetWindowAttributes(background_pixel=0x384D76, override_redirect=True)
        window = self.x11.XCreateWindow(
            self.display, self.root, round(bounds.x), round(bounds.y), round(bounds.width),
            round(bounds.height), 0, 0, 1, None, (1 << 1) | (1 << 9), ctypes.byref(attrs),
        )  # CopyFromParent, InputOutput, CWBackPixel | CWOverrideRedirect
        self.x11.XStoreName(self.display, window, b"Dockspace independent X11 window")
        self.x11.XMapRaised(self.display, window)
        try:
            def mapped():
                actual = self._window(window)
                return actual is not None and actual.visible

            wait_for(f"the independent X11 window {window} to map", mapped)
            yield window
        finally:
            self.x11.XDestroyWindow(self.display, window)
            self.x11.XSync(self.display, 0)
            self._check_error(vanished=True)


def leave_and_return(window: int, x: int, y: int) -> None:
    width, height = map(int, xdotool("getdisplaygeometry").split())
    geometry = dict(
        line.split("=", 1)
        for line in xdotool("getwindowgeometry", "--shell", window).splitlines()
    )
    left, top, right, bottom = (
        int(geometry["X"]), int(geometry["Y"]),
        int(geometry["X"]) + int(geometry["WIDTH"]),
        int(geometry["Y"]) + int(geometry["HEIGHT"]),
    )
    for outside_x, outside_y in ((1, height - 2), (width - 2, height - 2), (1, 1)):
        if not (left <= outside_x < right and top <= outside_y < bottom):
            xdotool("mousemove", outside_x, outside_y)
            time.sleep(0.15)
            xdotool("mousemove", "--window", window, x, y)
            time.sleep(0.15)
            return
    raise RuntimeError("the isolated display needs space outside the editor client area")


def run_case(binary: Path, case: str, artifacts: Path) -> None:
    environment = os.environ | {"EGUI_DOCKSPACE_DOCKING_CASE": case}
    process = subprocess.Popen(
        [str(binary), "--docking-smoke", "--event-log", str(artifacts / f"{case}-events.log")],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
        env=environment,
    )
    assert process.stdout is not None
    lines: queue.Queue[str | None] = queue.Queue()

    def read_output() -> None:
        for line in process.stdout:
            lines.put(line)
        lines.put(None)

    reader = threading.Thread(target=read_output, daemon=True)
    reader.start()
    completed = False
    failed = False
    eof_seen = False
    held = False
    tab_drags = 0
    guide_candidate: tuple[int, int, int] | None = None
    guide_offset = 2
    try:
        deadline = time.monotonic() + (45 if case.startswith("drain-") else 20)
        while time.monotonic() < deadline:
            try:
                line = lines.get(timeout=1)
            except queue.Empty:
                if guide_candidate is not None:
                    # A fresh held motion lets X11 sample hover after queued moves drain.
                    window, x, y = guide_candidate
                    x += guide_offset
                    print(f"{case}: waiting for center guide at ({x}, {y})", flush=True)
                    xdotool("mousemove", "--window", window, x, y)
                    guide_offset = -guide_offset
                continue
            if line is None:
                eof_seen = True
                break
            print(f"{case}: {line}", end="", flush=True)
            failed |= "Native dockspace stopped" in line or "panicked at" in line
            if line.startswith("editor-docking-select-target:"):
                window, x, y = map(int, line.split(":", 1)[1].split())
                xdotool("windowactivate", "--sync", window)
                xdotool("mousemove", "--window", window, x, y)
                xdotool("click", 1)
            elif line.startswith(("editor-docking-ready:", "editor-docking-resize-ready:")):
                is_tab = line.startswith("editor-docking-ready:")
                reenter = is_tab and tab_drags == 0 and case.startswith("drain-")
                tab_drags += int(is_tab)
                window, sx, sy, tx, ty = map(int, line.split(":", 1)[1].split())
                xdotool("windowactivate", "--sync", window)
                xdotool("mousemove", "--window", window, sx, sy)
                time.sleep(0.12)
                xdotool("mousedown", 1)
                held = True
                time.sleep(0.12)
                for step in range(1, 13):
                    x = round(sx + (tx - sx) * step / 12)
                    y = round(sy + (ty - sy) * step / 12)
                    xdotool(
                        "mousemove", "--window", window,
                        x, y,
                    )
                    time.sleep(0.025)
                    if reenter and step == 4:
                        leave_and_return(window, x, y)
                if is_tab:
                    guide_candidate = (window, tx, ty)
                    guide_offset = 2
                else:
                    time.sleep(0.2)
                    xdotool("mouseup", 1)
                    held = False
            elif line.startswith("editor-docking-guide:"):
                if not held or guide_candidate is None:
                    raise RuntimeError("the center guide arrived without a held tab drag")
                window, x, y = map(int, line.split(":", 1)[1].split())
                if window != guide_candidate[0]:
                    raise RuntimeError("the center guide belongs to a different X11 window")
                xdotool("mousemove", "--window", window, x, y)
                time.sleep(0.12)
                xdotool("mouseup", 1)
                held = False
                guide_candidate = None
            elif line.startswith("editor-docking-complete:"):
                completed = True
        if not eof_seen:
            raise RuntimeError(f"actual editor docking timed out for {case}; artifacts={artifacts}")
        status = process.wait(timeout=3)
        if status or not completed or failed:
            raise RuntimeError(
                f"actual editor docking failed for {case}: exit={status}, "
                f"completed={completed}, runtime_failed={failed}; artifacts={artifacts}"
            )
    finally:
        if held:
            try:
                xdotool("mouseup", 1)
            except (OSError, subprocess.SubprocessError) as error:
                print(f"{case}: could not release the mouse during cleanup: {error}", file=sys.stderr)
        try:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=3)
        finally:
            reader.join(timeout=3)
            process.stdout.close()


def main() -> None:
    cases = [
        "outline", "console", "inspector", "preview", "profiler",
        "drain-inspector-first", "drain-preview-first",
        *LIVE_CASES,
    ]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--case", choices=cases, action="append", dest="cases")
    arguments = parser.parse_args()
    if not os.environ.get("DISPLAY"):
        parser.error("an isolated X11 display is required")
    os.environ.pop("WAYLAND_DISPLAY", None)
    os.environ.pop("WAYLAND_SOCKET", None)
    binary = arguments.binary.resolve(strict=True)
    selected = arguments.cases or cases
    artifacts = Path(tempfile.mkdtemp(prefix="dockspace-x11-docking-"))
    print(f"X11 docking artifacts: {artifacts}", flush=True)
    live = None
    try:
        for case in selected:
            if case in LIVE_CASES:
                if live is None:
                    live = LiveX11()
                run_live_case(binary, case, artifacts, live)
            else:
                run_case(binary, case, artifacts)
    finally:
        if live is not None:
            live.close()
    print(f"editor-x11: PASS; {len(selected)} real-input journeys", flush=True)


if __name__ == "__main__":
    main()
