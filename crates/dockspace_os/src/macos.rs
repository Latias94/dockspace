//! macOS `AppKit` implementation of `dockspace_os` desktop probing and window control.

#![allow(unsafe_code)]

use std::collections::HashSet;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSEvent, NSPopUpMenuWindowLevel, NSScreen, NSView, NSWindow, NSWindowCollectionBehavior,
};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSSize, ns_string};
use raw_window_handle::{RawWindowHandle, WindowHandle};

use crate::coords::{
    appkit_to_top_left_point, appkit_to_top_left_rect, top_left_to_appkit_point,
    top_left_to_appkit_rect,
};
use crate::{
    NativeMonitor, NativeWindowKey, NativeWindowPlacement, NativeWindowState, PlatformCapabilities,
};

fn primary_screen_height(screens: &NSArray<NSScreen>) -> Option<f64> {
    Some(screens.firstObject()?.frame().size.height)
}

fn desktop_rect(rect: NSRect, primary_height: f64) -> Option<PhysicalRect> {
    appkit_to_top_left_rect(
        (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        ),
        primary_height,
    )
}

fn extract_ns_window(
    handle: WindowHandle<'_>,
    _mtm: MainThreadMarker,
) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return None;
    };
    let view_ptr = h.ns_view.as_ptr().cast::<NSView>();
    // SAFETY: The borrowed `WindowHandle` guarantees a live `NSView` for this call.
    // The main-thread marker permits access to the view and its window on this thread.
    let view = unsafe { view_ptr.as_ref()? };
    view.window()
}

pub(crate) fn window_key(handle: WindowHandle<'_>) -> Option<NativeWindowKey> {
    let mtm = MainThreadMarker::new()?;
    let window = extract_ns_window(handle, mtm)?;
    let num = window.windowNumber();
    u64::try_from(num).ok().map(NativeWindowKey::from_raw)
}

pub(crate) const fn capabilities() -> PlatformCapabilities {
    PlatformCapabilities {
        desktop_cursor: true,
        window_move: true,
        passthrough: true,
        z_order_hit_test: true,
        monitor_work_areas: true,
        desktop_coordinates_are_logical: true,
    }
}

pub(crate) fn desktop_cursor_position() -> Option<PhysicalPoint> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let loc = NSEvent::mouseLocation();
    appkit_to_top_left_point((loc.x, loc.y), primary_height)
}

pub(crate) fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let window = extract_ns_window(handle, mtm)?;
    if window.isMiniaturized() {
        return None;
    }
    desktop_rect(window.frame(), primary_height)
}

pub(crate) fn window_placement(handle: WindowHandle<'_>) -> Option<NativeWindowPlacement> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let window = extract_ns_window(handle, mtm)?;
    let state = if window.isMiniaturized() {
        NativeWindowState::Minimized
    } else if window.isZoomed() {
        NativeWindowState::Maximized
    } else {
        NativeWindowState::Normal
    };
    let normal_bounds = desktop_rect(window.frame(), primary_height)?;
    Some(NativeWindowPlacement {
        normal_bounds,
        state,
        desktop_coordinates_are_logical: true,
    })
}

pub(crate) fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let window = extract_ns_window(handle, mtm)?;
    let content = window.contentRectForFrameRect(window.frame());
    desktop_rect(content, primary_height).map(PhysicalRect::min)
}

pub(crate) fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = extract_ns_window(handle, mtm) else {
        return false;
    };
    let Some(primary_height) = primary_screen_height(&NSScreen::screens(mtm)) else {
        return false;
    };
    let size = outer_size.map_or_else(
        || {
            let current = window.frame().size;
            (current.width, current.height)
        },
        |size| (size.width().max(1.0), size.height().max(1.0)),
    );
    let (x, y, width, height) = top_left_to_appkit_rect(outer_origin, size, primary_height);
    let origin = NSPoint::new(x, y);
    if outer_size.is_some() {
        let frame = NSRect::new(origin, NSSize::new(width, height));
        window.setFrame_display(frame, true);
    } else {
        window.setFrameOrigin(origin);
    }
    true
}

pub(crate) fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = extract_ns_window(handle, mtm) else {
        return false;
    };
    window.setIgnoresMouseEvents(passthrough);
    true
}

pub(crate) fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = extract_ns_window(handle, mtm) else {
        return false;
    };
    if visible {
        window.orderFrontRegardless();
    } else {
        window.orderOut(None);
    }
    true
}

pub(crate) fn configure_provisional_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: PhysicalSize,
    visible: bool,
) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = extract_ns_window(handle, mtm) else {
        return false;
    };
    let Some(primary_height) = primary_screen_height(&NSScreen::screens(mtm)) else {
        return false;
    };
    window.setIgnoresMouseEvents(true);
    // Keep the drag preview floating above sibling pop-out windows and across Spaces/fullscreen.
    window.setLevel(NSPopUpMenuWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
    let (x, y, width, height) = top_left_to_appkit_rect(
        outer_origin,
        (outer_size.width().max(1.0), outer_size.height().max(1.0)),
        primary_height,
    );
    let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
    window.setFrame_display(frame, true);
    if visible {
        window.orderFrontRegardless();
    } else {
        window.orderOut(None);
    }
    true
}

pub(crate) fn window_at_desktop_point(
    point: PhysicalPoint,
    exclude: &[NativeWindowKey],
) -> Option<NativeWindowKey> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let (x, y) = top_left_to_appkit_point(point, primary_height);
    let appkit_pt = NSPoint::new(x, y);
    let mut below: isize = 0;
    let mut visited = HashSet::new();
    for _ in 0..1024 {
        let num = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(appkit_pt, below, mtm);
        if num <= 0 || !visited.insert(num) {
            return None;
        }
        let Ok(raw) = u64::try_from(num) else {
            return None;
        };
        let key = NativeWindowKey::from_raw(raw);
        if !exclude.contains(&key) {
            return Some(key);
        }
        below = num;
    }
    None
}

pub(crate) fn native_monitors() -> Vec<NativeMonitor> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    let Some(primary_height) = primary_screen_height(&screens) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, screen) in screens.iter().enumerate() {
        let scale = ScaleFactor::new(screen.backingScaleFactor())
            .unwrap_or_else(|_| ScaleFactor::new(1.0).expect("1.0"));
        if let (Some(bounds), Some(work_area)) = (
            desktop_rect(screen.frame(), primary_height),
            desktop_rect(screen.visibleFrame(), primary_height),
        ) {
            let id = screen
                .deviceDescription()
                .objectForKey(ns_string!("NSScreenNumber"))
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .map_or(idx as u64, |number| u64::from(number.unsignedIntValue()));
            out.push(NativeMonitor {
                id,
                work_area: MonitorWorkArea::logical_desktop(work_area, bounds, scale, idx == 0),
            });
        }
    }
    out
}
