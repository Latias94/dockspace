"""Drive docking and live tear-off with real macOS mouse and keyboard events.

Build the native basic example separately and pass its executable. Completed-pass
diagnostics locate input; the application verifies committed layout and content.
The current process needs Accessibility permission. The driver cleans up its
editor and cover processes and restores the pointer after releasing any held button.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import ctypes
from functools import cached_property
import os
from pathlib import Path
import plistlib
import queue
import re
import shlex
import subprocess
import sys
import tempfile
import threading
import time

from editor_live_docking import LIVE_CASES, Bounds, Point as LivePoint, Window, run_live_case, wait_for


PARTIAL_FOCUS_CASE = "native-inspector-focus"


class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


class Size(ctypes.Structure):
    _fields_ = [("width", ctypes.c_double), ("height", ctypes.c_double)]


class Rect(ctypes.Structure):
    _fields_ = [("origin", Point), ("size", Size)]


class Mouse:
    def __init__(self) -> None:
        self.cg = ctypes.CDLL(
            "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics"
        )
        self.cf = ctypes.CDLL(
            "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation"
        )
        for name, arguments, result in [
            ("CGPreflightPostEventAccess", [], ctypes.c_bool),
            ("CGEventCreate", [ctypes.c_void_p], ctypes.c_void_p),
            ("CGEventGetLocation", [ctypes.c_void_p], Point),
            ("CGEventCreateMouseEvent",
             [ctypes.c_void_p, ctypes.c_uint32, Point, ctypes.c_uint32],
             ctypes.c_void_p),
            ("CGEventCreateKeyboardEvent",
             [ctypes.c_void_p, ctypes.c_uint16, ctypes.c_bool], ctypes.c_void_p),
            ("CGEventKeyboardSetUnicodeString",
             [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_uint16)], None),
            ("CGEventSetFlags", [ctypes.c_void_p, ctypes.c_uint64], None),
            ("CGEventPost", [ctypes.c_uint32, ctypes.c_void_p], None),
            ("CGMainDisplayID", [], ctypes.c_uint32),
            ("CGDisplayBounds", [ctypes.c_uint32], Rect),
            ("CGSessionCopyCurrentDictionary", [], ctypes.c_void_p),
            ("CGWindowListCopyWindowInfo", [ctypes.c_uint32, ctypes.c_uint32], ctypes.c_void_p),
        ]:
            function = getattr(self.cg, name)
            function.argtypes = arguments
            function.restype = result
        self.cf.CFRelease.argtypes = [ctypes.c_void_p]
        self.cf.CFRelease.restype = None
        self.cf.CFPropertyListCreateData.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int64, ctypes.c_ulong, ctypes.c_void_p,
        ]
        self.cf.CFPropertyListCreateData.restype = ctypes.c_void_p
        self.cf.CFDataGetLength.argtypes = [ctypes.c_void_p]
        self.cf.CFDataGetLength.restype = ctypes.c_long
        self.cf.CFDataGetBytePtr.argtypes = [ctypes.c_void_p]
        self.cf.CFDataGetBytePtr.restype = ctypes.c_void_p
        self.cf.CFRunLoopRunInMode.argtypes = [
            ctypes.c_void_p, ctypes.c_double, ctypes.c_bool,
        ]
        self.cf.CFRunLoopRunInMode.restype = ctypes.c_int32
        self.default_run_loop_mode = ctypes.c_void_p.in_dll(
            self.cf, "kCFRunLoopDefaultMode",
        )
        session = self.cg.CGSessionCopyCurrentDictionary()
        if not session:
            raise RuntimeError("physical docking requires an interactive macOS desktop session")
        data = None
        try:
            data = self.cf.CFPropertyListCreateData(None, session, 200, 0, None)
            if not data:
                raise RuntimeError("could not observe the macOS desktop session")
            properties = plistlib.loads(ctypes.string_at(
                self.cf.CFDataGetBytePtr(data), self.cf.CFDataGetLength(data),
            ))
            if properties.get("CGSSessionScreenIsLocked", False):
                raise RuntimeError("unlock the macOS desktop before running physical docking input")
        finally:
            if data:
                self.cf.CFRelease(data)
            self.cf.CFRelease(session)
        if not self.cg.CGPreflightPostEventAccess():
            raise RuntimeError("enable Accessibility permission for the input driver")
        self.original = self.pointer_location()
        self.held = False
        self.last = self.original

    def pointer_location(self) -> Point:
        event = self.cg.CGEventCreate(None)
        if not event:
            raise RuntimeError("could not read the current macOS pointer location")
        try:
            return self.cg.CGEventGetLocation(event)
        finally:
            self.cf.CFRelease(event)

    @cached_property
    def objc(self) -> ctypes.CDLL:
        ctypes.CDLL("/System/Library/Frameworks/AppKit.framework/AppKit")
        objc = ctypes.CDLL("/usr/lib/libobjc.A.dylib")
        objc.objc_getClass.argtypes = [ctypes.c_char_p]
        objc.objc_getClass.restype = ctypes.c_void_p
        objc.sel_registerName.argtypes = [ctypes.c_char_p]
        objc.sel_registerName.restype = ctypes.c_void_p
        return objc

    def application(self, pid: int) -> tuple:
        objc = self.objc
        receiver = objc.objc_getClass(b"NSRunningApplication")
        selector = objc.sel_registerName
        application = ctypes.CFUNCTYPE(
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int,
        )(("objc_msgSend", objc))(
            receiver, selector(b"runningApplicationWithProcessIdentifier:"), pid,
        )
        if not application:
            raise RuntimeError(f"the owned editor process {pid} is unavailable")
        return objc, selector, application

    def is_active(self, pid: int) -> bool:
        objc, selector, application = self.application(pid)
        active = ctypes.CFUNCTYPE(
            ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p,
        )(("objc_msgSend", objc))
        return active(application, selector(b"isActive"))

    def activate(self, pid: int) -> None:
        self._set_application_bool(pid, b"AXFrontmost", True)
        deadline = time.monotonic() + 3
        while not self.is_active(pid):
            if time.monotonic() >= deadline:
                raise RuntimeError(f"the owned editor process {pid} did not become active")
            self.cf.CFRunLoopRunInMode(self.default_run_loop_mode, 0.02, False)

    @cached_property
    def accessibility(self) -> ctypes.CDLL:
        services = ctypes.CDLL(
            "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"
        )
        services.AXUIElementCreateApplication.argtypes = [ctypes.c_int]
        services.AXUIElementCreateApplication.restype = ctypes.c_void_p
        services.AXUIElementSetAttributeValue.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
        ]
        services.AXUIElementSetAttributeValue.restype = ctypes.c_int32
        services.AXUIElementCopyAttributeValue.argtypes = [
            ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p),
        ]
        services.AXUIElementCopyAttributeValue.restype = ctypes.c_int32
        services.AXUIElementPerformAction.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        services.AXUIElementPerformAction.restype = ctypes.c_int32
        services.AXValueGetValue.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p]
        services.AXValueGetValue.restype = ctypes.c_bool
        self.cf.CFStringCreateWithCString.argtypes = [
            ctypes.c_void_p, ctypes.c_char_p, ctypes.c_uint32,
        ]
        self.cf.CFStringCreateWithCString.restype = ctypes.c_void_p
        return services

    def _set_application_bool(self, pid: int, name: bytes, value: bool) -> None:
        # NSRunningApplication control can reject the unbundled editor. Use its
        # real accessibility interface, retaining native focus/capture callbacks.
        element = self.accessibility.AXUIElementCreateApplication(pid)
        attribute = self.cf.CFStringCreateWithCString(None, name, 0x08000100)
        try:
            if not element or not attribute:
                raise RuntimeError("could not create the owned editor's accessibility target")
            boolean = "kCFBooleanTrue" if value else "kCFBooleanFalse"
            status = self.accessibility.AXUIElementSetAttributeValue(
                element, attribute, ctypes.c_void_p.in_dll(self.cf, boolean),
            )
            if status:
                raise RuntimeError(
                    f"could not set {name!r}={value} for the owned editor: status={status}"
                )
        finally:
            if attribute:
                self.cf.CFRelease(attribute)
            if element:
                self.cf.CFRelease(element)

    def key(self, code: int, character: str | None = None, *, flags: int = 0) -> None:
        for pressed in [True, False]:
            event = self.cg.CGEventCreateKeyboardEvent(None, code, pressed)
            if not event:
                raise RuntimeError(f"could not create a native key event for keycode {code}")
            try:
                self.cg.CGEventSetFlags(event, flags)
                if character is not None:
                    text = ctypes.c_uint16(ord(character))
                    self.cg.CGEventKeyboardSetUnicodeString(event, 1, ctypes.byref(text))
                self.cg.CGEventPost(0, event)
            finally:
                self.cf.CFRelease(event)

    def escape(self) -> None:
        self.key(53)

    def windows(self, pid: int | None, *, all_layers: bool = False,
                onscreen: bool = False) -> list[dict]:
        options = 0x11 if onscreen else 0  # OnScreenOnly | ExcludeDesktopElements
        info = self.cg.CGWindowListCopyWindowInfo(options, 0)
        if not info:
            raise RuntimeError("could not observe native OS window inventory")
        data = None
        try:
            data = self.cf.CFPropertyListCreateData(None, info, 200, 0, None)
            if not data:
                raise RuntimeError("could not decode native OS window inventory")
            raw = ctypes.string_at(
                self.cf.CFDataGetBytePtr(data), self.cf.CFDataGetLength(data),
            )
            return [window for window in plistlib.loads(raw)
                    if (pid is None or window.get("kCGWindowOwnerPID") == pid)
                    and (all_layers or window.get("kCGWindowLayer") == 0)]
        finally:
            if data:
                self.cf.CFRelease(data)
            self.cf.CFRelease(info)

    def window_at_frame(self, pid: int, frame: tuple[float, ...]) -> int:
        matches = [window["kCGWindowNumber"] for window in self.windows(pid)
                   if matches_client_frame(cg_bounds(window), frame)]
        if len(matches) != 1:
            raise RuntimeError(f"expected one owned OS window for client geometry {frame}")
        return matches[0]

    def visible_window_at(self, pid: int, point: Point) -> int | None:
        for window in self.windows(pid):
            bounds = window["kCGWindowBounds"]
            if (window.get("kCGWindowIsOnscreen")
                and bounds["X"] <= point.x < bounds["X"] + bounds["Width"]
                and bounds["Y"] <= point.y < bounds["Y"] + bounds["Height"]):
                return window["kCGWindowNumber"]
        return None

    def close_window(self, pid: int, window_id: int) -> None:
        self.activate(pid)
        window = next(window for window in self.windows(pid)
                      if window["kCGWindowNumber"] == window_id)
        bounds = window["kCGWindowBounds"]
        # This finite profile uses the standard AppKit titled window chrome.
        point = Point(bounds["X"] + 13, bounds["Y"] + 12)
        if self.visible_window_at(pid, point) != window_id:
            raise RuntimeError("the owned Child's native close button is obscured")
        self.move(point)
        time.sleep(0.12)
        self.press()
        self.release()

    def close_while_pressed(self, pid: int, window_id: int) -> None:
        """Press the owned native close button without releasing the held drag."""
        if not self.held:
            raise RuntimeError("the target close requires a held pointer gesture")
        window = next(item for item in self.windows(pid)
                      if item["kCGWindowNumber"] == window_id)
        bounds = cg_bounds(window)
        services = self.accessibility
        self.cf.CFArrayGetCount.argtypes = [ctypes.c_void_p]
        self.cf.CFArrayGetCount.restype = ctypes.c_long
        self.cf.CFArrayGetValueAtIndex.argtypes = [ctypes.c_void_p, ctypes.c_long]
        self.cf.CFArrayGetValueAtIndex.restype = ctypes.c_void_p
        application = services.AXUIElementCreateApplication(pid)
        if not application:
            raise RuntimeError("could not address the owned editor's AX application")
        windows = None
        try:
            windows = self.ax_attribute(application, b"AXWindows")
            matches = []
            for index in range(self.cf.CFArrayGetCount(windows)):
                element = self.cf.CFArrayGetValueAtIndex(windows, index)
                if same_bounds(self.ax_bounds(element), bounds):
                    matches.append(element)
            if len(matches) != 1:
                raise RuntimeError("expected one owned AX window matching the target CGWindow")
            button = self.ax_attribute(matches[0], b"AXCloseButton")
            action = self.cf.CFStringCreateWithCString(None, b"AXPress", 0x08000100)
            try:
                status = services.AXUIElementPerformAction(button, action)
                if status:
                    raise RuntimeError(f"the owned native close action failed: {status}")
            finally:
                self.cf.CFRelease(action)
                self.cf.CFRelease(button)
        finally:
            if windows:
                self.cf.CFRelease(windows)
            self.cf.CFRelease(application)

    def ax_attribute(self, element: int, name: bytes, *, optional: bool = False) -> int | None:
        services = self.accessibility
        attribute = self.cf.CFStringCreateWithCString(None, name, 0x08000100)
        if not attribute:
            raise RuntimeError(f"could not allocate {name!r} for Accessibility")
        value = ctypes.c_void_p()
        try:
            status = services.AXUIElementCopyAttributeValue(element, attribute, ctypes.byref(value))
            if optional and status in (-25205, -25212):  # AttributeUnsupported / NoValue
                return None
            if status or not value.value:
                raise RuntimeError(f"could not read owned AX window {name!r}: {status}")
            return value.value
        finally:
            self.cf.CFRelease(attribute)

    def ax_bounds(self, window: int) -> Bounds:
        position = self.ax_attribute(window, b"AXPosition")
        size = None
        try:
            size = self.ax_attribute(window, b"AXSize")
            point, dimensions = Point(), Size()
            value = self.accessibility.AXValueGetValue
            if not (value(position, 1, ctypes.byref(point)) and value(size, 2, ctypes.byref(dimensions))):
                raise RuntimeError("could not decode owned AX window geometry")
            return Bounds(point.x, point.y, dimensions.width, dimensions.height)
        finally:
            if size:
                self.cf.CFRelease(size)
            self.cf.CFRelease(position)

    def focused_bounds(self, pid: int) -> Bounds | None:
        if not self.is_active(pid):
            return None
        application = self.accessibility.AXUIElementCreateApplication(pid)
        if not application:
            raise RuntimeError("could not address the owned editor's AX application")
        window = None
        try:
            window = self.ax_attribute(application, b"AXFocusedWindow", optional=True)
            return self.ax_bounds(window) if window else None
        finally:
            if window:
                self.cf.CFRelease(window)
            self.cf.CFRelease(application)

    def prepare_hover_queries(self) -> None:
        # Initialize AppKit before launching the editor so the driver's first
        # window hit test cannot transfer activation away from the source.
        objc = self.objc
        selector = objc.sel_registerName
        application = ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p)(
            ("objc_msgSend", objc),
        )(objc.objc_getClass(b"NSApplication"), selector(b"sharedApplication"))
        set_policy = ctypes.CFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_long)(
            ("objc_msgSend", objc),
        )
        if not set_policy(application, selector(b"setActivationPolicy:"), 2):  # Prohibited
            raise RuntimeError("could not keep the AppKit hit-test observer inactive")

    def hovered_window(self) -> int | None:
        objc = self.objc
        call = ctypes.CFUNCTYPE(
            ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p, Point, ctypes.c_long,
        )(("objc_msgSend", objc))
        point = self.pointer_location()
        display = self.cg.CGDisplayBounds(self.cg.CGMainDisplayID())
        cocoa = Point(point.x, display.origin.y + display.size.height - point.y)
        window = call(objc.objc_getClass(b"NSWindow"), objc.sel_registerName(
            b"windowNumberAtPoint:belowWindowWithWindowNumber:",
        ), cocoa, 0)
        return window if window > 0 else None

    def require_pointer_over(self, point: Point, window: int) -> None:
        actual = self.pointer_location()
        hovered = self.hovered_window()
        if abs(actual.x - point.x) > 1 or abs(actual.y - point.y) > 1 or hovered != window:
            raise RuntimeError(
                f"expected the pointer at ({point.x}, {point.y}) over CGWindow {window}; "
                f"observed ({actual.x}, {actual.y}) over CGWindow {hovered}"
            )

    def post(self, kind: int, point: Point) -> None:
        event = self.cg.CGEventCreateMouseEvent(None, kind, point, 0)
        if not event:
            raise RuntimeError("could not create a macOS mouse event")
        try:
            self.cg.CGEventPost(0, event)
            self.last = point
        finally:
            self.cf.CFRelease(event)

    def move(self, point: Point) -> None:
        self.post(6 if self.held else 5, point)  # leftMouseDragged / mouseMoved

    def press(self) -> None:
        self.post(1, self.last)
        self.held = True

    def release(self) -> None:
        if self.held:
            self.post(2, self.last)
            self.held = False

    def restore(self) -> None:
        self.release()
        self.move(self.original)

    def leave_and_return(self, frame: tuple[float, ...], point: Point) -> None:
        left, top, right, bottom = frame
        display = self.cg.CGDisplayBounds(self.cg.CGMainDisplayID())
        for x, y in [
            (display.origin.x + 80, display.origin.y + display.size.height - 80),
            (display.origin.x + display.size.width - 80, display.origin.y + 80),
        ]:
            if not (left <= x < right and top <= y < bottom):
                self.move(Point(x, y))
                time.sleep(0.15)
                self.move(point)
                time.sleep(0.15)
                return
        raise RuntimeError("the desktop needs space outside the editor client area")


def cg_bounds(window: dict) -> Bounds:
    bounds = window["kCGWindowBounds"]
    return Bounds(bounds["X"], bounds["Y"], bounds["Width"], bounds["Height"])


def same_bounds(actual: Bounds, expected: Bounds) -> bool:
    return (abs(actual.x - expected.x) < 2 and abs(actual.y - expected.y) < 2
            and abs(actual.width - expected.width) < 2 and abs(actual.height - expected.height) < 2)


def matches_client_frame(bounds: Bounds, frame: tuple[float, ...]) -> bool:
    left, top, right, bottom = frame
    return (abs(bounds.x - left) < 2 and abs(bounds.width - (right - left)) < 2
            and 0 <= top - bounds.y < 64 and abs(bounds.y + bounds.height - bottom) < 2)


def coordinates(log: Path, viewport: str = "FFFF", *,
                allow_zoom: bool = False) -> tuple[float, tuple[float, ...]]:
    latest = None
    for line in log.read_text().splitlines():
        if f'\tviewport\tid="{viewport}"' not in line:
            continue
        zoom = re.search(r"\bzoom=([\d.]+)", line)
        scale = re.search(r"native_pixels_per_point: Some\(([\d.]+)\)", line)
        bounds = re.search(
            r"inner_rect: Some\(\[\[([-\d.]+) ([-\d.]+)\] - "
            r"\[([-\d.]+) ([-\d.]+)\]\]\)", line,
        )
        if zoom and scale and bounds:
            latest = (
                float(zoom[1]), float(scale[1]), tuple(map(float, bounds.groups())),
            )
    if latest is None or latest[1] <= 0:
        raise RuntimeError("the editor has not supplied its real client geometry")
    if latest[0] not in ((1.0, 1.25) if allow_zoom else (1.0,)):
        raise RuntimeError("the editor zoom is outside this finite profile's qualified values")
    # ViewportInfo stores desktop geometry in egui points. CoreGraphics uses
    # native logical points; widget markers are physical pixels already.
    return latest[1], tuple(value * latest[0] for value in latest[2])


TEST_WINDOW = """
import AppKit

let cover = CommandLine.arguments[1] == "cover"
let values = CommandLine.arguments.dropFirst(2).map { Double($0)! }
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
let desktopTop = NSScreen.screens[0].frame.maxY
let window = NSWindow(contentRect: NSRect(x: values[0], y: desktopTop - values[1] - values[3],
                                          width: values[2], height: values[3]),
                      styleMask: cover ? .borderless : .titled, backing: .buffered, defer: false)
window.title = cover ? "Dockspace foreign cover" : "Dockspace focus target"
window.level = cover ? .floating : .normal
window.isOpaque = true
window.backgroundColor = .systemIndigo
window.hasShadow = false
window.orderFrontRegardless()
app.run()
"""


class MacOSDesktop:
    adopts_in_place = True

    def __init__(self, mouse: Mouse, artifacts: Path, *, needs_helper: bool) -> None:
        self.mouse = mouse
        self.mouse.prepare_hover_queries()
        self.observed_windows: set[int] = set()
        self.artifacts = artifacts
        self.helper = artifacts / "test-window"
        if needs_helper:
            subprocess.run(["swiftc", "-o", str(self.helper), "-"],
                           input=TEST_WINDOW, text=True, check=True, timeout=40)

    def window_for_marker(self, pid: int, log: Path, viewport: str, winit_id: int) -> int:
        # winit's macOS identifier is opaque; match the real client frame to CGWindowNumber.
        if winit_id <= 0:
            raise RuntimeError("the fixture did not supply a winit window identity")

        def match():
            _, frame = coordinates(log, viewport)
            matches = [window["kCGWindowNumber"] for window in self.mouse.windows(pid, onscreen=True)
                       if matches_client_frame(cg_bounds(window), frame)]
            return matches[0] if len(matches) == 1 else None

        return wait_for(f"the visible CGWindow matching viewport {viewport}", match)

    def client_point(self, pid: int, log: Path, viewport: str, window: int,
                     x: float, y: float) -> LivePoint:
        scale, frame = coordinates(log, viewport)
        if self.mouse.window_at_frame(pid, frame) != window:
            raise RuntimeError(f"the presented client geometry no longer matches CGWindow {window}")
        point = (frame[0] + x / scale, frame[1] + y / scale)
        if not (frame[0] <= point[0] < frame[2] and frame[1] <= point[1] < frame[3]):
            raise RuntimeError(f"fixture point {point} lies outside CGWindow {window}'s client area")
        return point

    def screen(self) -> Bounds:
        screen = self.mouse.cg.CGDisplayBounds(self.mouse.cg.CGMainDisplayID())
        return Bounds(screen.origin.x, screen.origin.y, screen.size.width, screen.size.height)

    def occupied(self) -> list[Bounds]:
        # The Dock can own a full-display overlay at level 20. The native hit
        # test at each drag waypoint still checks any higher, input-taking window.
        return [cg_bounds(window) for window in self.mouse.windows(None, all_layers=True, onscreen=True)
                if window["kCGWindowLayer"] < 20 and window.get("kCGWindowAlpha", 1) > 0]

    def windows(self, pid: int) -> dict[int, Window]:
        windows = {}
        for window in self.mouse.windows(pid, all_layers=True):
            number, level = window["kCGWindowNumber"], window["kCGWindowLayer"]
            visible = bool(window.get("kCGWindowIsOnscreen"))
            # winit's AlwaysOnTop maps to the floating level. Keep visible or
            # previously observed windows and omit AppKit's hidden menu/IME windows.
            if level in (0, 3) and (visible or level == 3 or number in self.observed_windows):
                self.observed_windows.add(number)
                windows[number] = Window(cg_bounds(window), visible, level == 3)
        return windows

    def exists(self, pid: int, window: int) -> bool:
        return any(item["kCGWindowNumber"] == window for item in self.mouse.windows(pid, all_layers=True))

    def focused(self, pid: int, window: int) -> bool:
        # Service AppKit's application activation observations before checking focus.
        self.mouse.cf.CFRunLoopRunInMode(self.mouse.default_run_loop_mode, 0.01, False)
        focus = self.mouse.focused_bounds(pid)
        observed = self.windows(pid).get(window)
        return focus is not None and observed is not None and same_bounds(focus, observed.bounds)

    def activate(self, pid: int, window: int) -> None:
        self.mouse.activate(pid)
        wait_for(f"CGWindow {window} to receive key focus", lambda: self.focused(pid, window))

    def hovered(self) -> int | None:
        return self.mouse.hovered_window()

    def over_desktop(self) -> bool:
        hovered = self.hovered()
        # CoreGraphics' on-screen census excludes the desktop and its elements.
        return hovered is None or not any(
            item["kCGWindowNumber"] == hovered
            for item in self.mouse.windows(None, all_layers=True, onscreen=True)
        )

    def move(self, point: LivePoint) -> None:
        self.mouse.move(Point(*point))

    def press(self) -> None:
        self.mouse.press()

    def release(self) -> None:
        self.mouse.release()

    def escape(self) -> None:
        self.mouse.escape()

    def append_text(self, text: str) -> None:
        self.mouse.key(125, flags=1 << 20)  # Command-Down moves to the end of the document.
        time.sleep(0.08)
        for character in text:
            self.mouse.key(0, character)
            time.sleep(0.02)

    @contextmanager
    def deactivated(self, pid: int, root: int):
        screen = self.screen()
        bounds = Bounds(screen.x + screen.width - 240, screen.y + screen.height - 180, 160, 96)
        with self.test_window("focus", bounds) as (other, _):
            self.mouse.activate(other)
            try:
                yield
            finally:
                self.activate(pid, root)

    @contextmanager
    def foreign_window(self, bounds: Bounds):
        with self.test_window("cover", bounds) as (_, number):
            yield number

    @contextmanager
    def test_window(self, mode: str, bounds: Bounds):
        with (self.artifacts / f"test-window-{mode}.log").open("w") as output:
            process = subprocess.Popen(
                [str(self.helper), mode, *(str(value) for value in
                 (bounds.x, bounds.y, bounds.width, bounds.height))],
                stdout=output, stderr=subprocess.STDOUT,
            )
            try:
                def window_number():
                    if process.poll() is not None:
                        raise RuntimeError(f"AppKit test window exited with status {process.returncode}")
                    for number, window in self.windows(process.pid).items():
                        if window.visible and (mode == "focus" or same_bounds(window.bounds, bounds)):
                            return number
                    return None

                number = wait_for(f"the independent AppKit {mode} window", window_number)
                yield process.pid, number
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=3)


def run_case(binary: Path, case: str, artifacts: Path, desktop: MacOSDesktop) -> None:
    mouse = desktop.mouse
    log = artifacts / f"{case}-events.log"
    process = subprocess.Popen(
        [str(binary), "--docking-smoke", "--event-log", str(log)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
        env=dict(os.environ, EGUI_DOCKSPACE_DOCKING_CASE=case),
    )
    assert process.stdout is not None
    lines: queue.Queue[str | None] = queue.Queue()

    def read_output() -> None:
        with (artifacts / f"{case}-console.log").open("w") as output:
            for line in process.stdout:
                output.write(line)
                output.flush()
                lines.put(line)
        lines.put(None)

    reader = threading.Thread(target=read_output, daemon=True)
    reader.start()
    completed = False
    failed = False
    eof_seen = False
    drags = 0
    native_windows: dict[str, int] = {}
    native_retired = False
    native_target: Point | None = None
    focus_case = case == PARTIAL_FOCUS_CASE
    focus_key_sent = False
    focus_verified = False
    interrupt_case = case.startswith(("native-cancel-", "native-change-"))
    interrupt_verified = False
    interrupt_tail = False
    content_controls: set[str] = set()
    retired_target: tuple[str, int] | None = None
    recreated_target = False
    try:
        deadline = time.monotonic() + (75 if case.startswith("content-") else
                                       60 if case.startswith(("drain-", "native-")) else 20)
        while time.monotonic() < deadline:
            try:
                line = lines.get(timeout=1)
            except queue.Empty:
                continue
            if line is None:
                eof_seen = True
                break
            print(f"{case}: {line}", end="", flush=True)
            failed |= "Native dockspace stopped" in line or "panicked at" in line
            if line.startswith(("editor-content-start:", "editor-content-fresh:",
                                "editor-content-cancelled:")):
                _, sx, sy, tx, ty = line.split(":", 1)[1].split()
                scale, frame = coordinates(log)
                source = Point(frame[0] + float(sx) / scale, frame[1] + float(sy) / scale)
                target = Point(frame[0] + float(tx) / scale, frame[1] + float(ty) / scale)
                if line.startswith("editor-content-cancelled:"):
                    # Both tail moves must reach the root, including from a scrollbar at its edge.
                    dx = 25 if target.x + 25 < frame[2] else -25
                    dy = 12 if target.y + 12 < frame[3] else -12
                    mouse.move(Point(target.x + dx, target.y + dy))
                    time.sleep(0.15)
                    mouse.move(target)
                    time.sleep(0.15)
                    mouse.release()
                    assert process.stdin is not None
                    process.stdin.write("content-tail-sent\n")
                    process.stdin.flush()
                    continue
                mouse.activate(process.pid)
                mouse.move(source)
                time.sleep(0.12)
                mouse.press()
                time.sleep(0.12)
                for step in range(1, 9):
                    mouse.move(Point(source.x + (target.x - source.x) * step / 8,
                                     source.y + (target.y - source.y) * step / 8))
                    time.sleep(0.025)
                if line.startswith("editor-content-fresh:"):
                    time.sleep(0.15)
                    mouse.release()
            elif line.startswith("editor-content-interrupt:"):
                if not mouse.held:
                    raise RuntimeError("the content interruption requires a held real drag")
                kind, _ = line.split(":", 1)[1].split()
                if kind == "Deactivate" and case == "content-cancel-deactivate":
                    _, frame = coordinates(log)
                    root = mouse.window_at_frame(process.pid, frame)
                    with desktop.deactivated(process.pid, root):
                        time.sleep(0.2)
                elif kind == "OutsideRelease" and case == "content-release-outside":
                    _, frame = coordinates(log)
                    display = mouse.cg.CGDisplayBounds(mouse.cg.CGMainDisplayID())
                    outside = Point(display.origin.x + 10,
                                    display.origin.y + display.size.height - 10)
                    if frame[0] <= outside.x < frame[2] and frame[1] <= outside.y < frame[3]:
                        raise RuntimeError("the content profile needs desktop space outside Root")
                    mouse.move(outside)
                    time.sleep(0.15)
                    mouse.release()
                else:
                    raise RuntimeError("unexpected content interruption")
            elif line.startswith("editor-content-verified:"):
                control = line.split(":", 1)[1].split()[0]
                if control in content_controls:
                    raise RuntimeError("content control was verified twice")
                content_controls.add(control)
            elif line.startswith("editor-native-drag:"):
                if focus_case and drags >= 2:
                    raise RuntimeError("the partial focus journey ends after the second drag")
                arguments = shlex.split(line.split(":", 1)[1])

                def native_point(offset: int) -> tuple[Point, tuple[float, ...]]:
                    viewport, _, x, y = arguments[offset:offset + 4]
                    scale, frame = coordinates(log, viewport,
                                               allow_zoom=case == "native-change-zoom")
                    if scale != 1.0:
                        raise RuntimeError("the native-window docking profile requires native scale 1.0")
                    actual = mouse.window_at_frame(process.pid, frame)
                    previous = native_windows.setdefault(viewport, actual)
                    if actual != previous:
                        raise RuntimeError("a physical docking step replaced its original OS window")
                    point = Point(frame[0] + float(x) / scale, frame[1] + float(y) / scale)
                    if mouse.visible_window_at(process.pid, point) != actual:
                        raise RuntimeError("the native docking point is covered by another owned window")
                    return point, frame

                mouse.activate(process.pid)
                source, source_frame = native_point(0)
                mouse.move(source)
                time.sleep(0.12)
                mouse.require_pointer_over(source, native_windows[arguments[0]])
                mouse.press()
                target, target_frame = native_point(4)
                time.sleep(0.12)
                if focus_case and drags == 1:
                    source_viewport, target_viewport = arguments[0], arguments[4]
                    if source_viewport == "FFFF" or target_viewport != "FFFF":
                        raise RuntimeError("the focus gesture must start in Child and end in Root")
                    child = native_windows[source_viewport]
                    wait_for("key focus in the original Child before crossing to Root",
                             lambda: desktop.focused(process.pid, child), timeout=2)
                mouse.move(Point(source.x + 24, source.y + 4))
                time.sleep(0.12)
                if interrupt_case and not interrupt_verified:
                    mouse.move(target)
                    native_target = target
                    continue
                if drags == 0:
                    display = mouse.cg.CGDisplayBounds(mouse.cg.CGMainDisplayID())
                    outside = Point(display.origin.x + 50, display.origin.y + display.size.height - 50)
                    if (outside.y <= source_frame[3]
                        or any(l <= outside.x < r and t <= outside.y < b
                               for l, t, r, b in [source_frame, target_frame])):
                        raise RuntimeError("the native profile needs desktop space below the source and outside both windows")
                    mouse.move(outside)
                    native_target = target
                    continue
                mouse.move(Point(target.x - 25, target.y))
                time.sleep(0.12)
                mouse.move(target)
                native_target = target
            elif line.startswith("editor-native-target:"):
                viewport, _, x, y = shlex.split(line.split(":", 1)[1])
                if not mouse.held or native_target is None:
                    raise RuntimeError("the rendered merge guide requires a held native drag")
                scale, frame = coordinates(log, viewport, allow_zoom=case == "native-change-zoom")
                target = Point(frame[0] + float(x) / scale, frame[1] + float(y) / scale)
                if mouse.visible_window_at(process.pid, target) != native_windows[viewport]:
                    raise RuntimeError("the rendered merge guide is obscured")
                mouse.move(target)
                time.sleep(0.2)
                mouse.require_pointer_over(target, native_windows[viewport])
                if focus_case and drags == 1:
                    child, = set(native_windows.values()) - {native_windows["FFFF"]}
                    if not desktop.focused(process.pid, child):
                        raise RuntimeError("the original Child must still have key focus at the partial drop")
                mouse.release()
                native_target = None
                drags += 1
            elif line.startswith("editor-native-focus-type:"):
                if not focus_case or drags != 2 or mouse.held or focus_key_sent:
                    raise RuntimeError("focus typing must immediately follow the committed partial drop")
                key = line.split(":", 1)[1].strip()
                if key != "z":
                    raise RuntimeError(f"unexpected partial focus probe key {key!r}")
                # Send one key as the next OS input. A focus wait or navigation
                # shortcut here would weaken the first-keystroke check.
                mouse.key(6, key)  # kVK_ANSI_Z
                focus_key_sent = True
            elif line.startswith("editor-native-focus-verified:"):
                if not focus_case or not focus_key_sent or focus_verified:
                    raise RuntimeError("the focus confirmation must follow the one physical key")
                root = native_windows["FFFF"]
                onscreen = {window["kCGWindowNumber"] for window in mouse.windows(process.pid, onscreen=True)}
                if len(native_windows) != 2 or onscreen != set(native_windows.values()):
                    raise RuntimeError(f"expected the original Root and Child on screen, observed {onscreen}")
                if not desktop.focused(process.pid, root):
                    raise RuntimeError("the original Root did not receive native key focus")
                assert process.stdin is not None
                process.stdin.write("native-focus-windows-observed\n")
                process.stdin.flush()
                focus_verified = True
            elif line.startswith("editor-native-interrupt:"):
                if not interrupt_case or not mouse.held or native_target is None:
                    raise RuntimeError("the interrupt must follow a held native drop preview")
                action = line.split(":", 1)[1].split()[0]
                if action == "escape" and case == "native-cancel-escape":
                    mouse.escape()
                elif action == "deactivate" and case == "native-cancel-deactivate":
                    with desktop.deactivated(process.pid, native_windows["FFFF"]):
                        time.sleep(0.2)
                elif action == "target-close" and case == "native-cancel-target-close":
                    children = set(native_windows.values()) - {native_windows["FFFF"]}
                    if len(children) != 1:
                        raise RuntimeError("target close requires one exact owned Child")
                    mouse.close_while_pressed(process.pid, children.pop())
                elif action in ("resize", "zoom") and case == f"native-change-{action}":
                    # The application requests the real eframe geometry change
                    # after observing a live preview. Keep the original press.
                    pass
                else:
                    raise RuntimeError("the interruption does not match the selected case")
            elif line.startswith("editor-native-interrupt-cancelled:"):
                if native_target is None or not mouse.held or interrupt_tail:
                    raise RuntimeError("the cancellation must precede the original release")
                if "tail=release-only" not in line:
                    if retired_target is not None:
                        _, frame = coordinates(log)
                        native_target = Point(frame[0] + 30, frame[1] + 10)
                    mouse.move(Point(native_target.x - 15, native_target.y))
                    time.sleep(0.12)
                    mouse.move(native_target)
                    time.sleep(0.12)
                mouse.release()
                assert process.stdin is not None
                process.stdin.write("native-interrupt-tail-sent\n")
                process.stdin.flush()
                native_target = None
                interrupt_tail = True
            elif line.startswith("editor-native-interrupt-target-retired:"):
                viewport, window = shlex.split(line.split(":", 1)[1])
                if case != "native-cancel-target-close" or not mouse.held:
                    raise RuntimeError("target retirement must interrupt the original held drag")
                old_window = native_windows[viewport]
                if int(window) == 0:
                    raise RuntimeError("target retirement needs a concrete native identity")
                retirement_deadline = time.monotonic() + 3
                while old_window in {item["kCGWindowNumber"] for item in mouse.windows(process.pid)}:
                    if time.monotonic() >= retirement_deadline:
                        raise RuntimeError("the interrupted target OS window did not retire")
                    time.sleep(0.02)
                retired_target = (viewport, old_window)
                del native_windows[viewport]
                assert process.stdin is not None
                process.stdin.write("native-interrupt-target-retirement-observed\n")
                process.stdin.flush()
            elif line.startswith("editor-native-interrupt-recreated:"):
                old_viewport, _, viewport, _ = shlex.split(line.split(":", 1)[1])
                if retired_target is None or old_viewport != retired_target[0] or viewport == old_viewport:
                    raise RuntimeError("the replacement target must use a fresh viewport identity")
                recreated_target = True
            elif line.startswith("editor-native-interrupt-verified:"):
                if not interrupt_tail or interrupt_verified:
                    raise RuntimeError("native interruption verification is out of order")
                interrupt_verified = True
                if "continuation=true" in line:
                    if not case.startswith("native-change-"):
                        raise RuntimeError("only geometry changes preserve the original drag")
                    drags += 1
            elif line.startswith("editor-native-outside-observed:"):
                if native_target is None or not mouse.held or drags:
                    raise RuntimeError("held outside receipt does not match the initial native drag")
                mouse.move(Point(native_target.x - 25, native_target.y))
                time.sleep(0.12)
                mouse.move(native_target)
            elif line.startswith("editor-native-empty-central:"):
                viewport, _ = shlex.split(line.split(":", 1)[1])
                child = native_windows[viewport]
                if (case not in ("native-inspector-first", "native-cancel-escape", "native-cancel-deactivate",
                                  "native-change-resize", "native-change-zoom", "native-cancel-target-close")
                        or drags != 4):
                    raise RuntimeError("only the drained central Child may request native close")
                current = {window["kCGWindowNumber"] for window in mouse.windows(process.pid)}
                if child not in current or native_windows["FFFF"] not in current:
                    raise RuntimeError("the empty central Child and original Root must remain alive")
                mouse.close_window(process.pid, child)
            elif line.startswith("editor-native-retired:"):
                root = native_windows.get("FFFF")
                children = set(native_windows.values()) - {root}
                if root is None or len(children) != 1:
                    raise RuntimeError("native retirement requires the original Root and one Child")
                retirement_deadline = time.monotonic() + 3
                while True:
                    current = {window["kCGWindowNumber"] for window in mouse.windows(process.pid)}
                    if root not in current:
                        raise RuntimeError("native retirement destroyed the original Root")
                    if not children & current:
                        break
                    if time.monotonic() >= retirement_deadline:
                        raise RuntimeError("the emptied Child's OS window did not retire")
                    time.sleep(0.02)
                native_retired = True
                assert process.stdin is not None
                process.stdin.write("native-retirement-observed\n")
                process.stdin.flush()
            elif line.startswith((
                "editor-docking-select-target:",
                "editor-docking-ready:", "editor-docking-resize-ready:",
            )):
                _, *arguments = line.split(":", 1)[1].split()
                values = list(map(float, arguments))
                scale, frame = coordinates(log)
                mouse.activate(process.pid)

                def point(x: float, y: float) -> Point:
                    return Point(frame[0] + x / scale, frame[1] + y / scale)

                if line.startswith("editor-docking-select-target:"):
                    mouse.move(point(*values))
                    time.sleep(0.12)
                    mouse.press()
                    mouse.release()
                    continue
                sx, sy, tx, ty = values
                is_tab = line.startswith("editor-docking-ready:")
                reenter = is_tab and drags == 0 and case.startswith("drain-")
                drags += int(is_tab)
                mouse.move(point(sx, sy))
                time.sleep(0.12)
                mouse.press()
                time.sleep(0.12)
                for step in range(1, 13):
                    current = point(
                        sx + (tx - sx) * step / 12,
                        sy + (ty - sy) * step / 12,
                    )
                    mouse.move(current)
                    time.sleep(0.025)
                    if reenter and step == 4:
                        mouse.leave_and_return(frame, current)
                time.sleep(0.2)
                mouse.release()
            elif line.startswith("editor-docking-complete:"):
                completed = True
        if not eof_seen:
            raise RuntimeError(f"editor docking timed out for {case}; artifacts={artifacts}")
        status = process.wait(timeout=5)
        failed |= "\tfatal\t" in log.read_text()
        if focus_case:
            failed |= drags != 2 or not focus_verified
        elif case.startswith("native-") and (drags != 4 or not native_retired):
            failed = True
        if interrupt_case and not interrupt_verified:
            failed = True
        if case.startswith("content-") and content_controls != {"Canvas", "Zoom", "Text", "Scroll"}:
            failed = True
        if case == "native-cancel-target-close" and not recreated_target:
            failed = True
        if status or not completed or failed:
            raise RuntimeError(
                f"editor docking failed for {case}: exit={status}, "
                f"completed={completed}, runtime_failed={failed}; "
                f"artifacts={artifacts}"
            )
    finally:
        try:
            mouse.release()
        finally:
            try:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=5)
            finally:
                reader.join(timeout=3)
                process.stdout.close()
                if process.stdin is not None:
                    process.stdin.close()


def main() -> None:
    if sys.platform != "darwin":
        raise SystemExit("this driver requires macOS")
    cases = [
        "outline", "console", "inspector", "preview", "profiler",
        "drain-inspector-first", "drain-preview-first",
        "native-inspector-first", "native-preview-first",
        "native-cancel-escape", "native-cancel-deactivate",
        "content-cancel-deactivate", "content-release-outside",
        "native-change-resize", "native-change-zoom", "native-cancel-target-close",
        *LIVE_CASES,
    ]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--case", choices=[*cases, PARTIAL_FOCUS_CASE], action="append", dest="cases")
    arguments = parser.parse_args()
    binary = arguments.binary.resolve(strict=True)
    selected = arguments.cases or cases
    mouse = Mouse()
    artifacts = Path(tempfile.mkdtemp(prefix="dockspace-macos-docking-"))
    print(f"macOS docking artifacts: {artifacts}", flush=True)
    try:
        desktop = MacOSDesktop(mouse, artifacts, needs_helper=bool(set(selected) & {
            "content-cancel-deactivate", "native-cancel-deactivate", "live-deactivate", "live-foreign",
        }))
        for case in selected:
            if case in LIVE_CASES:
                run_live_case(binary, case, artifacts, desktop)
            else:
                run_case(binary, case, artifacts, desktop)
    finally:
        mouse.restore()
    print(f"editor-macos: PASS; {len(selected)} real-input journeys", flush=True)


if __name__ == "__main__":
    main()
