//! Linux X11 implementation of `dockspace_os` desktop probing and window control.

use std::collections::HashSet;
use std::sync::Mutex;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use x11rb::connection::Connection;
use x11rb::cookie::Cookie;
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::randr;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, GetGeometryReply,
    GetPropertyReply, MapState, Rectangle, StackMode, Timestamp, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::x11_utils::TryParse;

use crate::{
    NativeMonitor, NativeWindowKey, NativeWindowPlacement, NativeWindowState, PlatformCapabilities,
};

struct X11Connection {
    conn: RustConnection,
    screen_num: usize,
    input_shape: Option<bool>,
}

impl X11Connection {
    fn root(&self) -> Window {
        self.conn.setup().roots[self.screen_num].root
    }

    fn shape_supports_input(&mut self) -> Result<bool, ReplyError> {
        if let Some(supported) = self.input_shape {
            return Ok(supported);
        }
        let supported = optional_reply(shape::query_version(&self.conn))?
            .is_some_and(|version| (version.major_version, version.minor_version) >= (1, 1));
        self.input_shape = Some(supported);
        Ok(supported)
    }
}

static CONNECTION: Mutex<Option<X11Connection>> = Mutex::new(None);

fn with_connection<T>(
    operation: impl FnOnce(&mut X11Connection) -> Result<T, ReplyError>,
) -> Option<T> {
    let mut cached = CONNECTION.lock().ok()?;
    if cached.is_none() {
        let (conn, screen_num) = RustConnection::connect(None).ok()?;
        *cached = Some(X11Connection {
            conn,
            screen_num,
            input_shape: None,
        });
    }
    // Receiving replies and checking void cookies flush the connection. Invalidate a failed
    // transport so the next call reconnects without replaying operations on stale XIDs.
    let result = operation(cached.as_mut()?);
    if matches!(&result, Err(ReplyError::ConnectionError(err)) if !matches!(err, ConnectionError::UnsupportedExtension))
    {
        *cached = None;
    }
    result.ok()
}

fn optional_reply<T: TryParse>(
    request: Result<Cookie<'_, RustConnection, T>, ConnectionError>,
) -> Result<Option<T>, ReplyError> {
    match request.map_err(ReplyError::from).and_then(Cookie::reply) {
        // Foreign windows may disappear during a probe, and extensions are optional.
        Err(
            ReplyError::X11Error(_)
            | ReplyError::ConnectionError(ConnectionError::UnsupportedExtension),
        ) => Ok(None),
        result => result.map(Some),
    }
}

fn extract_x11_window(handle: WindowHandle<'_>) -> Option<Window> {
    match handle.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}

fn key_from_xid(window: Window) -> NativeWindowKey {
    NativeWindowKey::from_raw(u64::from(window))
}

pub(crate) fn window_key(handle: WindowHandle<'_>) -> Option<NativeWindowKey> {
    extract_x11_window(handle).map(key_from_xid)
}

pub(crate) fn capabilities() -> PlatformCapabilities {
    // Xwayland only sees X11 clients, so a Wayland session lacks global window hit testing.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return PlatformCapabilities::default();
    }
    with_connection(|x11| {
        Ok(PlatformCapabilities {
            desktop_cursor: true,
            window_move: true,
            passthrough: x11.shape_supports_input()?,
            z_order_hit_test: true,
            monitor_work_areas: true,
            desktop_coordinates_are_logical: false,
        })
    })
    .unwrap_or_default()
}

pub(crate) fn desktop_cursor_position() -> Option<PhysicalPoint> {
    with_connection(|x11| {
        let reply = x11.conn.query_pointer(x11.root())?.reply()?;
        Ok(PhysicalPoint::new(f64::from(reply.root_x), f64::from(reply.root_y)).ok())
    })
    .flatten()
}

fn client_geometry(
    conn: &RustConnection,
    window: Window,
) -> Result<Option<(PhysicalPoint, GetGeometryReply)>, ReplyError> {
    let geom = conn.get_geometry(window)?.reply()?;
    let translated = conn
        .translate_coordinates(window, geom.root, 0, 0)?
        .reply()?;
    let origin = PhysicalPoint::new(f64::from(translated.dst_x), f64::from(translated.dst_y)).ok();
    Ok(origin.map(|origin| (origin, geom)))
}

fn expand_client_bounds(
    client: PhysicalRect,
    [left, right, top, bottom]: [u32; 4],
) -> Option<PhysicalRect> {
    PhysicalRect::new(
        client.x() - f64::from(left),
        client.y() - f64::from(top),
        client.width() + f64::from(left) + f64::from(right),
        client.height() + f64::from(top) + f64::from(bottom),
    )
    .ok()
}

fn frame_extents(conn: &RustConnection, window: Window) -> Result<Option<[u32; 4]>, ReplyError> {
    let prop = named_property(
        conn,
        window,
        b"_NET_FRAME_EXTENTS",
        AtomEnum::CARDINAL,
        0,
        4,
    )?;
    Ok(prop.and_then(|prop| {
        if prop.bytes_after != 0 {
            return None;
        }
        let mut values = prop.value32()?;
        Some([
            values.next()?,
            values.next()?,
            values.next()?,
            values.next()?,
        ])
    }))
}

fn parse_net_wm_state(
    states: &[Atom],
    hidden: Option<Atom>,
    max_h: Option<Atom>,
    max_v: Option<Atom>,
) -> NativeWindowState {
    if hidden.is_some_and(|atom| states.contains(&atom)) {
        return NativeWindowState::Minimized;
    }
    if max_h.is_some_and(|atom| states.contains(&atom))
        && max_v.is_some_and(|atom| states.contains(&atom))
    {
        return NativeWindowState::Maximized;
    }
    NativeWindowState::Normal
}

fn net_wm_state(conn: &RustConnection, window: Window) -> Result<NativeWindowState, ReplyError> {
    let Some(prop) = named_property(conn, window, b"_NET_WM_STATE", AtomEnum::ATOM, 0, 32)? else {
        return Ok(NativeWindowState::Normal);
    };
    let states: Vec<Atom> = prop.value32().map(Iterator::collect).unwrap_or_default();
    if states.is_empty() {
        return Ok(NativeWindowState::Normal);
    }
    let hidden = named_atom(conn, b"_NET_WM_STATE_HIDDEN")?;
    let max_h = named_atom(conn, b"_NET_WM_STATE_MAXIMIZED_HORZ")?;
    let max_v = named_atom(conn, b"_NET_WM_STATE_MAXIMIZED_VERT")?;
    Ok(parse_net_wm_state(&states, hidden, max_h, max_v))
}

fn raw_outer_bounds(
    conn: &RustConnection,
    window: Window,
) -> Result<Option<PhysicalRect>, ReplyError> {
    let Some((origin, geom)) = client_geometry(conn, window)? else {
        return Ok(None);
    };
    let client = PhysicalRect::new(
        origin.x(),
        origin.y(),
        f64::from(geom.width),
        f64::from(geom.height),
    );
    let extents = frame_extents(conn, window)?.unwrap_or([u32::from(geom.border_width); 4]);
    Ok(client
        .ok()
        .and_then(|client| expand_client_bounds(client, extents)))
}

pub(crate) fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    let window = extract_x11_window(handle)?;
    with_connection(|x11| {
        if net_wm_state(&x11.conn, window)? == NativeWindowState::Minimized {
            return Ok(None);
        }
        raw_outer_bounds(&x11.conn, window)
    })
    .flatten()
}

pub(crate) fn window_placement(handle: WindowHandle<'_>) -> Option<NativeWindowPlacement> {
    let window = extract_x11_window(handle)?;
    with_connection(|x11| {
        let state = net_wm_state(&x11.conn, window)?;
        let Some(normal_bounds) = raw_outer_bounds(&x11.conn, window)? else {
            return Ok(None);
        };
        Ok(Some(NativeWindowPlacement {
            normal_bounds,
            state,
            desktop_coordinates_are_logical: false,
        }))
    })
    .flatten()
}

pub(crate) fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    let window = extract_x11_window(handle)?;
    with_connection(|x11| client_geometry(&x11.conn, window))
        .flatten()
        .map(|(origin, _)| origin)
}

pub(crate) fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    let Some(win) = extract_x11_window(handle) else {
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
    with_connection(|x11| x11.conn.configure_window(win, &aux)?.check()).is_some()
}

pub(crate) fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    with_connection(|x11| {
        if !x11.shape_supports_input()? {
            return Ok(false);
        }
        let request = if passthrough {
            shape::rectangles(
                &x11.conn,
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                win,
                0,
                0,
                &[],
            )
        } else {
            shape::mask(&x11.conn, SO::SET, SK::INPUT, win, 0, 0, x11rb::NONE)
        };
        request?.check()?;
        Ok(true)
    })
    .unwrap_or(false)
}

pub(crate) fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    with_connection(|x11| {
        let request = if visible {
            x11.conn.map_window(win)
        } else {
            x11.conn.unmap_window(win)
        };
        request?.check()
    })
    .is_some()
}

pub(crate) fn configure_provisional_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: PhysicalSize,
    visible: bool,
) -> bool {
    if !set_hit_test_passthrough(handle, true) {
        return false;
    }
    let Some(win) = extract_x11_window(handle) else {
        return false;
    };
    let aux = ConfigureWindowAux::new()
        .x(outer_origin.x().round() as i32)
        .y(outer_origin.y().round() as i32)
        .width(outer_size.width().round().max(1.0) as u32)
        .height(outer_size.height().round().max(1.0) as u32)
        .stack_mode(StackMode::ABOVE);
    with_connection(|x11| {
        x11.conn.configure_window(win, &aux)?.check()?;
        let vis = if visible {
            x11.conn.map_window(win)
        } else {
            x11.conn.unmap_window(win)
        };
        vis?.check()
    })
    .is_some()
}

fn named_atom(conn: &RustConnection, name: &[u8]) -> Result<Option<Atom>, ReplyError> {
    let atom = conn.intern_atom(true, name)?.reply()?.atom;
    Ok((atom != x11rb::NONE).then_some(atom))
}

fn named_property(
    conn: &RustConnection,
    window: Window,
    name: &[u8],
    property_type: AtomEnum,
    offset: u32,
    length: u32,
) -> Result<Option<GetPropertyReply>, ReplyError> {
    let Some(atom) = named_atom(conn, name)? else {
        return Ok(None);
    };
    optional_reply(conn.get_property(false, window, atom, property_type, offset, length))
}

fn window_children(conn: &RustConnection, window: Window) -> Result<Vec<Window>, ReplyError> {
    Ok(optional_reply(conn.query_tree(window))?.map_or_else(Vec::new, |tree| tree.children))
}

fn shape_contains_point(
    geom: &GetGeometryReply,
    point: PhysicalPoint,
    rectangles: &[Rectangle],
) -> bool {
    // Root-child geometry starts at the outer border. Shape rectangles are relative to the
    // window origin inside the border and can have negative coordinates.
    let border = f64::from(geom.border_width);
    let x = point.x() - f64::from(geom.x) - border;
    let y = point.y() - f64::from(geom.y) - border;
    rectangles.iter().any(|rect| {
        let left = f64::from(rect.x);
        let top = f64::from(rect.y);
        (left..left + f64::from(rect.width)).contains(&x)
            && (top..top + f64::from(rect.height)).contains(&y)
    })
}

fn frame_contains_point(
    conn: &RustConnection,
    window: Window,
    point: PhysicalPoint,
    input_shape: bool,
) -> Result<bool, ReplyError> {
    // Viewable InputOnly windows also receive pointer events.
    if optional_reply(conn.get_window_attributes(window))?
        .is_none_or(|attrs| attrs.map_state != MapState::VIEWABLE)
    {
        return Ok(false);
    }
    let Some(geom) = optional_reply(conn.get_geometry(window))? else {
        return Ok(false);
    };
    let borders = 2.0 * f64::from(geom.border_width);
    let in_bounds = PhysicalRect::new(
        f64::from(geom.x),
        f64::from(geom.y),
        f64::from(geom.width) + borders,
        f64::from(geom.height) + borders,
    )
    .is_ok_and(|bounds| bounds.contains(point));
    if !in_bounds || !input_shape {
        return Ok(in_bounds);
    }
    // The effective input region is clipped by the bounding shape.
    for kind in [SK::INPUT, SK::BOUNDING] {
        let shape = optional_reply(shape::get_rectangles(conn, window, kind))?;
        if !shape.is_some_and(|shape| shape_contains_point(&geom, point, &shape.rectangles)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn find_frame_client(
    frame: Window,
    known_clients: &HashSet<Window>,
    mut has_wm_state: impl FnMut(Window) -> Result<bool, ReplyError>,
    mut children: impl FnMut(Window) -> Result<Vec<Window>, ReplyError>,
) -> Result<Window, ReplyError> {
    let mut pending = vec![frame];
    let mut visited = HashSet::new();
    while let Some(window) = pending.pop() {
        if !visited.insert(window) {
            continue;
        }
        if known_clients.contains(&window) || has_wm_state(window)? {
            return Ok(window);
        }
        pending.extend(children(window)?);
    }
    Ok(frame)
}

fn has_wm_state(conn: &RustConnection, window: Window, wm_state: Atom) -> Result<bool, ReplyError> {
    let prop = optional_reply(conn.get_property(false, window, wm_state, wm_state, 0, 0))?;
    Ok(prop.is_some_and(|prop| prop.type_ == wm_state && prop.format == 32))
}

pub(crate) fn window_at_desktop_point(
    point: PhysicalPoint,
    exclude: &[NativeWindowKey],
) -> Option<NativeWindowKey> {
    with_connection(|x11| {
        let input_shape = x11.shape_supports_input()?;
        let conn = &x11.conn;
        let root = x11.root();
        let mut known_clients: HashSet<Window> = named_property(
            conn,
            root,
            b"_NET_CLIENT_LIST_STACKING",
            AtomEnum::WINDOW,
            0,
            u32::MAX,
        )?
        .and_then(|prop| Some(prop.value32()?.collect()))
        .unwrap_or_default();
        let wm_state = if known_clients.is_empty() {
            named_atom(conn, b"WM_STATE")?
        } else {
            None
        };
        known_clients.extend(
            exclude
                .iter()
                .filter_map(|key| Window::try_from(key.as_raw()).ok()),
        );

        // QueryTree returns root children from bottom to top, including override-redirect popups.
        for frame in window_children(conn, root)?.into_iter().rev() {
            if exclude.contains(&key_from_xid(frame))
                || !frame_contains_point(conn, frame, point, input_shape)?
            {
                continue;
            }
            let client = if known_clients.is_empty() && wm_state.is_none() {
                frame
            } else {
                find_frame_client(
                    frame,
                    &known_clients,
                    |window| match wm_state {
                        Some(atom) => has_wm_state(conn, window, atom),
                        None => Ok(false),
                    },
                    |window| window_children(conn, window),
                )?
            };
            let key = key_from_xid(client);
            if !exclude.contains(&key) {
                return Ok(Some(key));
            }
        }
        Ok(None)
    })
    .flatten()
}

fn desktop_work_area(
    conn: &RustConnection,
    root: Window,
) -> Result<Option<PhysicalRect>, ReplyError> {
    let desktop = named_property(
        conn,
        root,
        b"_NET_CURRENT_DESKTOP",
        AtomEnum::CARDINAL,
        0,
        1,
    )?
    .and_then(|prop| prop.value32()?.next())
    .unwrap_or(0);
    let Some(offset) = desktop.checked_mul(4) else {
        return Ok(None);
    };
    let prop = named_property(conn, root, b"_NET_WORKAREA", AtomEnum::CARDINAL, offset, 4)?;
    Ok(prop.and_then(|prop| {
        let mut values = prop.value32()?;
        PhysicalRect::new(
            f64::from(values.next()? as i32),
            f64::from(values.next()? as i32),
            f64::from(values.next()?),
            f64::from(values.next()?),
        )
        .ok()
    }))
}

fn desktop_scale(resources: &str, gdk_scale: Option<&str>, qt_scale: Option<&str>) -> ScaleFactor {
    let xft_scale = resources
        .trim_end_matches('\0')
        .lines()
        .rev()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.trim() == "Xft.dpi")
        .and_then(|(_, value)| {
            let dpi = value.trim().parse::<f64>().ok()?;
            ScaleFactor::new(dpi / 96.0).ok()
        });
    let toolkit_scale = |value: &str| ScaleFactor::new(value.trim().parse().ok()?).ok();
    xft_scale
        .or_else(|| gdk_scale.and_then(toolkit_scale))
        .or_else(|| qt_scale.and_then(toolkit_scale))
        .unwrap_or_else(|| ScaleFactor::new(1.0).expect("1.0 is a valid scale factor"))
}

fn monitor(
    bounds: PhysicalRect,
    desktop_work_area: Option<PhysicalRect>,
    scale: ScaleFactor,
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
    MonitorWorkArea::physical(work_area, bounds, scale, is_primary)
}

fn randr_output_bounds(
    conn: &RustConnection,
    output: randr::Output,
    config_timestamp: Timestamp,
) -> Result<Option<PhysicalRect>, ReplyError> {
    let Some(info) = optional_reply(randr::get_output_info(conn, output, config_timestamp))? else {
        return Ok(None);
    };
    if info.status != randr::SetConfig::SUCCESS || info.crtc == x11rb::NONE {
        return Ok(None);
    }
    let Some(crtc) = optional_reply(randr::get_crtc_info(conn, info.crtc, config_timestamp))?
    else {
        return Ok(None);
    };
    if crtc.status != randr::SetConfig::SUCCESS
        || crtc.mode == x11rb::NONE
        || crtc.width == 0
        || crtc.height == 0
    {
        return Ok(None);
    }
    Ok(PhysicalRect::new(
        f64::from(crtc.x),
        f64::from(crtc.y),
        f64::from(crtc.width),
        f64::from(crtc.height),
    )
    .ok())
}

fn randr_monitors(
    conn: &RustConnection,
    root: Window,
    work_area: Option<PhysicalRect>,
    scale: ScaleFactor,
) -> Result<Vec<NativeMonitor>, ReplyError> {
    let Some(resources) = optional_reply(randr::get_screen_resources_current(conn, root))? else {
        return Ok(Vec::new());
    };
    let primary = optional_reply(randr::get_output_primary(conn, root))?.map(|reply| reply.output);
    let mut monitors = Vec::new();
    for output in resources.outputs {
        if let Some(bounds) = randr_output_bounds(conn, output, resources.config_timestamp)? {
            monitors.push(NativeMonitor {
                id: u64::from(output),
                work_area: monitor(bounds, work_area, scale, primary == Some(output)),
            });
        }
    }
    if !monitors.iter().any(|monitor| monitor.work_area.is_primary)
        && let Some(first) = monitors.first_mut()
    {
        first.work_area.is_primary = true;
    }
    Ok(monitors)
}

pub(crate) fn native_monitors() -> Vec<NativeMonitor> {
    with_connection(|x11| {
        let conn = &x11.conn;
        let root = x11.root();
        let work_area = desktop_work_area(conn, root)?;
        // RESOURCE_MANAGER stores display-wide X resources on the first screen's root.
        let resources = conn
            .get_property(
                false,
                conn.setup().roots[0].root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                u32::MAX,
            )?
            .reply()?;
        let scale = desktop_scale(
            &String::from_utf8_lossy(&resources.value),
            std::env::var("GDK_SCALE").ok().as_deref(),
            std::env::var("QT_SCALE_FACTOR").ok().as_deref(),
        );
        let monitors = randr_monitors(conn, root, work_area, scale)?;
        if !monitors.is_empty() {
            return Ok(monitors);
        }
        let geom = conn.get_geometry(root)?.reply()?;
        let Ok(bounds) = PhysicalRect::new(0.0, 0.0, f64::from(geom.width), f64::from(geom.height))
        else {
            return Ok(Vec::new());
        };
        Ok(vec![NativeMonitor {
            id: u64::from(root),
            work_area: monitor(bounds, work_area, scale, true),
        }])
    })
    .unwrap_or_default()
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
        let scale = ScaleFactor::new(1.5).unwrap();

        assert_eq!(
            monitor(left, work_area, scale, false).work_area,
            PhysicalRect::new(0.0, 24.0, 1280.0, 776.0).unwrap()
        );
        let primary = monitor(right, work_area, scale, true);
        assert_eq!(
            primary.work_area,
            PhysicalRect::new(1280.0, 24.0, 920.0, 1000.0).unwrap()
        );
        assert_eq!(primary.scale_factor, scale);
        assert_eq!(primary.desktop_unit_scale, scale);
        assert_eq!(
            monitor(reserved, work_area, scale, false).work_area,
            reserved
        );
        assert_eq!(monitor(left, None, scale, false).work_area, left);
    }

    #[test]
    fn xft_dpi_takes_precedence_and_supports_fractional_scale() {
        assert_eq!(
            desktop_scale("Xft.dpi: 192", Some("3"), Some("4")),
            ScaleFactor::new(2.0).unwrap()
        );
        assert_eq!(
            desktop_scale("! Xft.dpi: 192\n Xft.dpi :\t144\0", None, None),
            ScaleFactor::new(1.5).unwrap()
        );
    }

    #[test]
    fn invalid_xft_dpi_falls_back_to_toolkit_scale_or_one() {
        for value in ["0", "-96", "NaN", "inf", "invalid", ""] {
            let resources = format!("Xft.dpi: {value}");
            assert_eq!(
                desktop_scale(&resources, None, None),
                ScaleFactor::new(1.0).unwrap()
            );
            assert_eq!(
                desktop_scale(&resources, Some("2"), Some("1.25")),
                ScaleFactor::new(2.0).unwrap()
            );
            assert_eq!(
                desktop_scale(&resources, Some("0"), Some("1.25")),
                ScaleFactor::new(1.25).unwrap()
            );
        }
    }

    #[test]
    fn frame_extents_expand_each_side_of_the_client() {
        let client = PhysicalRect::new(-120.0, 30.0, 80.0, 60.0).unwrap();
        assert_eq!(expand_client_bounds(client, [0; 4]), Some(client));
        assert_eq!(
            expand_client_bounds(client, [4, 6, 20, 8]),
            PhysicalRect::new(-124.0, 10.0, 90.0, 88.0).ok(),
        );
    }

    #[test]
    fn shape_hit_test_accounts_for_borders_and_holes() {
        let geom = GetGeometryReply {
            x: 100,
            y: -40,
            border_width: 2,
            ..GetGeometryReply::default()
        };
        let rectangles = [
            Rectangle {
                x: -2,
                y: -2,
                width: 6,
                height: 12,
            },
            Rectangle {
                x: 8,
                y: -2,
                width: 8,
                height: 12,
            },
        ];
        for (point, hit) in [
            ((100.0, -40.0), true),
            ((106.0, -36.0), false),
            ((110.0, -36.0), true),
            ((118.0, -36.0), false),
        ] {
            let point = PhysicalPoint::new(point.0, point.1).unwrap();
            assert_eq!(shape_contains_point(&geom, point, &rectangles), hit);
            assert!(!shape_contains_point(&geom, point, &[]));
        }
    }

    #[test]
    fn client_search_resolves_reparented_clients_without_a_stacking_list() {
        let children = |window| {
            Ok(match window {
                10 => vec![12, 11],
                12 => vec![13],
                _ => Vec::new(),
            })
        };
        let no_wm_state = |_| Ok(false);
        let known_clients = HashSet::from([13]);
        assert_eq!(
            find_frame_client(10, &known_clients, no_wm_state, children).unwrap(),
            13
        );
        let no_clients = HashSet::new();
        assert_eq!(
            find_frame_client(10, &no_clients, |id| Ok(id == 13), children).unwrap(),
            13
        );
        assert_eq!(
            find_frame_client(10, &no_clients, no_wm_state, children).unwrap(),
            10
        );
    }

    #[test]
    fn net_wm_state_parsing_distinguishes_hidden_maximized_and_normal() {
        assert_eq!(
            parse_net_wm_state(&[1, 2, 3], Some(1), Some(2), Some(3)),
            NativeWindowState::Minimized
        );
        assert_eq!(
            parse_net_wm_state(&[2, 3], Some(1), Some(2), Some(3)),
            NativeWindowState::Maximized
        );
        assert_eq!(
            parse_net_wm_state(&[2], Some(1), Some(2), Some(3)),
            NativeWindowState::Normal
        );
        assert_eq!(
            parse_net_wm_state(&[], Some(1), Some(2), Some(3)),
            NativeWindowState::Normal
        );
    }
}
