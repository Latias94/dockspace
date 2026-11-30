"""Drive two single-pane managed-child drags through AppKit or X11 input.

Pass the built egui-native-smoke binary. The live fixture reports presented
receivers and committed layout. Each platform independently reports which
native windows move, receive input, remain in place, and retire.
"""

from __future__ import annotations

import argparse
import ctypes
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from editor_docking_macos import MacOSDesktop, Mouse, cg_bounds, matches_client_frame
from editor_docking_x11 import Int, LiveX11, Ptr, UInt, Xid, xdotool
from editor_live_docking import Bounds, Point, Window, run_live_fixture, wait_for


CASES = ("live-moving-child-redock", "live-moving-child-escape")


def calibrated_point(point: Point, reported_origin: Point, current: Bounds) -> Point:
    x, y = point
    left, top = reported_origin
    # The widget and reported origin come from one presented pass. Apply that
    # client-local offset to the window's current desktop origin.
    calibrated = (current.x + (x - left), current.y + (y - top))
    if not current.contains(calibrated):
        raise RuntimeError(f"calibrated point {calibrated} is outside the client {current}")
    return calibrated


class MovingChildMacOS(MacOSDesktop):
    platform = "macOS"

    def __init__(self, artifacts: Path) -> None:
        super().__init__(Mouse(), artifacts, needs_helper=False)

    def close(self) -> None:
        self.mouse.restore()

    def fixture_window(self, pid: int, _winit_id: int, client: Bounds) -> int:
        frame = (client.x, client.y, client.x + client.width, client.y + client.height)

        def observe():
            numbers = [window["kCGWindowNumber"] for window in self.mouse.windows(pid, onscreen=True)
                       if matches_client_frame(cg_bounds(window), frame)]
            return numbers[0] if len(numbers) == 1 else None

        return wait_for(f"the unique managed CGWindow with client frame {frame}", observe)

    def focus_child(self, pid: int, child: int, client: Bounds) -> None:
        self.mouse.activate(pid)
        if not self.focused(pid, child):
            self.move((client.x + client.width / 2, client.y + client.height / 2))
            wait_for("the exposed Child content", lambda: self.hovered() == child)
            self.press()
            self.release()
        wait_for("the Child to receive native key focus", lambda: self.focused(pid, child))

    def client_bounds(self, reported: Bounds, _observed: Window) -> Bounds:
        # The matched CoreGraphics window bounds include the title bar.
        return reported

    def frame_bounds(self, _window: int, observed: Window) -> Bounds:
        return observed.bounds

    def focus_witness(self, pid: int, _child: int) -> Bounds | None:
        return self.mouse.focused_bounds(pid)

    def pointer_location(self) -> Point:
        point = self.mouse.pointer_location()
        return point.x, point.y

    def pointer_passes_child(self, _child: int) -> bool:
        return self.over_desktop()


class MovingChildX11(LiveX11):
    platform = "X11"

    def fixture_window(self, pid: int, winit_id: int, reported: Bounds) -> int:
        def observe():
            window = self.windows(pid).get(winit_id)
            if window is not None and window.visible and not window.provisional:
                return window
            return None

        # An initial placement can be reconfigured after the first presented frame.
        window = wait_for(f"visible managed XID {winit_id} owned by PID {pid}", observe)
        print(f"X11 XID {winit_id}: presented client={reported}; live client={window.bounds}",
              flush=True)
        return winit_id

    def focus_child(self, pid: int, child: int, _reported: Bounds) -> None:
        self.activate(pid, child)

    def client_bounds(self, _reported: Bounds, observed: Window) -> Bounds:
        return observed.bounds

    def retirement_windows(self, root: int, child: int) -> dict[int, Window]:
        # PID searches can race with Child destruction while walking the tree.
        # Read the original Root after checking whether the original Child exists.
        return {xid: window for xid in (child, root) if (window := self._window(xid)) is not None}

    def frame_bounds(self, window: int, observed: Window) -> Bounds | None:
        result = subprocess.run(["xprop", "-id", str(window), "_NET_FRAME_EXTENTS"],
                                text=True, capture_output=True, timeout=3)
        extents = re.fullmatch(r"_NET_FRAME_EXTENTS\(CARDINAL\) = (\d+), (\d+), (\d+), (\d+)",
                               result.stdout.strip())
        if result.returncode or extents is None:
            # The WM can withdraw its frame between the census and this query.
            current = self._window(window)
            if current is None or not current.visible:
                return None
            result.check_returncode()
            raise RuntimeError(f"XID {window} needs EWMH frame extents: {result.stdout.strip()}")
        left, right, top, bottom = map(int, extents.groups())
        client = observed.bounds
        return Bounds(client.x - left, client.y - top,
                      client.width + left + right, client.height + top + bottom)

    def focus_witness(self, pid: int, child: int) -> int | None:
        return child if self.focused(pid, child) else None

    def pointer_location(self) -> Point:
        pointer = dict(line.split("=", 1) for line in xdotool("getmouselocation", "--shell").splitlines())
        return int(pointer["X"]), int(pointer["Y"])

    def pointer_with_primary(self) -> tuple[Point, bool]:
        root, child, rx, ry, x, y, mask = Xid(), Xid(), Int(), Int(), Int(), Int(), UInt()
        status = self.x11.XQueryPointer(
            self.display, self.root, ctypes.byref(root), ctypes.byref(child), ctypes.byref(rx),
            ctypes.byref(ry), ctypes.byref(x), ctypes.byref(y), ctypes.byref(mask),
        )
        self._check_error()
        if not status or root.value != self.root:
            raise RuntimeError("could not query the pointer on the fixture's X11 screen")
        return (rx.value, ry.value), bool(mask.value & (1 << 8))  # Button1Mask

    def frame_xid(self, window: int) -> int | None:
        # Openbox can wrap an input-transparent client in its own input windows.
        for _ in range(16):
            root, parent, children, count = Xid(), Xid(), Ptr(Xid)(), UInt()
            status = self.x11.XQueryTree(self.display, window, ctypes.byref(root), ctypes.byref(parent),
                                         ctypes.byref(children), ctypes.byref(count))
            try:
                self._check_error(vanished=not status)
                if not status or root.value != self.root:
                    return None
                if parent.value == self.root:
                    return window
                window = parent.value
            finally:
                if children:
                    self.x11.XFree(children)
        raise RuntimeError("could not resolve the top-level X11 frame")

    def pointer_passes_child(self, child: int) -> bool:
        hovered = self.hovered()
        if hovered is None:
            return True
        if hovered == child:
            return False
        frame = self.frame_xid(child)
        # The WM frame can still be hit after the moving client reaches the pointer.
        return frame is not None and self.frame_xid(hovered) == frame


def run_case(case: str, pid: int, desktop: MovingChildMacOS | MovingChildX11, marker,
             expected_scale: float | None) -> None:
    root_id, root_scale, rx0, ry0, rx1, ry1, child_id, child_scale, cx0, cy0, cx1, cy1, sx, sy = (
        marker("ready", timeout=25).split()
    )
    left, top, right, bottom = map(float, (rx0, ry0, rx1, ry1))
    reported_root = Bounds(left, top, right - left, bottom - top)
    left, top, right, bottom = map(float, (cx0, cy0, cx1, cy1))
    reported_child = Bounds(left, top, right - left, bottom - top)
    scales = (float(root_scale), float(child_scale))
    if expected_scale is not None and scales != (expected_scale, expected_scale):
        raise RuntimeError(f"expected native scale {expected_scale} on both windows, observed {scales}")

    root = desktop.fixture_window(pid, int(root_id), reported_root)
    child = desktop.fixture_window(pid, int(child_id), reported_child)
    if root == child or root_id == child_id:
        raise RuntimeError("Root and Child must be two distinct managed windows")

    desktop.focus_child(pid, child, reported_child)
    baseline = desktop.windows(pid)
    if set(baseline) != {root, child} or any(not window.visible or window.provisional
                                            for window in baseline.values()):
        raise RuntimeError(f"expected exactly two visible managed windows, got {baseline}")
    original = baseline[child]
    original_root_frame = desktop.frame_bounds(root, baseline[root])
    original_child_frame = desktop.frame_bounds(child, original)
    original_focus = desktop.focus_witness(pid, child)
    if original_root_frame is None or original_child_frame is None or original_focus is None:
        raise RuntimeError("could not capture both frames and the Child's native key focus")
    root_client = desktop.client_bounds(reported_root, baseline[root])
    child_client = desktop.client_bounds(reported_child, original)
    source = calibrated_point((float(sx), float(sy)), (reported_child.x, reported_child.y), child_client)
    print(f"{case}: native scales={scales} root={root} child={child} client={child_client} "
          f"frame={original_child_frame} tab={source} focus={original_focus}", flush=True)

    def windows(*, retiring: bool = False) -> dict[int, Window]:
        if retiring and isinstance(desktop, MovingChildX11):
            actual = desktop.retirement_windows(root, child)
        else:
            actual = desktop.windows(pid)
        if actual.get(root) != baseline[root] or actual.keys() - {root, child}:
            raise RuntimeError(f"the original Root changed or an unexpected window appeared: {actual}")
        if desktop.frame_bounds(root, actual[root]) != original_root_frame:
            raise RuntimeError(f"the original Root {root} changed frame geometry")
        return actual

    def managed_child() -> Window:
        current = windows().get(child)
        if current is None or not current.visible or current.provisional:
            raise RuntimeError(f"the held drag lost its visible managed Child {child}: {current}")
        return current

    def pointer_at(point: Point) -> bool:
        x, y = desktop.pointer_location()
        return abs(x - point[0]) <= 1 and abs(y - point[1]) <= 1

    def pointer_over(point: Point, window: int) -> bool:
        return pointer_at(point) and desktop.hovered() == window

    def waypoint_observation() -> str:
        hovered = desktop.hovered()
        observed = desktop.windows(pid).get(child)
        frame = desktop.frame_bounds(child, observed) if observed is not None else None
        if isinstance(desktop, MovingChildX11):
            pointer, primary_down = desktop.pointer_with_primary()
            child_frame_xid = desktop.frame_xid(child) if observed is not None else None
            hover_frame_xid = desktop.frame_xid(hovered) if hovered is not None else None
            native = (f" primary_down={primary_down} child_frame_xid={child_frame_xid} "
                      f"hover_frame_xid={hover_frame_xid}")
        else:
            pointer = desktop.pointer_location()
            native = ""
        return (f"observed_child={observed} observed_frame={frame} "
                f"actual_pointer={pointer} hover={hovered}{native}")

    # Step left out of each preceding frame. Equal steps exercise X11 motion
    # deduplication when the desktop position changes but the Child-local position repeats.
    y = round(max(frame.y + frame.height for frame in (original_root_frame, original_child_frame)) + 54)
    start_x = round(original_root_frame.x + 320)
    path = tuple((start_x - 96 * step, y) for step in range(3))
    screen = desktop.screen()
    occupied = desktop.occupied()
    if any(not screen.contains(point) or any(rect.contains(point) for rect in occupied)
           for point in path):
        raise RuntimeError(f"the dedicated display needs an exposed desktop lane at {path}")

    desktop.move(source)
    wait_for("the presented Child tab under the pointer", lambda: pointer_over(source, child))
    time.sleep(0.12)
    if managed_child() != original or desktop.frame_bounds(child, original) != original_child_frame:
        raise RuntimeError("the Child changed geometry before the tested press")
    desktop.press()
    time.sleep(0.12)
    desktop.move((source[0], source[1] + 24))  # Cross the threshold inside the source client.
    time.sleep(0.12)

    outside_bounds, previous_child = original_child_frame, original
    previous_local = None
    for index, point in enumerate(path):
        started = time.monotonic()
        expected_origin = None
        if index:
            expected_origin = (outside_bounds.x + point[0] - path[index - 1][0], outside_bounds.y)
        local = None
        if isinstance(desktop, MovingChildX11):
            local = (point[0] - previous_child.bounds.x, point[1] - previous_child.bounds.y)

        def followed():
            observed = managed_child()
            current = desktop.frame_bounds(child, observed)
            if current is None or current == original_child_frame or not current.contains(point):
                return None
            if not pointer_at(point) or not desktop.pointer_passes_child(child):
                return None
            if expected_origin is not None and (
                abs(current.x - expected_origin[0]) > 2 or abs(current.y - expected_origin[1]) > 2
            ):
                return None
            return current, observed

        try:
            if outside_bounds.contains(point):
                raise RuntimeError("the next desktop waypoint is inside the preceding Child frame")
            desktop.move(point)
            outside_bounds, previous_child = wait_for(
                f"Child {child} to follow the held pointer to {point}", followed,
            )
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            elapsed = time.monotonic() - started
            try:
                observation = waypoint_observation()
            except (OSError, RuntimeError, subprocess.SubprocessError) as diagnostic_error:
                observation = f"OS observation failed: {diagnostic_error}"
            raise RuntimeError(
                f"waypoint {index + 1}/{len(path)} for Child {child} failed after {elapsed:.3f}s: "
                f"requested_pointer={point} previous_frame={outside_bounds} "
                f"previous_client={previous_child.bounds} expected_frame_origin={expected_origin} "
                f"target_client_offset={local} previous_target_client_offset={previous_local}; "
                f"{observation}"
            ) from error
        previous_local = local
        print(f"{case}: held pointer={point} moved Child={outside_bounds}", flush=True)

    if case == "live-moving-child-redock":
        def still_at_last_outside_bounds() -> None:
            current = desktop.frame_bounds(child, managed_child())
            if current != outside_bounds:
                raise RuntimeError(f"Child snapped during held Root hover: {outside_bounds} -> {current}")

        center = (root_client.x + root_client.width / 2, root_client.y + root_client.height / 2)
        ingress = (center[0] + 28, center[1])
        desktop.move(ingress)
        wait_for("Root under the held pointer", lambda: pointer_over(ingress, root))
        desktop.move(center)
        guide_window, gx, gy, *guide_origin = marker("guide", check=still_at_last_outside_bounds).split()
        if guide_window != root_id:
            raise RuntimeError("the presented merge guide must belong to the original Root")
        # Older binaries only publish the Root origin in the ready marker.
        left, top = map(float, guide_origin) if guide_origin else (reported_root.x, reported_root.y)
        guide = calibrated_point((float(gx), float(gy)), (left, top), root_client)
        desktop.move(guide)
        wait_for("the Root merge guide under the held pointer", lambda: pointer_over(guide, root))
        marker("preview", check=still_at_last_outside_bounds)
        until = time.monotonic() + 0.24
        while time.monotonic() < until:
            still_at_last_outside_bounds()
            time.sleep(0.02)
        if not pointer_over(guide, root):
            raise RuntimeError("the real pointer left the Root merge guide before release")
        desktop.release()

        def retiring() -> bool:
            current = windows(retiring=True).get(child)
            if current is not None and current.visible:
                frame = desktop.frame_bounds(child, current)
                if frame is not None and frame != outside_bounds:
                    raise RuntimeError(f"Child jumped before retirement: {outside_bounds} -> {frame}")
            return current is None

        marker("complete", check=retiring)

        def retired() -> bool:
            child_missing = retiring()
            if isinstance(desktop, MovingChildX11):
                return child_missing
            return not desktop.exists(pid, child)

        wait_for(f"destruction of the exact managed Child {child}, with Root {root} intact", retired)
        print(f"{case}: matched exact Child retirement for {child}", flush=True)
    else:
        desktop.escape()

        def restored():
            current = managed_child()
            return (current == original and desktop.frame_bounds(child, current) == original_child_frame
                    and desktop.focus_witness(pid, child) == original_focus)

        wait_for(f"Escape to restore exact native geometry and key focus on Child {child} before mouse-up",
                 restored)
        # Deliver the tail to the very same Child after its hit testing returns.
        desktop.move(source)
        wait_for("the original Child to receive pointer input again", lambda: pointer_over(source, child))
        time.sleep(0.12)
        desktop.release()
        marker("complete")
        if not restored():
            raise RuntimeError("the late pointer release changed the restored Child")
        print(f"{case}: same Child {child} still at exact original bounds after mouse-up", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="built egui-native-smoke executable")
    parser.add_argument("--case", choices=CASES, action="append", dest="cases")
    parser.add_argument("--expect-native-scale", type=float, help="require this scale on both windows")
    args = parser.parse_args()
    if sys.platform not in ("darwin", "linux"):
        parser.error("this profile needs AppKit or an isolated Linux X11 display")
    if sys.platform == "linux":
        if not os.environ.get("DISPLAY"):
            parser.error("provide an isolated X11 DISPLAY with Openbox and XTEST")
        if args.expect_native_scale not in (None, 1.0):
            parser.error("the X11 geometry profile uses native scale 1")
        os.environ["WINIT_X11_SCALE_FACTOR"] = "1"
        args.expect_native_scale = 1.0
    binary = args.binary.resolve(strict=True)
    selected = args.cases or CASES
    artifacts = Path(tempfile.mkdtemp(prefix="dockspace-moving-child-"))
    desktop = MovingChildMacOS(artifacts) if sys.platform == "darwin" else MovingChildX11()
    print(f"{desktop.platform} moving-child artifacts: {artifacts}", flush=True)
    try:
        for case in selected:
            run_live_fixture(
                [str(binary), f"--{case}"], case, artifacts, desktop,
                lambda pid, marker, case=case: run_case(case, pid, desktop, marker, args.expect_native_scale),
            )
    finally:
        desktop.close()
    print(f"{desktop.platform} moving-child: PASS; {len(selected)} real-input journeys", flush=True)


if __name__ == "__main__":
    main()
