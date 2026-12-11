//! Exercises native window control from the main thread in a macOS desktop session.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("macos_gui_smoke requires a macOS desktop session.");
}

#[cfg(target_os = "macos")]
fn main() {
    let mtm = objc2::MainThreadMarker::new().expect("AppKit smoke must run on the main thread");
    objc2::rc::autoreleasepool(|_| smoke::run(mtm));
    println!("AppKit window smoke passed.");
}

#[cfg(target_os = "macos")]
mod smoke {
    use std::ptr::NonNull;
    use std::time::{Duration, Instant};

    use dockspace::{PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
    use dockspace_os::{
        NativeWindowState, configure_provisional_window, monitor_work_areas, move_window,
        set_window_dark_mode, set_window_state, set_window_visible, window_client_origin,
        window_outer_bounds, window_placement_snapshot,
    };
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAppearanceCustomization, NSApplication, NSApplicationActivationPolicy,
        NSBackingStoreType, NSEventMask, NSPopUpMenuWindowLevel, NSView, NSWindow,
        NSWindowCollectionBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString, ns_string,
    };
    use raw_window_handle::{AppKitWindowHandle, WindowHandle};

    struct SmokeWindow(Retained<NSWindow>);

    impl SmokeWindow {
        #[allow(
            unsafe_code,
            reason = "The AppKit window is allocated on main and retained until close."
        )]
        fn new(mtm: MainThreadMarker, style: NSWindowStyleMask, title: &NSString) -> Self {
            let window = unsafe {
                let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 220.0)),
                    style,
                    NSBackingStoreType::Buffered,
                    false,
                );
                window.setReleasedWhenClosed(false);
                window
            };
            window.setTitle(title);
            Self(window)
        }
    }

    impl Drop for SmokeWindow {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    #[allow(
        unsafe_code,
        reason = "The handle cannot outlive its live AppKit view."
    )]
    fn view_handle(view: &NSView) -> WindowHandle<'_> {
        let handle = AppKitWindowHandle::new(NonNull::from(view).cast());
        unsafe { WindowHandle::borrow_raw(handle.into()) }
    }

    #[allow(
        unsafe_code,
        reason = "AppKit initializes the immutable default run loop mode."
    )]
    fn wait_for(app: &NSApplication, operation: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {operation}"
            );
            autoreleasepool(|_| {
                let until = NSDate::dateWithTimeIntervalSinceNow(0.02);
                if let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&until),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                ) {
                    app.sendEvent(&event);
                }
                app.updateWindows();
            });
        }
    }

    fn assert_bounds(
        handle: WindowHandle<'_>,
        origin: PhysicalPoint,
        size: PhysicalSize,
    ) -> PhysicalRect {
        let bounds = window_outer_bounds(handle).expect("native outer bounds");
        let expected =
            PhysicalRect::new(origin.x(), origin.y(), size.width(), size.height()).unwrap();
        assert!(
            [
                bounds.x() - expected.x(),
                bounds.y() - expected.y(),
                bounds.width() - expected.width(),
                bounds.height() - expected.height(),
            ]
            .into_iter()
            .all(|delta| delta.abs() <= 1.0),
            "expected {expected:?}, got {bounds:?}"
        );
        bounds
    }

    fn check_detached_view(mtm: MainThreadMarker, origin: PhysicalPoint, size: PhysicalSize) {
        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        let handle = view_handle(&view);
        assert!(view.window().is_none());
        assert!(!set_window_dark_mode(handle, true));
        assert!(!set_window_visible(handle, true));
        assert!(!set_window_state(handle, NativeWindowState::Normal));
        assert!(!move_window(handle, origin, Some(size)));
        assert!(window_outer_bounds(handle).is_none());
        assert!(window_client_origin(handle).is_none());
        assert!(window_placement_snapshot(handle).is_none());
        assert!(!configure_provisional_window(handle, origin, size, true));
    }

    pub(super) fn run(mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        assert!(app.setActivationPolicy(NSApplicationActivationPolicy::Regular));
        app.finishLaunching();
        let monitors = monitor_work_areas();
        let primary = monitors
            .iter()
            .find(|monitor| monitor.is_primary)
            .expect("primary display");
        assert_eq!(primary.desktop_unit_scale, ScaleFactor::new(1.0).unwrap());
        assert!(primary.work_area.width() > 0.0 && primary.work_area.height() > 0.0);
        let origin =
            PhysicalPoint::new(primary.work_area.x() + 64.0, primary.work_area.y() + 64.0).unwrap();
        let size = PhysicalSize::new(384.0, 260.0).unwrap();
        check_detached_view(mtm, origin, size);

        let window = SmokeWindow::new(
            mtm,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            ns_string!("Dockspace AppKit smoke"),
        );
        let view = window.0.contentView().expect("window content view");
        let handle = view_handle(&view);
        for (dark, name) in [
            (true, ns_string!("NSAppearanceNameDarkAqua")),
            (false, ns_string!("NSAppearanceNameAqua")),
        ] {
            assert!(set_window_dark_mode(handle, dark));
            assert_eq!(&*window.0.appearance().unwrap().name(), name);
        }

        assert!(move_window(handle, origin, Some(size)));
        assert_bounds(handle, origin, size);
        let moved = PhysicalPoint::new(origin.x() + 32.0, origin.y() + 26.0).unwrap();
        assert!(move_window(handle, moved, None));
        let normal = assert_bounds(handle, moved, size);
        let client_origin = window_client_origin(handle).expect("native client origin");
        assert!(normal.contains(client_origin) && client_origin.y() > normal.y());
        let placed = window_placement_snapshot(handle).expect("native placement");
        assert_eq!(placed.state, NativeWindowState::Normal);
        assert_eq!(placed.normal_bounds, Some(normal));
        assert!(placed.desktop_coordinates_are_logical);

        assert!(set_window_visible(handle, true));
        wait_for(&app, "show", || window.0.isVisible());
        assert!(set_window_visible(handle, false));
        wait_for(&app, "hide", || !window.0.isVisible());
        assert!(set_window_visible(handle, true));
        wait_for(&app, "show", || window.0.isVisible());

        for state in [
            NativeWindowState::Maximized,
            NativeWindowState::Normal,
            NativeWindowState::Minimized,
            NativeWindowState::Normal,
        ] {
            assert!(set_window_state(handle, state));
            wait_for(&app, "requested window state", || {
                window_placement_snapshot(handle).is_some_and(|placement| placement.state == state)
            });
            let placed = window_placement_snapshot(handle).unwrap();
            assert_eq!(
                placed.normal_bounds,
                (state == NativeWindowState::Normal).then_some(normal)
            );
            assert_eq!(
                window_outer_bounds(handle).is_none(),
                state == NativeWindowState::Minimized
            );
        }

        let preview = SmokeWindow::new(
            mtm,
            NSWindowStyleMask::Borderless,
            ns_string!("Dockspace preview"),
        );
        let view = preview.0.contentView().expect("preview content view");
        let handle = view_handle(&view);
        assert!(configure_provisional_window(handle, origin, size, true));
        wait_for(&app, "show preview", || preview.0.isVisible());
        let preview_bounds = assert_bounds(handle, origin, size);
        assert_eq!(window_client_origin(handle), Some(preview_bounds.min()));
        assert!(preview.0.ignoresMouseEvents());
        assert_eq!(preview.0.level(), NSPopUpMenuWindowLevel);
        assert!(preview.0.collectionBehavior().contains(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Transient,
        ));
        assert!(configure_provisional_window(handle, moved, size, false));
        wait_for(&app, "hide preview", || !preview.0.isVisible());
        assert_bounds(handle, moved, size);
    }
}
