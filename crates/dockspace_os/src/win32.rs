//! Win32 implementation of `dockspace_os` desktop probing and window control.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows_sys::Win32::Foundation::{
    FALSE, GetLastError, HANDLE, HWND, LPARAM, POINT, RECT, SetLastError, TRUE,
};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, ERROR, EnumDisplayMonitors, GetMonitorInfoW,
    GetWindowRgn, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    PtInRegion,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetCursorPos, GetPropW, GetWindowLongPtrW, GetWindowPlacement,
    GetWindowRect, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    MONITORINFOF_PRIMARY, RemovePropW, SHOW_WINDOW_CMD, SW_HIDE, SW_RESTORE, SW_SHOWMAXIMIZED,
    SW_SHOWMINIMIZED, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetPropW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WINDOWPLACEMENT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};
use windows_sys::core::{BOOL, PCWSTR};

use crate::{
    NativeMonitor, NativeWindowKey, NativeWindowPlacementSnapshot, NativeWindowState,
    PlatformCapabilities,
};

const PASSTHROUGH_STYLE: u32 = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
const PASSTHROUGH_SNAPSHOT: PCWSTR = windows_sys::w!("DockspaceOs.PassthroughExtendedStyle");
const DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY: u32 = 19;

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

fn dwm_extended_frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a valid `RECT` out-parameter matching `size_of::<RECT>()` for `DWMWA_EXTENDED_FRAME_BOUNDS`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
    };
    (hr == 0 && rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

fn raw_window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a valid out-parameter; `GetWindowRect` validates `hwnd` and returns 0 on error.
    let ok = unsafe { GetWindowRect(hwnd, &raw mut rect) };
    (ok != 0).then_some(rect)
}

fn valid_dwm_extended_frame_rect(win_rect: RECT, ext_rect: RECT) -> Option<RECT> {
    if ext_rect.right <= ext_rect.left || ext_rect.bottom <= ext_rect.top {
        return None;
    }
    // On Windows 10/11, a valid extended frame is inset inward from `GetWindowRect` by the
    // invisible DWM resize shadow (typically 0..=8px, up to ~16px at high DPI). Freshly created
    // `WS_EX_NOREDIRECTIONBITMAP` / uncomposed windows can briefly report stale or zero bounds;
    // reject any rect outside this inward-inset envelope and fall back to `GetWindowRect`.
    let valid_edge = |inset: i32| (0..=32).contains(&inset);
    if valid_edge(ext_rect.left - win_rect.left)
        && valid_edge(ext_rect.top - win_rect.top)
        && valid_edge(win_rect.right - ext_rect.right)
        && valid_edge(win_rect.bottom - ext_rect.bottom)
    {
        Some(ext_rect)
    } else {
        None
    }
}

fn visible_window_rect(hwnd: HWND) -> Option<RECT> {
    let win_rect = raw_window_rect(hwnd)?;
    Some(
        dwm_extended_frame_rect(hwnd)
            .and_then(|ext| valid_dwm_extended_frame_rect(win_rect, ext))
            .unwrap_or(win_rect),
    )
}

/// Converts `WINDOWPLACEMENT::rcNormalPosition` to screen coordinates. Win32 already gives
/// tool-window placement in screen coordinates.
fn placement_rect_to_screen(
    rc_normal: RECT,
    monitor_rect: RECT,
    work_rect: RECT,
    ex_style: u32,
) -> Option<PhysicalRect> {
    if ex_style & WS_EX_TOOLWINDOW != 0 {
        return rect_to_physical(rc_normal);
    }
    let dx = work_rect.left.saturating_sub(monitor_rect.left);
    let dy = work_rect.top.saturating_sub(monitor_rect.top);
    rect_to_physical(RECT {
        left: rc_normal.left.saturating_add(dx),
        top: rc_normal.top.saturating_add(dy),
        right: rc_normal.right.saturating_add(dx),
        bottom: rc_normal.bottom.saturating_add(dy),
    })
}

/// Expands a desired visible-frame target rect into the outer `SetWindowPos` rect by compensating
/// for Windows 10/11's invisible DWM resize shadow border (`ext_rect` inset inside `win_rect`).
fn compensate_dwm_frame_insets(
    target_origin: PhysicalPoint,
    target_size: Option<PhysicalSize>,
    win_rect: RECT,
    ext_rect: RECT,
) -> (i32, i32, i32, i32) {
    let left_inset = (ext_rect.left - win_rect.left).clamp(0, 32);
    let top_inset = (ext_rect.top - win_rect.top).clamp(0, 32);
    let right_inset = (win_rect.right - ext_rect.right).clamp(0, 32);
    let bottom_inset = (win_rect.bottom - ext_rect.bottom).clamp(0, 32);
    let x = (target_origin.x().round() as i32).saturating_sub(left_inset);
    let y = (target_origin.y().round() as i32).saturating_sub(top_inset);
    let (w, h) = match target_size {
        Some(size) => (
            (size.width().round().max(1.0) as i32)
                .saturating_add(left_inset)
                .saturating_add(right_inset),
            (size.height().round().max(1.0) as i32)
                .saturating_add(top_inset)
                .saturating_add(bottom_inset),
        ),
        None => (0, 0),
    };
    (x, y, w, h)
}

pub(crate) fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    let hwnd = extract_hwnd(handle)?;
    // Never return Windows' minimized iconic coordinates (`-32000, -32000`).
    // SAFETY: `IsIconic` safely validates `hwnd`.
    if unsafe { IsIconic(hwnd) != 0 } {
        return None;
    }
    visible_window_rect(hwnd).and_then(rect_to_physical)
}

pub(crate) fn window_placement(handle: WindowHandle<'_>) -> Option<NativeWindowPlacementSnapshot> {
    let hwnd = extract_hwnd(handle)?;
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..WINDOWPLACEMENT::default()
    };
    // SAFETY: `wp` is a writable `WINDOWPLACEMENT` with its size set in `length`.
    if unsafe { GetWindowPlacement(hwnd, &raw mut wp) } == 0 {
        return None;
    }
    // SAFETY: `IsIconic` and `IsZoomed` safely query standard Win32 state on `hwnd`.
    let state = unsafe {
        if IsIconic(hwnd) != 0 || wp.showCmd == SW_SHOWMINIMIZED as u32 {
            NativeWindowState::Minimized
        } else if IsZoomed(hwnd) != 0 || wp.showCmd == SW_SHOWMAXIMIZED as u32 {
            NativeWindowState::Maximized
        } else {
            NativeWindowState::Normal
        }
    };
    let normal_bounds = if state == NativeWindowState::Normal {
        visible_window_rect(hwnd).and_then(rect_to_physical)
    } else {
        extended_style(hwnd).and_then(|style| restored_bounds(wp.rcNormalPosition, style))
    };
    Some(NativeWindowPlacementSnapshot {
        normal_bounds,
        state,
        desktop_coordinates_are_logical: false,
    })
}

fn restored_bounds(rect: RECT, ex_style: u32) -> Option<PhysicalRect> {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    if ex_style & WS_EX_TOOLWINDOW == 0 {
        // SAFETY: `rect` is a readable `RECT` and `monitor` is writable with `cbSize` initialized.
        let found = unsafe {
            let hmon = MonitorFromRect(&raw const rect, MONITOR_DEFAULTTONEAREST);
            !hmon.is_null() && GetMonitorInfoW(hmon, &raw mut monitor) != 0
        };
        if !found {
            monitor.rcMonitor = rect;
            monitor.rcWork = rect;
        }
    }
    placement_rect_to_screen(rect, monitor.rcMonitor, monitor.rcWork, ex_style)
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

/// Calls `SetWindowPos`, allowing Win32 to deliver genuine resize notifications. Call on the
/// host's event-loop boundary after releasing framework `Window` and `App` borrows.
pub(crate) fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    // SAFETY: `IsWindowVisible` and `IsIconic` safely inspect `hwnd`.
    let dwm_rects = unsafe {
        if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
            raw_window_rect(hwnd).and_then(|win_rect| {
                let ext_rect = dwm_extended_frame_rect(hwnd)
                    .and_then(|ext| valid_dwm_extended_frame_rect(win_rect, ext))?;
                Some((win_rect, ext_rect))
            })
        } else {
            None
        }
    };
    let (x, y, w, h) = if let Some((win_rect, ext_rect)) = dwm_rects {
        compensate_dwm_frame_insets(outer_origin, outer_size, win_rect, ext_rect)
    } else {
        let (w, h) = match outer_size {
            Some(size) => (
                size.width().round().max(1.0) as i32,
                size.height().round().max(1.0) as i32,
            ),
            None => (0, 0),
        };
        (
            outer_origin.x().round() as i32,
            outer_origin.y().round() as i32,
            w,
            h,
        )
    };
    let size_flag = if outer_size.is_some() { 0 } else { SWP_NOSIZE };
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | size_flag;
    // SAFETY: `SetWindowPos` safely validates `hwnd`; `null_mut()` is ignored when `SWP_NOZORDER` is set.
    unsafe { SetWindowPos(hwnd, null_mut(), x, y, w, h, flags) != 0 }
}

/// Applies preview style and calls `SetWindowPos` for geometry and visibility. Call on the
/// host's event-loop boundary after releasing framework `Window` and `App` borrows.
pub(crate) fn configure_provisional_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: PhysicalSize,
    visible: bool,
) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let x = outer_origin.x().round() as i32;
    let y = outer_origin.y().round() as i32;
    let w = outer_size.width().round().max(1.0) as i32;
    let h = outer_size.height().round().max(1.0) as i32;
    let visibility = if visible {
        SWP_SHOWWINDOW
    } else {
        SWP_HIDEWINDOW
    };
    with_passthrough_style(hwnd, true, WS_EX_TOOLWINDOW, || {
        // SAFETY: Win32 validates the window and accepts `HWND_TOPMOST` as an insert-after value.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED | visibility,
            ) != 0
        }
    })
}

fn extended_style(hwnd: HWND) -> Option<u32> {
    // SAFETY: `GetWindowLongPtrW` validates `hwnd` and returns a scalar for `GWL_EXSTYLE`.
    unsafe {
        SetLastError(0);
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        (current != 0 || GetLastError() == 0).then_some(current)
    }
}

fn remove_passthrough_snapshot(hwnd: HWND) {
    // SAFETY: The key is a static NUL-terminated string. The stored scalar needs no cleanup.
    unsafe { RemovePropW(hwnd, PASSTHROUGH_SNAPSHOT) };
}

fn with_passthrough_style(
    hwnd: HWND,
    enabled: bool,
    extra_style: u32,
    update_frame: impl FnOnce() -> bool,
) -> bool {
    let Some(current) = extended_style(hwnd) else {
        return false;
    };
    // Store the snapshot on the HWND itself so a destroyed window cannot leave an entry
    // behind for a recycled HWND. The nonzero value encodes bits and is never dereferenced.
    // SAFETY: The key is a static NUL-terminated string, and the returned value is opaque.
    let saved = unsafe { GetPropW(hwnd, PASSTHROUGH_SNAPSHOT) } as usize;
    let new_snapshot = enabled && saved == 0;
    let next = if enabled {
        if new_snapshot {
            let snapshot = ((current & PASSTHROUGH_STYLE) as usize + 1) as HANDLE;
            // SAFETY: `SetPropW` stores the scalar as opaque data under the static key.
            if unsafe { SetPropW(hwnd, PASSTHROUGH_SNAPSHOT, snapshot) } == 0 {
                return false;
            }
        }
        // Layered transparency also applies to DirectComposition popups without a bitmap.
        current | PASSTHROUGH_STYLE | extra_style
    } else if saved == 0 {
        return true;
    } else {
        (current & !PASSTHROUGH_STYLE) | ((saved - 1) as u32 & PASSTHROUGH_STYLE)
    };
    if next != current {
        // SAFETY: Win32 validates `hwnd`, and `GWL_EXSTYLE` takes scalar style bits.
        let written = unsafe {
            SetLastError(0);
            let previous = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as _);
            previous != 0 || GetLastError() == 0
        };
        if !written {
            if new_snapshot {
                remove_passthrough_snapshot(hwnd);
            }
            return false;
        }
    }
    // Keep the snapshot through a failed frame refresh so the host can retry or disable.
    if !update_frame() {
        return false;
    }
    if !enabled {
        remove_passthrough_snapshot(hwnd);
    }
    true
}

pub(crate) fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    with_passthrough_style(hwnd, passthrough, 0, || {
        // SAFETY: Win32 validates the window and ignores the insert-after value with `SWP_NOZORDER`.
        unsafe {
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
    })
}

fn show_window(hwnd: HWND, command: SHOW_WINDOW_CMD) -> bool {
    // SAFETY: Both APIs take an HWND by value. `IsWindow` checks for a live window before
    // `ShowWindow`, whose result describes previous visibility.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        let _ = ShowWindow(hwnd, command);
    }
    true
}

pub(crate) fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    let command = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
    extract_hwnd(handle).is_some_and(|hwnd| show_window(hwnd, command))
}

pub(crate) fn set_window_dark_mode(handle: WindowHandle<'_>, dark: bool) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let value: BOOL = if dark { TRUE } else { FALSE };
    [
        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
        DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY,
    ]
    .into_iter()
    .any(|attribute| {
        // SAFETY: DWM validates the HWND and reads one BOOL from the live stack value.
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&raw const value).cast(),
                size_of::<BOOL>() as u32,
            )
        };
        hr == 0
    })
}

pub(crate) fn set_window_state(handle: WindowHandle<'_>, state: NativeWindowState) -> bool {
    let Some(hwnd) = extract_hwnd(handle) else {
        return false;
    };
    let command = match state {
        NativeWindowState::Normal => SW_RESTORE,
        NativeWindowState::Minimized => SW_SHOWMINIMIZED,
        NativeWindowState::Maximized => SW_SHOWMAXIMIZED,
    };
    if !show_window(hwnd, command) {
        return false;
    }
    // A minimized window that was maximized first restores to maximized.
    // SAFETY: `IsZoomed` is a scalar state query and accepts an HWND by value.
    if state == NativeWindowState::Normal && unsafe { IsZoomed(hwnd) != 0 } {
        return show_window(hwnd, SW_RESTORE);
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
        // Prefer DWM extended frame bounds so invisible Windows 10/11 ~7px resize shadows
        // around foreign windows do not trigger false `over_foreign_window` hits.
        if let Some(vis_rect) = visible_window_rect(hwnd)
            && window_relative_point(vis_rect, ctx.x, ctx.y).is_some()
            && let Some(win_rect) = raw_window_rect(hwnd)
            && let Some((rx, ry)) = window_relative_point(win_rect, ctx.x, ctx.y)
            && window_region_contains_point(hwnd, rx, ry)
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
    // SAFETY: `lparam` points to the `Vec<NativeMonitor>` on the caller's stack for the
    // synchronous duration of `EnumDisplayMonitors`.
    let out = unsafe { &mut *(lparam as *mut Vec<NativeMonitor>) };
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
        out.push(NativeMonitor {
            id: hmonitor as usize as u64,
            work_area: MonitorWorkArea::physical(
                work_area,
                bounds,
                scale_factor,
                (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            ),
        });
    }
    TRUE
}

pub(crate) fn native_monitors() -> Vec<NativeMonitor> {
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
    use std::num::NonZeroIsize;
    use std::ptr::null;

    use raw_window_handle::Win32WindowHandle;
    use windows_sys::Win32::Graphics::Gdi::{CombineRgn, RGN_DIFF, SetWindowRgn};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, MSG, PM_NOREMOVE, PeekMessageW, WM_SIZE,
        WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_POPUP, WindowFromPoint,
    };

    use super::*;
    use crate::monitor_work_areas;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new(ex_style: u32, x: i32, y: i32) -> Option<Self> {
            Self::with_style(ex_style, WS_POPUP, x, y, 100, 100)
        }

        fn with_style(
            ex_style: u32,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        ) -> Option<Self> {
            // SAFETY: `BUTTON` is a built-in class and the window has no parent or creation data.
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    windows_sys::w!("BUTTON"),
                    null(),
                    style,
                    x,
                    y,
                    width,
                    height,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            (!hwnd.is_null()).then(|| Self(hwnd))
        }

        fn handle(&self) -> WindowHandle<'_> {
            let hwnd = NonZeroIsize::new(self.0 as isize).unwrap();
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
            // SAFETY: `self` owns the window for the lifetime of this borrow.
            unsafe { WindowHandle::borrow_raw(raw) }
        }

        fn show_topmost(&self) {
            // SAFETY: This guard owns the window and the call runs on its creating thread.
            let ok = unsafe {
                SetWindowPos(
                    self.0,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
            };
            assert_ne!(ok, 0);
        }
    }

    #[test]
    fn window_dark_mode_rejects_an_invalid_hwnd() {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::MIN));
        // SAFETY: HWND is a numeric ID. The platform API must tolerate invalid IDs.
        let handle = unsafe { WindowHandle::borrow_raw(raw) };
        assert!(!crate::set_window_dark_mode(handle, true));
    }

    #[test]
    fn window_dark_mode_toggles_on_a_hidden_hwnd() {
        let Some(window) = TestWindow::with_style(0, WS_OVERLAPPEDWINDOW, 0, 0, 200, 150) else {
            eprintln!("Skipping title bar smoke test: cannot create a window");
            return;
        };
        let attribute = [
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY,
        ]
        .into_iter()
        .find(|&attribute| read_dark_mode(window.0, attribute).is_some());
        let Some(attribute) = attribute else {
            eprintln!("Skipping title bar smoke test: DWM dark mode is not queryable");
            return;
        };
        assert!(crate::set_window_dark_mode(window.handle(), true));
        assert_eq!(read_dark_mode(window.0, attribute), Some(TRUE));
        assert!(crate::set_window_dark_mode(window.handle(), false));
        assert_eq!(read_dark_mode(window.0, attribute), Some(FALSE));
    }

    fn read_dark_mode(hwnd: HWND, attribute: u32) -> Option<BOOL> {
        let mut value: BOOL = FALSE;
        // SAFETY: The HWND is live and DWM receives a correctly sized BOOL out-parameter.
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                attribute,
                (&raw mut value).cast(),
                size_of::<BOOL>() as u32,
            )
        };
        (hr == 0).then_some(value)
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: The window was created and is being dropped on this thread.
            unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn win32_capabilities_and_monitors_work() {
        let caps = capabilities();
        assert!(caps.supports_live_tear_off());
        assert!(!caps.desktop_coordinates_are_logical);
        let monitors = native_monitors();
        assert!(!monitors.is_empty(), "expected at least one OS monitor");
        assert!(monitors.iter().any(|m| m.work_area.is_primary));
        for monitor in monitors {
            assert_ne!(monitor.id, 0);
            let area = monitor.work_area;
            assert!(area.bounds.width() > 0.0 && area.bounds.height() > 0.0);
            assert!(area.scale_factor.get() > 0.0);
            assert_eq!(area.desktop_unit_scale, area.scale_factor);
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
    fn overlapping_popups_respect_passthrough_and_exclusions() {
        let Some(monitor) = monitor_work_areas().into_iter().find(|m| m.is_primary) else {
            eprintln!("Skipping popup hit test: no primary monitor");
            return;
        };
        let area = monitor.work_area;
        let x = (area.x() + area.width() / 2.0) as i32;
        let y = (area.y() + area.height() / 2.0) as i32;
        let Some(bottom) = TestWindow::new(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, x - 50, y - 50) else {
            eprintln!("Skipping popup hit test: cannot create the lower window");
            return;
        };
        let Some(top) = TestWindow::new(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
            x - 50,
            y - 50,
        ) else {
            eprintln!("Skipping popup hit test: cannot create the upper window");
            return;
        };

        bottom.show_topmost();
        top.show_topmost();
        let point = PhysicalPoint::new(f64::from(x), f64::from(y)).unwrap();
        let top_key = window_key(top.handle()).unwrap();
        let bottom_key = window_key(bottom.handle()).unwrap();
        assert_eq!(window_at_desktop_point(point, &[]), Some(top_key));
        assert_eq!(window_at_desktop_point(point, &[top_key]), Some(bottom_key));
        // SAFETY: `WindowFromPoint` queries the desktop at the supplied coordinates.
        assert_eq!(unsafe { WindowFromPoint(POINT { x, y }) }, top.0);

        assert!(set_hit_test_passthrough(top.handle(), true));
        assert_eq!(window_at_desktop_point(point, &[]), Some(bottom_key));
        // SAFETY: `WindowFromPoint` queries the desktop at the supplied coordinates.
        assert_eq!(unsafe { WindowFromPoint(POINT { x, y }) }, bottom.0);

        assert!(set_hit_test_passthrough(top.handle(), false));
        assert_eq!(window_at_desktop_point(point, &[]), Some(top_key));
        assert_eq!(extended_style(top.0).unwrap() & PASSTHROUGH_STYLE, 0);
        // SAFETY: `WindowFromPoint` queries the desktop at the supplied coordinates.
        assert_eq!(unsafe { WindowFromPoint(POINT { x, y }) }, top.0);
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
        let Some(window) = TestWindow::new(0, 0, 0) else {
            eprintln!("Skipping region hit test: cannot create a window");
            return;
        };
        let hwnd = window.0;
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
            (installed, solid_hit, cutout_hit)
        };
        assert!(unshaped_hit);
        assert!(installed);
        assert!(solid_hit);
        assert!(!cutout_hit);
    }

    #[test]
    fn standard_window_placement_applies_taskbar_and_secondary_monitor_offsets() {
        // Bottom taskbar: work area origin matches monitor origin (0, 0) -> no offset.
        let bottom_bar = placement_rect_to_screen(
            RECT {
                left: 100,
                top: 80,
                right: 700,
                bottom: 500,
            },
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            0,
        );
        assert_eq!(
            bottom_bar,
            PhysicalRect::new(100.0, 80.0, 600.0, 420.0).ok()
        );

        // Top + left taskbar (48px left, 32px top): workspace coords shift back to screen coords.
        let top_left_bar = placement_rect_to_screen(
            RECT {
                left: 20,
                top: 10,
                right: 420,
                bottom: 310,
            },
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            RECT {
                left: 48,
                top: 32,
                right: 1920,
                bottom: 1080,
            },
            0,
        );
        assert_eq!(
            top_left_bar,
            PhysicalRect::new(68.0, 42.0, 400.0, 300.0).ok()
        );

        // Negative secondary monitor to the left of primary.
        let neg_mon = placement_rect_to_screen(
            RECT {
                left: -1200,
                top: 50,
                right: -600,
                bottom: 550,
            },
            RECT {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1080,
            },
            RECT {
                left: -1920,
                top: 40,
                right: 0,
                bottom: 1080,
            },
            0,
        );
        assert_eq!(neg_mon, PhysicalRect::new(-1200.0, 90.0, 600.0, 500.0).ok());
    }

    #[test]
    fn tool_window_placement_keeps_screen_coordinates_with_top_and_left_taskbars() {
        let monitor = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let work = RECT {
            left: -1872,
            top: 32,
            ..monitor
        };
        let normal = RECT {
            left: -1200,
            top: 50,
            right: -600,
            bottom: 550,
        };
        assert_eq!(
            placement_rect_to_screen(normal, monitor, work, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE),
            PhysicalRect::new(-1200.0, 50.0, 600.0, 500.0).ok(),
        );
    }

    #[test]
    fn compensate_dwm_frame_insets_eliminates_seven_pixel_shadow_drift() {
        let target_origin = PhysicalPoint::new(200.0, 120.0).unwrap();
        let target_size = Some(PhysicalSize::new(600.0, 400.0).unwrap());
        // Typical Windows 10/11 decorated window: 7px invisible border on left/right/bottom.
        let win_rect = RECT {
            left: 193,
            top: 120,
            right: 807,
            bottom: 527,
        };
        let ext_rect = RECT {
            left: 200,
            top: 120,
            right: 800,
            bottom: 520,
        };
        assert_eq!(
            compensate_dwm_frame_insets(target_origin, target_size, win_rect, ext_rect),
            (193, 120, 614, 407)
        );
        // Borderless popup: zero insets -> exact pass-through.
        assert_eq!(
            compensate_dwm_frame_insets(target_origin, target_size, ext_rect, ext_rect),
            (200, 120, 600, 400)
        );
        // Abnormal/uncomposed huge inset is clamped safely to <= 32px per edge.
        let bad_win = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 1000,
        };
        let bad_ext = RECT {
            left: 200,
            top: 200,
            right: 600,
            bottom: 600,
        };
        assert_eq!(
            compensate_dwm_frame_insets(target_origin, target_size, bad_win, bad_ext),
            (168, 88, 664, 464)
        );
    }

    #[test]
    fn native_window_state_changes_keep_restored_bounds() {
        // SAFETY: `BUTTON` is a built-in class and the window has no parent or creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("BUTTON"),
                null(),
                WS_OVERLAPPEDWINDOW,
                160,
                120,
                420,
                300,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            eprintln!("Skipping HWND placement smoke test: CreateWindowExW returned null");
            return;
        }
        let guard = TestWindow(hwnd);
        assert!(set_window_state(
            guard.handle(),
            NativeWindowState::Maximized
        ));
        assert_eq!(
            window_placement(guard.handle()).unwrap().state,
            NativeWindowState::Maximized
        );
        assert!(set_window_state(
            guard.handle(),
            NativeWindowState::Minimized
        ));
        assert_eq!(
            window_outer_bounds(guard.handle()),
            None,
            "minimized Win32 window must NOT return (-32000, -32000) bounds"
        );
        let placement = window_placement(guard.handle()).expect("placement on minimized hwnd");
        assert_eq!(placement.state, NativeWindowState::Minimized);
        assert!(!placement.desktop_coordinates_are_logical);
        let normal = placement
            .normal_bounds
            .expect("Win32 keeps restored bounds");
        assert!(
            normal.x() > -10_000.0 && normal.y() > -10_000.0,
            "unexpected restored placement {normal:?}"
        );
        assert!(set_window_state(guard.handle(), NativeWindowState::Normal));
        assert_eq!(
            window_placement(guard.handle()).unwrap().state,
            NativeWindowState::Normal
        );
    }

    #[test]
    fn provisional_window_restores_preexisting_styles_across_repeated_configuration() {
        let original = WS_EX_LAYERED | WS_EX_NOACTIVATE;
        let Some(popup) = TestWindow::new(original, 50, 50) else {
            return;
        };
        let origin = PhysicalPoint::new(120.0, 90.0).unwrap();
        let size = PhysicalSize::new(240.0, 160.0).unwrap();
        for visible in [true, false] {
            assert!(configure_provisional_window(
                popup.handle(),
                origin,
                size,
                visible
            ));
            // SAFETY: `popup` owns the live HWND for this visibility query.
            assert_eq!(unsafe { IsWindowVisible(popup.0) != 0 }, visible);
        }
        let preview_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        assert_eq!(
            extended_style(popup.0).unwrap() & (preview_style | PASSTHROUGH_STYLE),
            preview_style | PASSTHROUGH_STYLE,
        );
        assert!(set_hit_test_passthrough(popup.handle(), false));
        assert!(set_hit_test_passthrough(popup.handle(), false));
        assert_eq!(
            extended_style(popup.0).unwrap() & (preview_style | PASSTHROUGH_STYLE),
            preview_style | original,
        );
    }

    #[test]
    fn positioning_leaves_resize_delivery_to_win32() {
        let Some(popup) = TestWindow::new(0, 50, 50) else {
            return;
        };
        let origin = PhysicalPoint::new(120.0, 90.0).unwrap();
        let size = PhysicalSize::new(240.0, 160.0).unwrap();
        assert!(move_window(popup.handle(), origin, Some(size)));
        assert!(configure_provisional_window(
            popup.handle(),
            origin,
            size,
            false
        ));
        let mut message = MSG::default();
        // SAFETY: `message` is a writable `MSG` and the filter refers to an owned window.
        let queued =
            unsafe { PeekMessageW(&raw mut message, popup.0, WM_SIZE, WM_SIZE, PM_NOREMOVE) };
        assert_eq!(queued, 0);
    }

    #[test]
    fn setting_visibility_rejects_a_destroyed_hwnd() {
        let Some(window) = TestWindow::new(0, 0, 0) else {
            return;
        };
        let raw = window.handle().as_raw();
        drop(window);
        // SAFETY: Win32 window IDs are opaque values. The visibility helper checks validity
        // with `IsWindow` and does not dereference the ID or a borrowed native object.
        let stale = unsafe { WindowHandle::borrow_raw(raw) };
        assert!(!set_window_visible(stale, true));
        assert!(!set_window_visible(stale, false));
    }
}
