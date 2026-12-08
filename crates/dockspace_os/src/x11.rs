//! Linux X11 implementation of `dockspace_os` desktop probing and window control.

use std::collections::HashSet;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, GetPropertyReply, MapState,
    Timestamp, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::{NativeWindowKey, PlatformCapabilities};

fn extract_x11_window(handle: WindowHandle<'_>) -> Option<Window> {
    match handle.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}

fn connect_x11() -> Option<(RustConnection, usize)> {
    RustConnection::connect(None).ok()
}

fn key_from_xid(window: Window) -> NativeWindowKey {
    NativeWindowKey::from_raw(u64::from(window))
}

pub(crate) fn window_key(handle: WindowHandle<'_>) -> Option<NativeWindowKey> {
    extract_x11_window(handle).map(key_from_xid)
}

fn shape_supports_input(conn: &RustConnection) -> Option<bool> {
    let version = shape::query_version(conn).ok()?.reply().ok()?;
    Some((version.major_version, version.minor_version) >= (1, 1))
}

pub(crate) fn capabilities() -> PlatformCapabilities {
    // Xwayland only sees X11 clients, so a Wayland session lacks global window hit testing.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return PlatformCapabilities::default();
    }
    let Some((conn, _)) = connect_x11() else {
        return PlatformCapabilities::default();
    };
    PlatformCapabilities {
        desktop_cursor: true,
        window_move: true,
        passthrough: shape_supports_input(&conn).unwrap_or(false),
        z_order_hit_test: true,
        monitor_work_areas: true,
        desktop_coordinates_are_logical: false,
    }
}

pub(crate) fn desktop_cursor_position() -> Option<PhysicalPoint> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let reply = conn.query_pointer(root).ok()?.reply().ok()?;
    PhysicalPoint::new(f64::from(reply.root_x), f64::from(reply.root_y)).ok()
}

pub(crate) fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    let win = extract_x11_window(handle)?;
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let geom = conn.get_geometry(win).ok()?.reply().ok()?;
    let translated = conn
        .translate_coordinates(win, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    PhysicalRect::new(
        f64::from(translated.dst_x),
        f64::from(translated.dst_y),
        f64::from(geom.width),
        f64::from(geom.height),
    )
    .ok()
}

pub(crate) fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    window_outer_bounds(handle).map(PhysicalRect::min)
}

pub(crate) fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    let Some((conn, _)) = connect_x11() else {
        return false;
    };
    let mut aux = ConfigureWindowAux::new()
        .x(outer_origin.x().round() as i32)
        .y(outer_origin.y().round() as i32);
    if let Some(size) = outer_size {
        aux = aux
            .width(size.width().round().max(1.0) as u32)
            .height(size.height().round().max(1.0) as u32);
    }
    conn.configure_window(win, &aux)
        .is_ok_and(|cookie| cookie.check().is_ok())
}

pub(crate) fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    let Some((conn, _)) = connect_x11() else {
        return false;
    };
    let request = if passthrough {
        shape::rectangles(
            &conn,
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            win,
            0,
            0,
            &[],
        )
    } else {
        shape::mask(&conn, SO::SET, SK::INPUT, win, 0, 0, x11rb::NONE)
    };
    request.is_ok_and(|cookie| cookie.check().is_ok())
}

pub(crate) fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    let Some((conn, _)) = connect_x11() else {
        return false;
    };
    let request = if visible {
        conn.map_window(win)
    } else {
        conn.unmap_window(win)
    };
    request.is_ok_and(|cookie| cookie.check().is_ok())
}

fn root_property(
    conn: &RustConnection,
    root: Window,
    name: &[u8],
    property_type: AtomEnum,
    offset: u32,
    length: u32,
) -> Option<GetPropertyReply> {
    let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
    if atom == x11rb::NONE {
        return None;
    }
    conn.get_property(false, root, atom, property_type, offset, length)
        .ok()?
        .reply()
        .ok()
}

fn window_children(conn: &RustConnection, window: Window) -> Option<Vec<Window>> {
    Some(conn.query_tree(window).ok()?.reply().ok()?.children)
}

fn visible_root_child_bounds(conn: &RustConnection, window: Window) -> Option<PhysicalRect> {
    let attrs = conn.get_window_attributes(window).ok()?.reply().ok()?;
    if attrs.map_state != MapState::VIEWABLE || attrs.class != WindowClass::INPUT_OUTPUT {
        return None;
    }
    let geom = conn.get_geometry(window).ok()?.reply().ok()?;
    // For a root child, geometry already gives the outer origin in desktop coordinates.
    let borders = 2.0 * f64::from(geom.border_width);
    PhysicalRect::new(
        f64::from(geom.x),
        f64::from(geom.y),
        f64::from(geom.width) + borders,
        f64::from(geom.height) + borders,
    )
    .ok()
}

fn frame_client(conn: &RustConnection, frame: Window, known_clients: &HashSet<Window>) -> Window {
    if known_clients.is_empty() {
        return frame;
    }

    let mut pending = vec![frame];
    let mut visited = HashSet::new();
    while let Some(window) = pending.pop() {
        if known_clients.contains(&window) {
            return window;
        }
        if visited.insert(window)
            && let Some(children) = window_children(conn, window)
        {
            pending.extend(children);
        }
    }
    frame
}

pub(crate) fn window_at_desktop_point(
    point: PhysicalPoint,
    exclude: &[NativeWindowKey],
) -> Option<NativeWindowKey> {
    let (conn, screen_num) = connect_x11()?;
    let root = conn.setup().roots[screen_num].root;
    let mut known_clients: HashSet<Window> = root_property(
        &conn,
        root,
        b"_NET_CLIENT_LIST_STACKING",
        AtomEnum::WINDOW,
        0,
        u32::MAX,
    )
    .and_then(|prop| Some(prop.value32()?.collect()))
    .unwrap_or_default();
    known_clients.extend(
        exclude
            .iter()
            .filter_map(|key| Window::try_from(key.as_raw()).ok()),
    );

    // The server returns root children bottom to top, including override-redirect popups.
    // Hit-test frame geometry and resolve client IDs so callers can match reparented windows.
    for frame in window_children(&conn, root)?.into_iter().rev() {
        if exclude.contains(&key_from_xid(frame))
            || !visible_root_child_bounds(&conn, frame).is_some_and(|bounds| bounds.contains(point))
        {
            continue;
        }
        let key = key_from_xid(frame_client(&conn, frame, &known_clients));
        if !exclude.contains(&key) {
            return Some(key);
        }
    }
    None
}

fn desktop_work_area(conn: &RustConnection, root: Window) -> Option<PhysicalRect> {
    let desktop = root_property(
        conn,
        root,
        b"_NET_CURRENT_DESKTOP",
        AtomEnum::CARDINAL,
        0,
        1,
    )
    .and_then(|prop| prop.value32()?.next())
    .unwrap_or(0);
    let offset = desktop.checked_mul(4)?;
    let prop = root_property(conn, root, b"_NET_WORKAREA", AtomEnum::CARDINAL, offset, 4)?;
    let mut values = prop.value32()?;
    PhysicalRect::new(
        f64::from(values.next()? as i32),
        f64::from(values.next()? as i32),
        f64::from(values.next()?),
        f64::from(values.next()?),
    )
    .ok()
}

fn monitor(
    bounds: PhysicalRect,
    desktop_work_area: Option<PhysicalRect>,
    is_primary: bool,
) -> MonitorWorkArea {
    let work_area = desktop_work_area
        .and_then(|area| {
            let x = area.x().clamp(bounds.x(), bounds.max().x());
            let y = area.y().clamp(bounds.y(), bounds.max().y());
            let right = area.max().x().clamp(bounds.x(), bounds.max().x());
            let bottom = area.max().y().clamp(bounds.y(), bounds.max().y());
            if right > x && bottom > y {
                PhysicalRect::new(x, y, right - x, bottom - y).ok()
            } else {
                None
            }
        })
        .unwrap_or(bounds);
    MonitorWorkArea::physical(
        work_area,
        bounds,
        ScaleFactor::new(1.0).expect("1.0 is a valid scale factor"),
        is_primary,
    )
}

fn randr_output_bounds(
    conn: &RustConnection,
    output: randr::Output,
    config_timestamp: Timestamp,
) -> Option<PhysicalRect> {
    let info = randr::get_output_info(conn, output, config_timestamp)
        .ok()?
        .reply()
        .ok()?;
    if info.status != randr::SetConfig::SUCCESS || info.crtc == x11rb::NONE {
        return None;
    }
    let crtc = randr::get_crtc_info(conn, info.crtc, config_timestamp)
        .ok()?
        .reply()
        .ok()?;
    if crtc.status != randr::SetConfig::SUCCESS
        || crtc.mode == x11rb::NONE
        || crtc.width == 0
        || crtc.height == 0
    {
        return None;
    }
    PhysicalRect::new(
        f64::from(crtc.x),
        f64::from(crtc.y),
        f64::from(crtc.width),
        f64::from(crtc.height),
    )
    .ok()
}

fn randr_monitors(
    conn: &RustConnection,
    root: Window,
    work_area: Option<PhysicalRect>,
) -> Option<Vec<MonitorWorkArea>> {
    let resources = randr::get_screen_resources_current(conn, root)
        .ok()?
        .reply()
        .ok()?;
    let primary = randr::get_output_primary(conn, root)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.output);
    let mut monitors: Vec<_> = resources
        .outputs
        .into_iter()
        .filter_map(|output| {
            let bounds = randr_output_bounds(conn, output, resources.config_timestamp)?;
            Some(monitor(bounds, work_area, primary == Some(output)))
        })
        .collect();
    if !monitors.iter().any(|monitor| monitor.is_primary)
        && let Some(first) = monitors.first_mut()
    {
        first.is_primary = true;
    }
    Some(monitors)
}

pub(crate) fn monitor_work_areas() -> Vec<MonitorWorkArea> {
    let Some((conn, screen_num)) = connect_x11() else {
        return Vec::new();
    };
    let screen = &conn.setup().roots[screen_num];
    let work_area = desktop_work_area(&conn, screen.root);
    if let Some(monitors) = randr_monitors(&conn, screen.root, work_area)
        && !monitors.is_empty()
    {
        return monitors;
    }
    let width = f64::from(screen.width_in_pixels);
    let height = f64::from(screen.height_in_pixels);
    let Ok(bounds) = PhysicalRect::new(0.0, 0.0, width, height) else {
        return Vec::new();
    };
    vec![monitor(bounds, work_area, true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_work_area_is_clipped_to_each_output() {
        let work_area = PhysicalRect::new(0.0, 24.0, 2200.0, 1000.0).ok();
        let left = PhysicalRect::new(0.0, 0.0, 1280.0, 800.0).unwrap();
        let right = PhysicalRect::new(1280.0, 0.0, 1920.0, 1080.0).unwrap();
        let reserved = PhysicalRect::new(3200.0, 0.0, 800.0, 600.0).unwrap();

        assert_eq!(
            monitor(left, work_area, false).work_area,
            PhysicalRect::new(0.0, 24.0, 1280.0, 776.0).unwrap()
        );
        assert_eq!(
            monitor(right, work_area, true).work_area,
            PhysicalRect::new(1280.0, 24.0, 920.0, 1000.0).unwrap()
        );
        assert_eq!(monitor(reserved, work_area, false).work_area, reserved);
        assert_eq!(monitor(left, None, false).work_area, left);
    }
}
