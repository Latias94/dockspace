"""Shared real-input journey for the native editor's live tear-off fixture."""

from __future__ import annotations

from dataclasses import dataclass
from math import ceil, floor
import os
from pathlib import Path
import queue
import shlex
import subprocess
import threading
import time


LIVE_CASES = (
    "live-outside", "live-foreign", "live-dock-back", "live-warm",
    "live-escape", "live-deactivate", "live-layout", "live-floating",
)

Point = tuple[float, float]


@dataclass(frozen=True)
class Bounds:
    x: float
    y: float
    width: float
    height: float

    def contains(self, point: Point) -> bool:
        x, y = point
        return self.x <= x < self.x + self.width and self.y <= y < self.y + self.height


Preview = tuple[int, Bounds, Point]


@dataclass(frozen=True)
class Window:
    bounds: Bounds
    visible: bool
    provisional: bool


def wait_for(description, observe, timeout=5):
    deadline = time.monotonic() + timeout
    while True:
        result = observe()
        if result:
            return result
        if time.monotonic() >= deadline:
            raise RuntimeError(f"timed out waiting for {description}")
        time.sleep(0.03)


def desktop_path(screen: Bounds, occupied: list[Bounds]) -> tuple[Point, ...]:
    # Prefer releasing high on the desktop so the adopted TextEdit remains reachable.
    usable = Bounds(screen.x + 64, screen.y + 80, screen.width - 128, screen.height - 156)
    blocked = [Bounds(rect.x - 12, rect.y - 12, rect.width + 24, rect.height + 24)
               for rect in occupied]
    for y in range(ceil(usable.y), floor(usable.y + usable.height), 24):
        for x in range(ceil(usable.x), floor(usable.x + usable.width), 24):
            for dx, dy in ((0, -56), (-56, 0), (56, 0), (0, 56)):
                path = tuple((x - step * dx, y - step * dy) for step in (2, 1, 0))
                if all(usable.contains(point) and not any(rect.contains(point) for rect in blocked)
                       for point in path):
                    return path
    raise RuntimeError("the display needs three exposed desktop positions near the editor")


def foreign_path(screen: Bounds, source: Point, target: Point) -> tuple[tuple[Point, ...], Bounds]:
    # Each point lies on the cover. The final point is the actual dock candidate
    # in the root underneath it, and the source remains exposed for the press.
    for dx, dy in ((56, 0), (-56, 0), (0, 56), (0, -56)):
        path = tuple((target[0] - step * dx, target[1] - step * dy) for step in (2, 1, 0))
        left, top = floor(min(x for x, _ in path)) - 24, floor(min(y for _, y in path)) - 24
        right, bottom = ceil(max(x for x, _ in path)) + 24, ceil(max(y for _, y in path)) + 24
        cover = Bounds(left, top, right - left, bottom - top)
        if (screen.contains((left, top)) and screen.contains((right, bottom))
                and not cover.contains(source)):
            return path, cover
    raise RuntimeError("cannot cover the root dock candidate without covering the drag source")


def run_live_case(binary: Path, case: str, artifacts: Path, desktop) -> None:
    log = artifacts / f"{case}-events.log"
    run_live_fixture(
        [str(binary), "--docking-smoke", "--event-log", str(log)], case, artifacts, desktop,
        lambda pid, marker: _run_journey(case, pid, log, desktop, marker), event_log=log,
    )


def run_live_fixture(command: list[str], case: str, artifacts: Path, desktop, journey,
                     *, event_log: Path | None = None) -> None:
    process = subprocess.Popen(
        command,
        env=dict(os.environ, EGUI_DOCKSPACE_DOCKING_CASE=case),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    assert process.stdin is not None and process.stdout is not None
    lines: queue.Queue[str | None] = queue.Queue()

    def read_console() -> None:
        try:
            with (artifacts / f"{case}-console.log").open("w") as output:
                for line in process.stdout:
                    output.write(line)
                    output.flush()
                    print(f"{case}: {line}", end="", flush=True)
                    lines.put(line)
        finally:
            lines.put(None)

    reader = threading.Thread(target=read_console, daemon=True)
    reader.start()

    def marker(expected: str, *, timeout: float = 12, check=None) -> str:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check is not None:
                check()
            try:
                line = lines.get(timeout=min(0.1, max(0, deadline - time.monotonic())))
            except queue.Empty:
                continue
            if line is None:
                raise RuntimeError(f"the fixture exited before {expected}; exit={process.poll()}")
            if any(message in line for message in ("panicked at", "Native dockspace stopped")):
                raise RuntimeError(line.strip())
            name, _, payload = line.strip().partition(":")
            name = name.removeprefix("editor-live-") if name.startswith("editor-live-") else ""
            if name == expected:
                return payload.strip()
            if name in ("ready", "guide", "preview", "edit", "focused", "adopted", "complete"):
                raise RuntimeError(f"unexpected fixture marker {line.strip()}; expected {expected}")
        raise RuntimeError(f"timed out waiting for fixture marker {expected}")

    try:
        journey(process.pid, marker)
        process.stdin.write("editor-live-observed\n")
        process.stdin.flush()
        status = process.wait(timeout=8)
        if status or (event_log is not None and "\tfatal\t" in event_log.read_text()):
            raise RuntimeError(f"the fixture failed after OS verification; exit={status}")
    except (RuntimeError, ValueError, OSError, subprocess.SubprocessError) as error:
        raise RuntimeError(f"{case}: {error}; artifacts={artifacts}") from error
    finally:
        try:
            desktop.release()
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=3)
            reader.join(timeout=3)
            process.stdin.close()
            process.stdout.close()


def _run_journey(case: str, pid: int, log: Path, desktop, marker) -> None:
    root_viewport = "FFFF"

    def window_point(viewport: str, window: int, x: str, y: str) -> Point:
        return desktop.client_point(pid, log, viewport, window, float(x), float(y))

    def edit(payload: str, expected: tuple[str, int], window: int) -> None:
        viewport, winit_id, x, y, text = payload.split(maxsplit=4)
        if (viewport.strip('"'), int(winit_id)) != expected:
            raise RuntimeError(f"the edit does not address the expected viewport and winit window {expected}")
        if not text.isascii() or not text.isprintable():
            raise RuntimeError("editor-live-edit requires printable ASCII text")
        desktop.move(window_point(expected[0], window, x, y))
        wait_for("the text editor under the pointer", lambda: desktop.hovered() == window)
        wait_for("the text editor's native window focus", lambda: desktop.focused(pid, window))
        # Give the presented content receiver time to settle before the click.
        time.sleep(0.4)
        desktop.press()
        desktop.release()
        focused_viewport, focused_id = shlex.split(marker("focused"))
        if (focused_viewport, int(focused_id)) != expected or not desktop.focused(pid, window):
            raise RuntimeError("the focused TextEdit does not match the expected native window")
        desktop.append_text(text)

    edited_root = edited_window = None
    if case == "live-outside":
        payload = marker("edit", timeout=25)
        _, winit_id, *_ = payload.split(maxsplit=4)
        edited_root = int(winit_id)
        edited_window = desktop.window_for_marker(pid, log, root_viewport, edited_root)
        desktop.activate(pid, edited_window)
        edit(payload, (root_viewport, edited_root), edited_window)
    source_id, sx, sy, tx, ty = marker("ready", timeout=25).split()
    source_id = int(source_id)
    if edited_root is not None and source_id != edited_root:
        raise RuntimeError("the fixture changed its source window after the edit")
    root = desktop.window_for_marker(pid, log, root_viewport, source_id)
    if edited_window is not None and root != edited_window:
        raise RuntimeError("the original OS window was replaced after the edit")
    source = window_point(root_viewport, root, sx, sy)
    target = window_point(root_viewport, root, tx, ty)
    desktop.activate(pid, root)
    baseline = desktop.windows(pid)
    if set(baseline) != {root} or not baseline[root].visible or baseline[root].provisional:
        raise RuntimeError(f"expected only the visible managed source before dragging, got {baseline}")

    def windows() -> dict[int, Window]:
        actual = desktop.windows(pid)
        if root not in actual:
            raise RuntimeError(f"the original native source {root} disappeared")
        return actual

    def check_source_focus() -> None:
        if not desktop.focused(pid, root):
            raise RuntimeError(f"the native source {root} lost focus before button release")

    def preview_at(point: Point, previous: Preview | None = None,
                   *, foreign: int | None = None) -> Preview:
        desktop.move(point)

        def observe():
            check_source_focus()
            extras = {number: window for number, window in windows().items() if number != root}
            if len(extras) > 1 or any(not window.provisional for window in extras.values()):
                raise RuntimeError(f"unexpected native windows while primary is held: {extras}")
            if not extras:
                return None
            number, window = next(iter(extras.items()))
            if previous is not None:
                old_number, old_bounds, old_point = previous
                if number != old_number:
                    raise RuntimeError(f"the drag recreated provisional window {old_number} as {number}")
                if (abs((window.bounds.x - old_bounds.x) - (point[0] - old_point[0])) > 14
                        or abs((window.bounds.y - old_bounds.y) - (point[1] - old_point[1])) > 14):
                    return None
            exposed = desktop.over_desktop() if foreign is None else desktop.hovered() == foreign
            if window.visible and window.bounds.contains(point) and exposed:
                return number, window.bounds, point
            return None

        result = wait_for(f"the visible provisional window to follow the pointer to {point}", observe)
        print(f"{case}: provisional={result[0]} pointer={point} bounds={result[1]}", flush=True)
        return result

    def start_drag(path: tuple[Point, ...], *, foreign: int | None = None,
                   cover: Bounds | None = None) -> Preview:
        desktop.move(source)
        wait_for("the exposed drag source", lambda: desktop.hovered() == root)
        check_source_focus()
        time.sleep(0.10)
        desktop.press()
        time.sleep(0.12)
        # Cross the drag threshold in the source before asking it to route a desktop edge.
        client = baseline[root].bounds
        for dx in (24, -24):
            prime = (source[0] + dx, source[1])
            if client.contains(prime) and (cover is None or not cover.contains(prime)):
                desktop.move(prime)
                time.sleep(0.12)
                break
        preview = preview_at(path[0], foreign=foreign)
        for point in path[1:]:
            preview = preview_at(point, preview, foreign=foreign)
        return preview

    def finish_adoption(preview: Preview) -> None:
        provisional, release_bounds, _ = preview
        viewport, winit_id = shlex.split(marker("adopted"))
        adoption = viewport, int(winit_id)
        if viewport == root_viewport or adoption[1] == source_id:
            raise RuntimeError("the adopted child must have a new managed viewport and winit identity")

        def adopted():
            actual = windows()
            children = [(number, window) for number, window in actual.items() if number != root]
            if len(children) != 1:
                return None
            number, child = children[0]
            if child.provisional or not child.visible:
                return None
            if (number == provisional) != desktop.adopts_in_place:
                raise RuntimeError(f"unexpected native identity after adoption: {provisional} -> {number}")
            if not desktop.adopts_in_place and desktop.exists(pid, provisional):
                return None
            if (abs(child.bounds.x - release_bounds.x) > 32
                    or abs(child.bounds.y - release_bounds.y) > 32):
                return None  # Allow for OS decoration and placement compensation.
            return number if desktop.focused(pid, number) else None

        child = wait_for(f"a focused managed child near the release bounds {release_bounds}", adopted)
        if desktop.window_for_marker(pid, log, *adoption) != child:
            raise RuntimeError("the fixture's adopted viewport does not match the managed OS window")
        if case == "live-outside":
            edit(marker("edit"), adoption, child)
        marker("complete")
        if adopted() != child:
            raise RuntimeError("the adopted native window changed before completion")
        print(f"{case}: adopted provisional={provisional} child={child} root={root}", flush=True)

    if case == "live-foreign":
        path, cover = foreign_path(desktop.screen(), source, target)
        with desktop.foreign_window(cover) as foreign:
            desktop.move(target)
            wait_for("the foreign window covering the root dock candidate",
                     lambda: desktop.hovered() == foreign)
            check_source_focus()
            preview = start_drag(path, foreign=foreign, cover=cover)
            check_source_focus()
            desktop.release()
            finish_adoption(preview)
        return

    path = desktop_path(desktop.screen(), desktop.occupied())
    preview = start_drag(path)
    provisional = preview[0]
    if case in ("live-dock-back", "live-warm"):
        desktop.move(target)
        guide_window, gx, gy = marker("guide", check=check_source_focus).split()
        if int(guide_window) != source_id:
            raise RuntimeError("the displayed center guide must belong to the source root")

        def hidden():
            check_source_focus()
            observed = windows().get(provisional)
            return observed is not None and not observed.visible and observed.provisional

        wait_for(f"provisional window {provisional} to become hidden and remain allocated", hidden)
        print(f"{case}: hidden provisional={provisional}", flush=True)
        if case == "live-warm":
            preview = preview_at(path[0], preview)
        else:
            desktop.move(window_point(root_viewport, root, gx, gy))
            wait_for("the unobstructed center guide", lambda: desktop.hovered() == root)
            time.sleep(0.12)
    elif case == "live-escape":
        desktop.escape()
        wait_for("Escape to destroy the provisional window while primary is held",
                 lambda: not desktop.exists(pid, provisional))
    elif case == "live-deactivate":
        with desktop.deactivated(pid, root):
            wait_for("real source focus loss", lambda: not desktop.focused(pid, root))
            wait_for("focus loss to destroy the provisional window while primary is held",
                     lambda: not desktop.exists(pid, provisional))

    if case in ("live-escape", "live-deactivate"):
        # Deliver the tail to the original root even if the interruption broke the OS grab.
        desktop.move(window_point(root_viewport, root, tx, ty))
        wait_for("the original root under the cancelled gesture's final release",
                 lambda: desktop.hovered() == root)
        time.sleep(0.12)
    check_source_focus()
    desktop.release()
    if case in ("live-dock-back", "live-escape", "live-deactivate"):
        marker("complete")
        wait_for(f"provisional window {provisional} to retire with only the original root remaining",
                 lambda: set(windows()) == {root} and not desktop.exists(pid, provisional)
                 and desktop.focused(pid, root))
        print(f"{case}: retired provisional={provisional} root={root}", flush=True)
    else:
        finish_adoption(preview)
