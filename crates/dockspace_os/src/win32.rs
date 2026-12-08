//! Win32 implementation of `dockspace_os` desktop probing and window control.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows_sys::Win32::Foundation::{FALSE, HWND, LPARAM, POINT, RECT, TRUE};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, ERROR, EnumDisplayMonitors, GetMonitorInfoW,
    GetWindowRgn, HDC, HMONITOR, MONITORINFO, PtInRegion,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsIconic,
    IsWindowVisible, MONITORINFOF_PRIMARY, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
};
use windows_sys::core::BOOL;

use crate::{NativeWindowKey, PlatformCapabilities};

fn extract_hwnd(handle: WindowHandle<'_>) -> Option<HWND> {
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

pub(crate) fn window_key(handle: WindowHandle<'_>) -> Option<NativeWindowKey> {
    extract_hwnd(handle).map(|hwnd| NativeWindowKey::from_raw(hwnd as usize as u64))
}

pub(crate) const fn capabilities() -> PlatformCapabilities {
    PlatformCapabilities {
        desktop_cursor: true,
        window_move: true,
        passthrough: true,
        z_order_hit_test: true,
        monitor_work_areas: true,
        desktop_coordinates_are_logical: false,
    }
}

pub(crate) fn desktop_cursor_position() -> Option<PhysicalPoint> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid mutable stack `POINT` out-parameter for `GetCursorPos`.
    let ok = unsafe { GetCursorPos(&raw mut pt) };
    if ok == 0 {
        return None;
    }
    PhysicalPoint::new(f64::from(pt.x), f64::from(pt.y)).ok()
}

pub(crate) fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    let hwnd = extract_hwnd(handle)?;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a valid out-parameter; `GetWindowRect` validates `hwnd` and returns 0 on error.
    let ok = unsafe { GetWindowRect(hwnd, &raw mut rect) };
    if ok == 0 {
        return None;
    }
    rect_to_physical(rect)
}

pub(crate) fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    let hwnd = extract_hwnd(handle)?;
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid mutable `POINT`; `ClientToScreen` returns 0 if `hwnd` is invalid.
    let ok = unsafe { ClientToScreen(hwnd, &raw mut pt) };
    if ok == 0 {
        return None;
    }
    PhysicalPoint::new(f64::from(pt.x), f64::from(pt.y)).ok()
}

pub(crate) fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let x = outer_origin.x().round() as i32;
    let y = outer_origin.y().round() as i32;
    let (w, h, size_flag) = match outer_size {
        Some(size) => (
            size.width().round().max(1.0) as i32,
            size.height().round().max(1.0) as i32,
            0,
        ),
        None => (0, 0, SWP_NOSIZE),
    };
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | size_flag;
    // SAFETY: `SetWindowPos` safely validates `hwnd`; `null_mut()` is ignored when `SWP_NOZORDER` is set.
    unsafe { SetWindowPos(hwnd, null_mut(), x, y, w, h, flags) != 0 }
}

pub(crate) fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let mask = (WS_EX_TRANSPARENT | WS_EX_NOACTIVATE) as isize;
    // SAFETY: Reading and updating `GWL_EXSTYLE` on a caller-supplied `HWND` is standard Win32 usage.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = if passthrough {
            current | mask
        } else {
            current & !mask
        };
        if next == current {
            true
        } else {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            ) != 0
        }
    }
}

pub(crate) fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
    // SAFETY: `ShowWindow` validates `hwnd` and toggles visibility without activating when `SW_SHOWNOACTIVATE` is used.
    unsafe {
        let _ = ShowWindow(hwnd, cmd);
    }
    true
}

struct HitTestCtx<'a> {
    x: i32,
    y: i32,
    exclude: &'a [NativeWindowKey],
    found: Option<NativeWindowKey>,
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` is a valid `u32` buffer matching `size_of::<u32>()` for `DWMWA_CLOAKED`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

fn is_click_through(ex_style: u32) -> bool {
    let mask = WS_EX_LAYERED | WS_EX_TRANSPARENT;
    ex_style & mask == mask
}

fn window_relative_point(rect: RECT, x: i32, y: i32) -> Option<(i32, i32)> {
    if (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y) {
        Some((x.checked_sub(rect.left)?, y.checked_sub(rect.top)?))
    } else {
        None
    }
}

fn window_region_contains_point(hwnd: HWND, x: i32, y: i32) -> bool {
    // SAFETY: `GetWindowRgn` copies the region into our GDI handle. We own and delete the
    // handle after the query, including when the window has no custom region.
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_null() {
            return true;
        }
        let contains = GetWindowRgn(hwnd, region) == ERROR || PtInRegion(region, x, y) != 0;
        DeleteObject(region);
        contains
    }
}

unsafe extern "system" fn enum_window_hit_test(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is a valid pointer to `HitTestCtx` created in `window_at_desktop_point`
    // and alive for the synchronous duration of `EnumWindows`.
    let ctx = unsafe { &mut *(lparam as *mut HitTestCtx<'_>) };
    let key = NativeWindowKey::from_raw(hwnd as usize as u64);
    if ctx.exclude.contains(&key) {
        return TRUE;
    }

    // SAFETY: Standard Win32 window state queries on the enumerated `HWND`.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return TRUE;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if is_click_through(ex_style) {
            return TRUE;
        }
        if is_window_cloaked(hwnd) {
            return TRUE;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &raw mut rect) != 0
            && let Some((x, y)) = window_relative_point(rect, ctx.x, ctx.y)
            && window_region_contains_point(hwnd, x, y)
        {
            ctx.found = Some(key);
            return FALSE;
        }
    }
    TRUE
}

pub(crate) fn window_at_desktop_point(
    point: PhysicalPoint,
    exclude: &[NativeWindowKey],
) -> Option<NativeWindowKey> {
    let mut ctx = HitTestCtx {
        x: point.x().round() as i32,
        y: point.y().round() as i32,
        exclude,
        found: None,
    };
    // SAFETY: `EnumWindows` invokes `enum_window_hit_test` synchronously on the current thread
    // while `ctx` stays pinned on the stack.
    unsafe {
        let _ = EnumWindows(Some(enum_window_hit_test), (&raw mut ctx) as LPARAM);
    }
    ctx.found
}

unsafe extern "system" fn enum_monitor_cb(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` points to the `Vec<MonitorWorkArea>` on the caller's stack for the
    // synchronous duration of `EnumDisplayMonitors`.
    let out = unsafe { &mut *(lparam as *mut Vec<MonitorWorkArea>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    // SAFETY: `info.cbSize` is initialized to `size_of::<MONITORINFO>()`.
    let ok = unsafe { GetMonitorInfoW(hmonitor, &raw mut info) };
    if ok == 0 {
        return TRUE;
    }

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    // SAFETY: Valid `HMONITOR` from `EnumDisplayMonitors` and valid out-pointers.
    let hr =
        unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y) };
    let scale = if hr == 0 && dpi_x > 0 {
        f64::from(dpi_x) / 96.0
    } else {
        1.0
    };
    let scale_factor =
        ScaleFactor::new(scale).unwrap_or_else(|_| ScaleFactor::new(1.0).expect("1.0"));
    if let (Some(bounds), Some(work_area)) = (
        rect_to_physical(info.rcMonitor),
        rect_to_physical(info.rcWork),
    ) {
        out.push(MonitorWorkArea::physical(
            work_area,
            bounds,
            scale_factor,
            (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
        ));
    }
    TRUE
}

pub(crate) fn monitor_work_areas() -> Vec<MonitorWorkArea> {
    let mut out = Vec::new();
    // SAFETY: `EnumDisplayMonitors` invokes `enum_monitor_cb` synchronously while `out` lives on stack.
    unsafe {
        let _ = EnumDisplayMonitors(
            null_mut(),
            null_mut(),
            Some(enum_monitor_cb),
            (&raw mut out) as LPARAM,
        );
    }
    out
}

fn rect_to_physical(rect: RECT) -> Option<PhysicalRect> {
    let x = f64::from(rect.left);
    let y = f64::from(rect.top);
    let width = (f64::from(rect.right) - x).max(0.0);
    let height = (f64::from(rect.bottom) - y).max(0.0);
    PhysicalRect::new(x, y, width, height).ok()
}

#[cfg(test)]
mod tests {
    use std::ptr::null;

    use windows_sys::Win32::Graphics::Gdi::{CombineRgn, RGN_DIFF, SetWindowRgn};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};

    use super::*;

    #[test]
    fn win32_capabilities_and_monitors_work() {
        let caps = capabilities();
        assert!(caps.supports_live_tear_off());
        assert!(!caps.desktop_coordinates_are_logical);
        let monitors = monitor_work_areas();
        assert!(!monitors.is_empty(), "expected at least one OS monitor");
        assert!(monitors.iter().any(|m| m.is_primary));
        for m in &monitors {
            assert!(m.bounds.width() > 0.0 && m.bounds.height() > 0.0);
            assert!(m.scale_factor.get() > 0.0);
            assert_eq!(m.desktop_unit_scale, m.scale_factor);
        }
        if let Some(pt) = desktop_cursor_position() {
            assert!(pt.x().is_finite() && pt.y().is_finite());
            let _ = window_at_desktop_point(pt, &[]);
        }
    }

    #[test]
    fn only_layered_transparent_windows_are_click_through() {
        assert!(!is_click_through(0));
        assert!(!is_click_through(WS_EX_TRANSPARENT | WS_EX_NOACTIVATE));
        assert!(!is_click_through(WS_EX_LAYERED));
        assert!(is_click_through(WS_EX_LAYERED | WS_EX_TRANSPARENT));
    }

    #[test]
    fn window_coordinates_are_relative_to_the_top_left_corner() {
        let rect = RECT {
            left: -200,
            top: -100,
            right: 100,
            bottom: 100,
        };
        assert_eq!(
            rect_to_physical(rect),
            PhysicalRect::new(-200.0, -100.0, 300.0, 200.0).ok()
        );
        assert_eq!(window_relative_point(rect, -200, -100), Some((0, 0)));
        assert_eq!(window_relative_point(rect, -150, -70), Some((50, 30)));
        assert_eq!(window_relative_point(rect, -201, -100), None);
        assert_eq!(window_relative_point(rect, 100, 0), None);
        assert_eq!(window_relative_point(rect, 0, 100), None);
    }

    #[test]
    fn window_region_rejects_a_cutout() {
        // SAFETY: `STATIC` is a built-in window class and this popup is created hidden.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!hwnd.is_null());
        let unshaped_hit = window_region_contains_point(hwnd, 50, 50);
        // SAFETY: Both regions are owned by this test. `SetWindowRgn` takes ownership of
        // `region` on success, and `DestroyWindow` releases the window and its region.
        let (installed, solid_hit, cutout_hit) = unsafe {
            let region = CreateRectRgn(0, 0, 100, 100);
            let cutout = CreateRectRgn(25, 25, 75, 75);
            let installed = !region.is_null()
                && !cutout.is_null()
                && CombineRgn(region, region, cutout, RGN_DIFF) != ERROR
                && SetWindowRgn(hwnd, region, FALSE) != 0;
            if !installed && !region.is_null() {
                DeleteObject(region);
            }
            if !cutout.is_null() {
                DeleteObject(cutout);
            }
            let solid_hit = window_region_contains_point(hwnd, 10, 10);
            let cutout_hit = window_region_contains_point(hwnd, 50, 50);
            DestroyWindow(hwnd);
            (installed, solid_hit, cutout_hit)
        };
        assert!(unshaped_hit);
        assert!(installed);
        assert!(solid_hit);
        assert!(!cutout_hit);
    }
}
