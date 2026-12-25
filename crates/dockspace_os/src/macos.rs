//! macOS `AppKit` implementation of `dockspace_os` desktop probing and window control.

#![allow(unsafe_code)]

use std::collections::HashSet;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSEvent, NSPopUpMenuWindowLevel, NSScreen, NSView,
    NSWindow, NSWindowCollectionBehavior,
};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSSize, ns_string};
use raw_window_handle::{RawWindowHandle, WindowHandle};

use crate::coords::appkit::{
    appkit_rect_top_left, appkit_to_top_left_point, appkit_to_top_left_rect,
    top_left_to_appkit_point, top_left_to_appkit_rect,
};
use crate::{
    NativeMonitor, NativeWindowKey, NativeWindowPlacementSnapshot, NativeWindowState,
    PlatformCapabilities,
};

fn primary_screen_height(screens: &NSArray<NSScreen>) -> Option<f64> {
    Some(screens.firstObject()?.frame().size.height)
}

fn rect_components(rect: NSRect) -> (f64, f64, f64, f64) {
    (
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    )
}

fn desktop_rect(rect: NSRect, primary_height: f64) -> Option<PhysicalRect> {
    appkit_to_top_left_rect(rect_components(rect), primary_height)
}

fn extract_ns_view(handle: WindowHandle<'_>, _mtm: MainThreadMarker) -> Option<&NSView> {
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return None;
    };
    let view_ptr = h.ns_view.as_ptr().cast::<NSView>();
    // SAFETY: The borrowed `WindowHandle` guarantees a live `NSView` for this call.
    // The main-thread marker permits access to the view and its window on this thread.
    unsafe { view_ptr.as_ref() }
}

fn extract_ns_window(
    handle: WindowHandle<'_>,
    mtm: MainThreadMarker,
) -> Option<Retained<NSWindow>> {
    extract_ns_view(handle, mtm)?.window()
}

pub(crate) fn window_key(handle: WindowHandle<'_>) -> Option<NativeWindowKey> {
    let mtm = MainThreadMarker::new()?;
    let window = extract_ns_window(handle, mtm)?;
    let num = window.windowNumber();
    if num <= 0 {
        return None;
    }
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

pub(crate) fn window_placement(handle: WindowHandle<'_>) -> Option<NativeWindowPlacementSnapshot> {
    let mtm = MainThreadMarker::new()?;
    let window = extract_ns_window(handle, mtm)?;
    let state = if window.isMiniaturized() {
        NativeWindowState::Minimized
    } else if window.isZoomed() {
        NativeWindowState::Maximized
    } else {
        NativeWindowState::Normal
    };
    let normal_bounds = if state == NativeWindowState::Normal {
        primary_screen_height(&NSScreen::screens(mtm))
            .and_then(|height| desktop_rect(window.frame(), height))
    } else {
        None
    };
    Some(NativeWindowPlacementSnapshot {
        normal_bounds,
        state,
        desktop_coordinates_are_logical: true,
    })
}

pub(crate) fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    let mtm = MainThreadMarker::new()?;
    let primary_height = primary_screen_height(&NSScreen::screens(mtm))?;
    let view = extract_ns_view(handle, mtm)?;
    let window = view.window()?;
    if window.isMiniaturized() {
        return None;
    }
    let in_window = view.convertRect_toView(view.bounds(), None);
    let in_screen = window.convertRectToScreen(in_window);
    appkit_rect_top_left(rect_components(in_screen), primary_height)
}

/// Calls `setFrame:display:` for a resize or `setFrameOrigin:` for a move. Use the host's
/// event-loop or deferred boundary after releasing the framework's `Window` and `App` borrows.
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

pub(crate) fn prepare_preview(handle: WindowHandle<'_>) -> bool {
    let Some(window) = MainThreadMarker::new().and_then(|mtm| extract_ns_window(handle, mtm))
    else {
        return false;
    };
    apply_preview_style(&window);
    true
}

fn apply_preview_style(window: &NSWindow) {
    window.setIgnoresMouseEvents(true);
    // Keep the drag preview floating above sibling pop-out windows and across Spaces/fullscreen.
    window.setLevel(NSPopUpMenuWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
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

pub(crate) fn set_window_dark_mode(handle: WindowHandle<'_>, dark: bool) -> bool {
    let Some(window) = MainThreadMarker::new().and_then(|mtm| extract_ns_window(handle, mtm))
    else {
        return false;
    };
    let name = if dark {
        ns_string!("NSAppearanceNameDarkAqua")
    } else {
        ns_string!("NSAppearanceNameAqua")
    };
    let Some(appearance) = NSAppearance::appearanceNamed(name) else {
        return false;
    };
    window.setAppearance(Some(&appearance));
    true
}

pub(crate) fn set_window_state(handle: WindowHandle<'_>, state: NativeWindowState) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(window) = extract_ns_window(handle, mtm) else {
        return false;
    };
    if state == NativeWindowState::Minimized {
        if !window.isMiniaturized() {
            window.miniaturize(None);
        }
    } else {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
        if window.isZoomed() != (state == NativeWindowState::Maximized) {
            window.zoom(None);
        }
    }
    true
}

/// Calls `setFrame:display:`. Use the host's event-loop or deferred boundary after releasing
/// the framework's `Window` and `App` borrows.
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
    apply_preview_style(&window);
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::ptr::{NonNull, null_mut};

    use objc2::MainThreadMarker;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSAppearance;
    use objc2_foundation::ns_string;
    use raw_window_handle::{AppKitWindowHandle, RawWindowHandle, WebWindowHandle, WindowHandle};

    use crate::{
        NativeWindowState, capabilities, configure_provisional_window, monitor_work_areas,
        move_window, set_window_dark_mode, set_window_state, set_window_visible,
        window_client_origin, window_outer_bounds, window_placement_snapshot,
    };
    use dockspace::{PhysicalPoint, PhysicalSize};

    #[test]
    fn window_operations_reject_invalid_handles() {
        let null_handle = NonNull::new(null_mut()).map(AppKitWindowHandle::new);
        assert!(null_handle.is_none());
        let foreign = RawWindowHandle::Web(WebWindowHandle::new(1));
        // SAFETY: A web window handle contains only an integer ID.
        let handle = unsafe { WindowHandle::borrow_raw(foreign) };
        let origin = PhysicalPoint::new(50.0, 70.0).unwrap();
        let size = PhysicalSize::new(300.0, 240.0).unwrap();

        assert!(!set_window_dark_mode(handle, true));
        assert!(!set_window_dark_mode(handle, false));
        assert!(!set_window_visible(handle, true));
        for state in [
            NativeWindowState::Normal,
            NativeWindowState::Minimized,
            NativeWindowState::Maximized,
        ] {
            assert!(!set_window_state(handle, state));
        }
        assert!(!move_window(handle, origin, None));
        assert!(!move_window(handle, origin, Some(size)));
        assert!(crate::window_geometry(handle).is_none());
        assert!(crate::window_placement(handle).is_none());
        assert!(window_outer_bounds(handle).is_none());
        assert!(window_client_origin(handle).is_none());
        assert!(window_placement_snapshot(handle).is_none());
        assert!(!configure_provisional_window(handle, origin, size, true));
    }

    #[test]
    fn aqua_appearances_are_resolved_at_runtime() {
        autoreleasepool(|_| {
            for name in [
                ns_string!("NSAppearanceNameDarkAqua"),
                ns_string!("NSAppearanceNameAqua"),
            ] {
                let appearance =
                    NSAppearance::appearanceNamed(name).expect("available AppKit appearance");
                assert_eq!(&*appearance.name(), name);
            }
        });
    }

    #[test]
    fn appkit_capabilities_and_monitor_probe_are_safe_off_main() {
        let caps = capabilities();
        assert!(caps.supports_live_tear_off());
        assert!(caps.desktop_coordinates_are_logical);
        let monitors = std::thread::spawn(|| {
            assert!(MainThreadMarker::new().is_none());
            monitor_work_areas()
        })
        .join()
        .expect("worker thread should not panic");
        assert_eq!(monitors, [] as [dockspace::MonitorWorkArea; 0]);
    }
}
