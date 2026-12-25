//! Linux X11 implementation of `dockspace_os` desktop probing and window control.

use std::collections::HashSet;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use x11rb::connection::Connection;
use x11rb::cookie::Cookie;
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::randr;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ClipOrdering,
    ConfigureWindowAux, ConnectionExt as _, EventMask, GetGeometryReply, GetPropertyReply, Gravity,
    MapState, Rectangle, StackMode, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::x11_utils::TryParse;

use crate::coords::x11::{
    expand_client_bounds, outer_to_client_size, output_work_area, parse_work_area, window_strut,
    work_area_offset,
};
use crate::x11_input::{ConnectionCache, InputShapes};
use crate::{
    NativeMonitor, NativeWindowGeometry, NativeWindowKey, NativeWindowPlacement,
    NativeWindowPlacementSnapshot, NativeWindowState, PlatformCapabilities,
};

const ICCCM_ICONIC_STATE: u32 = 3;
const MAXIMIZED_HORZ: &[u8] = b"_NET_WM_STATE_MAXIMIZED_HORZ";
const MAXIMIZED_VERT: &[u8] = b"_NET_WM_STATE_MAXIMIZED_VERT";

#[derive(Clone, Copy)]
enum ShapeSupport {
    Unavailable,
    Bounding,
    Input,
}

impl ShapeSupport {
    fn from_version(major: u16, minor: u16) -> Self {
        match (major, minor) {
            (1, 1..) | (2.., _) => Self::Input,
            (1, 0) => Self::Bounding,
            _ => Self::Unavailable,
        }
    }

    fn hit_test_kinds(self) -> &'static [SK] {
        match self {
            Self::Unavailable => &[],
            Self::Bounding => &[SK::BOUNDING],
            Self::Input => &[SK::BOUNDING, SK::INPUT],
        }
    }
}

struct X11Connection {
    conn: RustConnection,
    screen_num: usize,
    shape: Option<ShapeSupport>,
}

impl X11Connection {
    fn root(&self) -> Window {
        self.conn.setup().roots[self.screen_num].root
    }

    fn shape_support(&mut self) -> Result<ShapeSupport, ReplyError> {
        if let Some(support) = self.shape {
            return Ok(support);
        }
        let support = optional_reply(shape::query_version(&self.conn))?
            .map_or(ShapeSupport::Unavailable, |version| {
                ShapeSupport::from_version(version.major_version, version.minor_version)
            });
        self.shape = Some(support);
        Ok(support)
    }
}

/// A connection to an explicitly selected X11 display and screen.
///
/// Coordinates are relative to the selected X screen's root. Supply only window handles and keys
/// from this X server. They contain numeric XIDs, which can collide across different servers.
pub struct X11Display {
    name: Option<String>,
    connection: ConnectionCache<X11Connection, Rectangle>,
}

pub(crate) static DEFAULT_DISPLAY: X11Display = X11Display {
    name: None,
    connection: ConnectionCache::new(),
};

impl X11Display {
    /// Opens a display name including its optional screen number, for example `:0.1`.
    #[must_use]
    pub fn connect(name: &str) -> Option<Self> {
        let display = Self {
            name: Some(name.to_owned()),
            connection: ConnectionCache::new(),
        };
        display.with_connection(|_, _| Ok(()))?;
        Some(display)
    }

    /// Changes whenever the connection is established or lost. Saved input shapes
    /// from a previous generation cannot be assumed restorable.
    #[must_use]
    pub fn connection_generation(&self) -> u64 {
        self.connection.generation()
    }

    fn with_connection<T>(
        &self,
        operation: impl FnOnce(&mut X11Connection, &mut InputShapes<Rectangle>) -> Result<T, ReplyError>,
    ) -> Option<T> {
        self.connection.with_connection(
            || {
                let (conn, screen_num) = RustConnection::connect(self.name.as_deref()).ok()?;
                Some(X11Connection {
                    conn,
                    screen_num,
                    shape: None,
                })
            },
            |x11, shapes| {
                while let Some(event) = x11.conn.poll_for_event()? {
                    if let Event::DestroyNotify(event) = event {
                        shapes.forget(event.window);
                    }
                }
                operation(x11, shapes)
            },
            transport_error,
        )
    }

    fn with_window<T>(
        &self,
        handle: WindowHandle<'_>,
        operation: impl FnOnce(
            &mut X11Connection,
            &mut InputShapes<Rectangle>,
            Window,
            &GetGeometryReply,
        ) -> Result<T, ReplyError>,
    ) -> Option<T> {
        let window = extract_x11_window(handle)?;
        self.with_connection(|x11, shapes| {
            let geometry = x11.conn.get_geometry(window)?.reply()?;
            let root = x11.root();
            if geometry.root != root || window == root {
                return Ok(None);
            }
            operation(x11, shapes, window, &geometry).map(Some)
        })
        .flatten()
    }
}

fn transport_error(error: &ReplyError) -> bool {
    matches!(error, ReplyError::ConnectionError(err) if !matches!(err, ConnectionError::UnsupportedExtension))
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
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok().filter(|id| *id != x11rb::NONE),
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
    DEFAULT_DISPLAY.capabilities()
}

impl X11Display {
    /// Reports capabilities within this X screen, excluding any non-X11 desktop windows.
    #[must_use]
    pub fn capabilities(&self) -> PlatformCapabilities {
        self.with_connection(|x11, _| {
            Ok(PlatformCapabilities {
                desktop_cursor: true,
                window_move: true,
                passthrough: matches!(x11.shape_support()?, ShapeSupport::Input),
                z_order_hit_test: true,
                monitor_work_areas: true,
                desktop_coordinates_are_logical: false,
            })
        })
        .unwrap_or_default()
    }

    /// Returns the pointer position within this X screen, or `None` if it is on another screen.
    #[must_use]
    pub fn desktop_cursor_position(&self) -> Option<PhysicalPoint> {
        self.with_connection(|x11, _| {
            let reply = x11.conn.query_pointer(x11.root())?.reply()?;
            if !reply.same_screen {
                return Ok(None);
            }
            Ok(PhysicalPoint::new(f64::from(reply.root_x), f64::from(reply.root_y)).ok())
        })
        .flatten()
    }
}

fn client_origin(
    conn: &RustConnection,
    window: Window,
    root: Window,
) -> Result<Option<PhysicalPoint>, ReplyError> {
    let translated = conn.translate_coordinates(window, root, 0, 0)?.reply()?;
    if !translated.same_screen {
        return Ok(None);
    }
    Ok(PhysicalPoint::new(f64::from(translated.dst_x), f64::from(translated.dst_y)).ok())
}

fn net_frame_extents(
    conn: &RustConnection,
    window: Window,
) -> Result<Option<[u32; 4]>, ReplyError> {
    let prop = named_property(
        conn,
        window,
        b"_NET_FRAME_EXTENTS",
        AtomEnum::CARDINAL,
        0,
        4,
    )?;
    Ok(prop.and_then(|prop| fixed_cardinals(&prop)))
}

fn fixed_cardinals<const N: usize>(prop: &GetPropertyReply) -> Option<[u32; N]> {
    if prop.bytes_after != 0 {
        return None;
    }
    property_cardinals(prop)
}

fn property_cardinals<const N: usize>(prop: &GetPropertyReply) -> Option<[u32; N]> {
    if prop.type_ != u32::from(AtomEnum::CARDINAL) || prop.value_len as usize != N {
        return None;
    }
    let mut values = prop.value32()?;
    let mut result = [0; N];
    for slot in &mut result {
        *slot = values.next()?;
    }
    Some(result)
}

fn frame_extents(
    conn: &RustConnection,
    window: Window,
    geom: &GetGeometryReply,
    unframed: bool,
) -> Result<[u32; 4], ReplyError> {
    let border = [u32::from(geom.border_width); 4];
    if unframed {
        return Ok(border);
    }
    if let Some(extents) = net_frame_extents(conn, window)? {
        return Ok(extents);
    }
    let mut frame = window;
    for _ in 0..32 {
        let tree = conn.query_tree(frame)?.reply()?;
        if tree.root != geom.root || tree.parent == x11rb::NONE {
            break;
        }
        if tree.parent == geom.root {
            if frame == window {
                break;
            }
            let frame_geom = conn.get_geometry(frame)?.reply()?;
            let client = conn.translate_coordinates(window, frame, 0, 0)?.reply()?;
            let frame_border = i32::from(frame_geom.border_width);
            let x = i32::from(client.dst_x);
            let y = i32::from(client.dst_y);
            let extents = [
                x + frame_border,
                i32::from(frame_geom.width) + frame_border - x - i32::from(geom.width),
                y + frame_border,
                i32::from(frame_geom.height) + frame_border - y - i32::from(geom.height),
            ];
            if client.same_screen && extents.iter().all(|&extent| extent >= 0) {
                return Ok(extents.map(|extent| extent as u32));
            }
            break;
        }
        frame = tree.parent;
    }
    Ok(border)
}

fn managed_request_origin(
    outer: PhysicalPoint,
    [left, right, top, bottom]: [u32; 4],
    border: u16,
    gravity: Gravity,
) -> (i32, i32) {
    let border = f64::from(border);
    let width = f64::from(left) + f64::from(right);
    let height = f64::from(top) + f64::from(bottom);
    // Invert the EWMH window-gravity reference-point table for the desired frame.
    let (dx, dy) = match gravity {
        Gravity::NORTH => (width / 2.0, border),
        Gravity::NORTH_EAST => (width - border, border),
        Gravity::WEST => (border, height / 2.0),
        Gravity::CENTER => (width / 2.0, height / 2.0),
        Gravity::EAST => (width - border, height / 2.0),
        Gravity::SOUTH_WEST => (border, height - border),
        Gravity::SOUTH => (width / 2.0, height - border),
        Gravity::SOUTH_EAST => (width - border, height - border),
        Gravity::STATIC => (f64::from(left), f64::from(top)),
        _ => (border, border),
    };
    (
        (outer.x() + dx).round() as i32,
        (outer.y() + dy).round() as i32,
    )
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
    let Some(prop) = named_property(conn, window, b"_NET_WM_STATE", AtomEnum::ATOM, 0, u32::MAX)?
    else {
        return Ok(NativeWindowState::Normal);
    };
    let states: Vec<Atom> = prop.value32().map_or_else(Vec::new, Iterator::collect);
    if states.is_empty() {
        return Ok(NativeWindowState::Normal);
    }
    let hidden = named_atom(conn, b"_NET_WM_STATE_HIDDEN")?;
    let max_h = named_atom(conn, MAXIMIZED_HORZ)?;
    let max_v = named_atom(conn, MAXIMIZED_VERT)?;
    Ok(parse_net_wm_state(&states, hidden, max_h, max_v))
}

fn presentation_state(
    net_state: NativeWindowState,
    wm_state: Option<u32>,
    map_state: MapState,
) -> NativeWindowState {
    if wm_state == Some(ICCCM_ICONIC_STATE) || map_state != MapState::VIEWABLE {
        NativeWindowState::Minimized
    } else {
        net_state
    }
}

fn icccm_window_state(conn: &RustConnection, window: Window) -> Result<Option<u32>, ReplyError> {
    let Some(atom) = named_atom(conn, b"WM_STATE")? else {
        return Ok(None);
    };
    Ok(
        optional_reply(conn.get_property(false, window, atom, atom, 0, 2))?
            .filter(|prop| prop.type_ == atom)
            .and_then(|prop| prop.value32()?.next()),
    )
}

fn window_state(
    conn: &RustConnection,
    window: Window,
    map_state: MapState,
) -> Result<NativeWindowState, ReplyError> {
    Ok(presentation_state(
        net_wm_state(conn, window)?,
        icccm_window_state(conn, window)?,
        map_state,
    ))
}

fn raw_geometry(
    conn: &RustConnection,
    window: Window,
    geom: &GetGeometryReply,
    override_redirect: bool,
) -> Result<Option<NativeWindowGeometry>, ReplyError> {
    let Some(origin) = client_origin(conn, window, geom.root)? else {
        return Ok(None);
    };
    let client = PhysicalRect::new(
        origin.x(),
        origin.y(),
        f64::from(geom.width),
        f64::from(geom.height),
    );
    let extents = frame_extents(conn, window, geom, override_redirect)?;
    Ok(client
        .ok()
        .and_then(|client| expand_client_bounds(client, extents))
        .map(|outer_bounds| NativeWindowGeometry {
            key: key_from_xid(window),
            outer_bounds,
            client_origin: origin,
        }))
}

fn request_window_manager(
    conn: &RustConnection,
    root: Window,
    window: Window,
    message: Atom,
    data: [u32; 5],
) -> Result<(), ReplyError> {
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ClientMessageEvent::new(32, window, message, data),
    )?
    .check()
}

fn moveresize_atom(conn: &RustConnection, root: Window) -> Result<Option<Atom>, ReplyError> {
    let Some(atom) = named_atom(conn, b"_NET_MOVERESIZE_WINDOW")? else {
        return Ok(None);
    };
    let supported = named_property(conn, root, b"_NET_SUPPORTED", AtomEnum::ATOM, 0, u32::MAX)?;
    Ok(supported
        .as_ref()
        .and_then(GetPropertyReply::value32)
        .is_some_and(|mut atoms| atoms.any(|supported| supported == atom))
        .then_some(atom))
}

fn configure_geometry(origin: (i32, i32), client_size: Option<(u32, u32)>) -> ConfigureWindowAux {
    let aux = ConfigureWindowAux::new().x(origin.0).y(origin.1);
    if let Some((width, height)) = client_size {
        aux.width(width).height(height)
    } else {
        aux
    }
}

fn position_window(
    conn: &RustConnection,
    window: Window,
    geom: &GetGeometryReply,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
    raise: bool,
) -> Result<bool, ReplyError> {
    let attrs = conn.get_window_attributes(window)?.reply()?;
    // A newly created, unmapped window has not been adopted by the window manager yet.
    let direct = attrs.override_redirect
        || (attrs.map_state == MapState::UNMAPPED && icccm_window_state(conn, window)?.is_none());
    let extents = frame_extents(conn, window, geom, direct)?;
    let client_size = outer_size.map(|size| outer_to_client_size(size, extents));
    if !direct && let Some(atom) = moveresize_atom(conn, geom.root)? {
        let (x, y) = managed_request_origin(
            outer_origin,
            extents,
            geom.border_width,
            Gravity::NORTH_WEST,
        );
        // EWMH flags specify x/y, optional width/height, and application as the source.
        let (size_flags, width, height) = client_size.map_or((0, 0, 0), |(width, height)| {
            ((1 << 10) | (1 << 11), width, height)
        });
        let flags = u32::from(Gravity::NORTH_WEST) | (1 << 8) | (1 << 9) | size_flags | (1 << 12);
        request_window_manager(
            conn,
            geom.root,
            window,
            atom,
            [flags, x as u32, y as u32, width, height],
        )?;
        if raise {
            conn.configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?
            .check()?;
        }
        return Ok(true);
    }
    let origin = if !direct
        && conn
            .get_window_attributes(geom.root)?
            .reply()?
            .all_event_masks
            .contains(EventMask::SUBSTRUCTURE_REDIRECT)
    {
        let gravity = WmSizeHints::get_normal_hints(conn, window)?
            .reply()?
            .and_then(|hints| hints.win_gravity)
            .unwrap_or(Gravity::NORTH_WEST);
        managed_request_origin(outer_origin, extents, geom.border_width, gravity)
    } else {
        // Direct ConfigureWindow positions relative to the parent, not the desktop.
        if conn.query_tree(window)?.reply()?.parent != geom.root {
            return Ok(false);
        }
        (
            outer_origin.x().round() as i32,
            outer_origin.y().round() as i32,
        )
    };
    let mut aux = configure_geometry(origin, client_size);
    if raise {
        aux = aux.stack_mode(StackMode::ABOVE);
    }
    conn.configure_window(window, &aux)?.check()?;
    Ok(true)
}

fn snapshot_input_shape(
    conn: &RustConnection,
    window: Window,
    destroyed: &mut Vec<Window>,
) -> Result<Option<Vec<Rectangle>>, ReplyError> {
    // StructureNotify is nonexclusive and belongs to this connection. Discard the snapshot
    // when a preview is destroyed without being promoted back to an interactive window.
    conn.change_window_attributes(
        window,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
    )?
    .check()?;
    let rectangles = shape::get_rectangles(conn, window, SK::INPUT)?
        .reply()?
        .rectangles;
    if rectangles.len() != 1 {
        return Ok(Some(rectangles));
    }

    // ShapeGetRectangles reports one rectangle for a default shape as well as a custom rectangle.
    // Xorg's zero-offset notification reports the actual `shaped` flag without moving the region.
    shape::select_input(conn, window, true)?.check()?;
    let result = shape::offset(conn, SK::INPUT, window, 0, 0)
        .map(|request| (request.sequence_number(), request.check()));
    let unsubscribe = shape::select_input(conn, window, false)?.check();
    let (sequence, checked) = result?;
    checked?;
    unsubscribe?;
    let mut shaped = true;
    while let Some((event, event_sequence)) = conn.poll_for_event_with_sequence()? {
        match event {
            Event::ShapeNotify(event)
                if event_sequence == sequence
                    && event.affected_window == window
                    && event.shape_kind == SK::INPUT =>
            {
                shaped = event.shaped;
            }
            Event::DestroyNotify(event) => destroyed.push(event.window),
            _ => {}
        }
    }
    Ok(shaped.then_some(rectangles))
}

fn set_input_passthrough(
    x11: &mut X11Connection,
    shapes: &mut InputShapes<Rectangle>,
    window: Window,
    passthrough: bool,
) -> Result<bool, ReplyError> {
    if !matches!(x11.shape_support()?, ShapeSupport::Input) {
        return Ok(false);
    }
    let conn = &x11.conn;
    let mut destroyed = Vec::new();
    let result = shapes.set_passthrough(
        window,
        passthrough,
        || snapshot_input_shape(conn, window, &mut destroyed),
        |saved| {
            let request = match saved {
                Some(rectangles) => shape::rectangles(
                    conn,
                    SO::SET,
                    SK::INPUT,
                    ClipOrdering::UNSORTED,
                    window,
                    0,
                    0,
                    rectangles,
                ),
                None => shape::mask(conn, SO::SET, SK::INPUT, window, 0, 0, x11rb::NONE),
            };
            request?.check()
        },
        transport_error,
    );
    for window in destroyed {
        shapes.forget(window);
    }
    result
}

fn map_window(conn: &RustConnection, window: Window, visible: bool) -> Result<(), ReplyError> {
    let request = if visible {
        conn.map_window(window)
    } else {
        conn.unmap_window(window)
    };
    request?.check()
}

impl X11Display {
    /// Returns the visible outer frame of a window on this X screen.
    #[must_use]
    pub fn window_outer_bounds(&self, handle: WindowHandle<'_>) -> Option<PhysicalRect> {
        Some(self.window_geometry(handle)?.outer_bounds)
    }

    /// Samples the key, outer frame and client origin together on this X screen.
    #[must_use]
    pub fn window_geometry(&self, handle: WindowHandle<'_>) -> Option<NativeWindowGeometry> {
        self.with_window(handle, |x11, _, window, geom| {
            let conn = &x11.conn;
            let attrs = conn.get_window_attributes(window)?.reply()?;
            if window_state(conn, window, attrs.map_state)? == NativeWindowState::Minimized {
                return Ok(None);
            }
            raw_geometry(conn, window, geom, attrs.override_redirect)
        })
        .flatten()
    }

    /// Returns a placement only when restored bounds are available.
    #[must_use]
    pub fn window_placement(&self, handle: WindowHandle<'_>) -> Option<NativeWindowPlacement> {
        crate::complete_placement(self.window_placement_snapshot(handle)?)
    }

    /// Work areas for all displays on this X screen.
    #[must_use]
    pub fn monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        self.native_monitors()
            .into_iter()
            .map(|monitor| monitor.work_area)
            .collect()
    }

    /// Returns the state and any restored outer bounds of a window on this X screen.
    #[must_use]
    pub fn window_placement_snapshot(
        &self,
        handle: WindowHandle<'_>,
    ) -> Option<NativeWindowPlacementSnapshot> {
        self.with_window(handle, |x11, _, window, geom| {
            let conn = &x11.conn;
            let attrs = conn.get_window_attributes(window)?.reply()?;
            let state = window_state(conn, window, attrs.map_state)?;
            let normal_bounds = if state == NativeWindowState::Normal {
                raw_geometry(conn, window, geom, attrs.override_redirect)?
                    .map(|sample| sample.outer_bounds)
            } else {
                None
            };
            Ok(NativeWindowPlacementSnapshot {
                normal_bounds,
                state,
                desktop_coordinates_are_logical: false,
            })
        })
    }

    /// Returns a window's client origin in this X screen's root coordinates.
    #[must_use]
    pub fn window_client_origin(&self, handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
        self.with_window(handle, |x11, _, window, geom| {
            let attrs = x11.conn.get_window_attributes(window)?.reply()?;
            if window_state(&x11.conn, window, attrs.map_state)? == NativeWindowState::Minimized {
                return Ok(None);
            }
            client_origin(&x11.conn, window, geom.root)
        })
        .flatten()
    }

    /// Requests a move and optional resize to outer frame coordinates on this X screen.
    pub fn move_window(
        &self,
        handle: WindowHandle<'_>,
        outer_origin: PhysicalPoint,
        outer_size: Option<PhysicalSize>,
    ) -> bool {
        self.with_window(handle, |x11, _, window, geom| {
            position_window(&x11.conn, window, geom, outer_origin, outer_size, false)
        })
        .unwrap_or(false)
    }

    pub(crate) fn preview_generation(&self) -> u64 {
        // Establish a cold connection before taking the generation used for the delta.
        self.with_connection(|_, _| Ok(self.connection_generation()))
            .unwrap_or_else(|| self.connection_generation())
    }

    pub(crate) fn prepare_preview(&self, handle: WindowHandle<'_>) -> bool {
        self.with_window(handle, |x11, shapes, window, _| {
            if !set_input_passthrough(x11, shapes, window, true)? {
                return Ok(false);
            }
            x11.conn
                .configure_window(
                    window,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                )?
                .check()?;
            Ok(true)
        })
        .unwrap_or(false)
    }

    pub(crate) fn show_preview(&self, handle: WindowHandle<'_>, generation: u64) -> bool {
        self.with_window(handle, |x11, _, window, _| {
            // Check under the connection lock so a concurrent reset cannot race the map.
            if self.connection_generation() != generation {
                return Ok(false);
            }
            map_window(&x11.conn, window, true)?;
            Ok(true)
        })
        .unwrap_or(false)
    }

    /// Toggles passthrough on this X screen, restoring the previous input shape on disable.
    /// Requires SHAPE 1.1 or later. Returns false if a reconnect lost the original shape.
    pub fn set_hit_test_passthrough(&self, handle: WindowHandle<'_>, passthrough: bool) -> bool {
        self.with_window(handle, |x11, shapes, window, _| {
            set_input_passthrough(x11, shapes, window, passthrough)
        })
        .unwrap_or(false)
    }

    /// Maps or unmaps a window on this X screen.
    pub fn set_window_visible(&self, handle: WindowHandle<'_>, visible: bool) -> bool {
        self.with_window(handle, |x11, _, window, _| {
            map_window(&x11.conn, window, visible)
        })
        .is_some()
    }

    /// Requests a presentation state on this X screen without rewriting the WM's state properties.
    pub fn set_window_state(&self, handle: WindowHandle<'_>, state: NativeWindowState) -> bool {
        self.with_window(handle, |x11, _, window, geom| {
            let conn = &x11.conn;
            let attrs = conn.get_window_attributes(window)?.reply()?;
            if attrs.override_redirect && state != NativeWindowState::Normal {
                return Ok(false);
            }
            if state == NativeWindowState::Minimized {
                let atom = conn.intern_atom(false, b"WM_CHANGE_STATE")?.reply()?.atom;
                request_window_manager(
                    conn,
                    geom.root,
                    window,
                    atom,
                    [ICCCM_ICONIC_STATE, 0, 0, 0, 0],
                )?;
                return Ok(true);
            }
            if state == NativeWindowState::Maximized && attrs.map_state != MapState::VIEWABLE {
                map_window(conn, window, true)?;
            }
            if !attrs.override_redirect {
                let atom = conn.intern_atom(false, b"_NET_WM_STATE")?.reply()?.atom;
                let horz = conn.intern_atom(false, MAXIMIZED_HORZ)?.reply()?.atom;
                let vert = conn.intern_atom(false, MAXIMIZED_VERT)?.reply()?.atom;
                let action = u32::from(state == NativeWindowState::Maximized);
                request_window_manager(conn, geom.root, window, atom, [action, horz, vert, 1, 0])?;
            }
            if state == NativeWindowState::Normal && attrs.map_state != MapState::VIEWABLE {
                map_window(conn, window, true)?;
            }
            Ok(true)
        })
        .unwrap_or(false)
    }

    /// Positions, raises, and sets the visibility of a click-through preview on this X screen.
    pub fn configure_provisional_window(
        &self,
        handle: WindowHandle<'_>,
        outer_origin: PhysicalPoint,
        outer_size: PhysicalSize,
        visible: bool,
    ) -> bool {
        self.with_window(handle, |x11, shapes, window, geom| {
            if !set_input_passthrough(x11, shapes, window, true)?
                || !position_window(
                    &x11.conn,
                    window,
                    geom,
                    outer_origin,
                    Some(outer_size),
                    true,
                )?
            {
                return Ok(false);
            }
            map_window(&x11.conn, window, visible)?;
            Ok(true)
        })
        .unwrap_or(false)
    }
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
    Ok(
        optional_reply(conn.get_property(false, window, atom, property_type, offset, length))?
            .filter(|prop| prop.type_ == Atom::from(property_type)),
    )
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
    shape_support: ShapeSupport,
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
    if !in_bounds {
        return Ok(false);
    }
    // The effective input region is clipped by the bounding shape.
    for &kind in shape_support.hit_test_kinds() {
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

impl X11Display {
    /// Finds the topmost X11 window at a point on this screen, skipping excluded XIDs.
    #[must_use]
    pub fn window_at_desktop_point(
        &self,
        point: PhysicalPoint,
        exclude: &[NativeWindowKey],
    ) -> Option<NativeWindowKey> {
        self.with_connection(|x11, _| {
            let shape_support = x11.shape_support()?;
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
                    || !frame_contains_point(conn, frame, point, shape_support)?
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
}

fn desktop_struts(conn: &RustConnection, root: Window) -> Result<Vec<[u32; 12]>, ReplyError> {
    let partial = named_atom(conn, b"_NET_WM_STRUT_PARTIAL")?;
    let legacy = named_atom(conn, b"_NET_WM_STRUT")?;
    if partial.is_none() && legacy.is_none() {
        return Ok(Vec::new());
    }
    let mut windows: HashSet<Window> = named_property(
        conn,
        root,
        b"_NET_CLIENT_LIST",
        AtomEnum::WINDOW,
        0,
        u32::MAX,
    )?
    .and_then(|prop| Some(prop.value32()?.collect()))
    .unwrap_or_default();
    windows.extend(window_children(conn, root)?);
    let mut struts = Vec::new();
    let requests: Vec<_> = windows
        .into_iter()
        .map(|window| {
            let partial = partial
                .map(|atom| conn.get_property(false, window, atom, AtomEnum::CARDINAL, 0, 12));
            (window, partial)
        })
        .collect();
    for (window, partial) in requests {
        let strut = window_strut(read_strut(partial)?, || {
            read_strut(
                legacy.map(|atom| conn.get_property(false, window, atom, AtomEnum::CARDINAL, 0, 4)),
            )
        })?;
        if let Some(strut) = strut
            && optional_reply(conn.get_window_attributes(window))?
                .is_some_and(|attrs| attrs.map_state == MapState::VIEWABLE)
        {
            struts.push(strut);
        }
    }
    Ok(struts)
}

fn read_strut<const N: usize>(
    request: Option<Result<Cookie<'_, RustConnection, GetPropertyReply>, ConnectionError>>,
) -> Result<Option<[u32; N]>, ReplyError> {
    match request {
        Some(request) => Ok(optional_reply(request)?.as_ref().and_then(fixed_cardinals)),
        None => Ok(None),
    }
}

fn desktop_work_area(
    conn: &RustConnection,
    root: Window,
) -> Result<Option<PhysicalRect>, ReplyError> {
    let current = named_property(
        conn,
        root,
        b"_NET_CURRENT_DESKTOP",
        AtomEnum::CARDINAL,
        0,
        1,
    )?;
    let desktop = match current {
        Some(prop) => {
            let Some([desktop]) = fixed_cardinals(&prop) else {
                return Ok(None);
            };
            desktop
        }
        None => 0,
    };
    let Some(offset) = work_area_offset(desktop) else {
        return Ok(None);
    };
    let prop = named_property(conn, root, b"_NET_WORKAREA", AtomEnum::CARDINAL, offset, 4)?;
    // The entries for later desktops remain in bytes_after when reading this desktop's tuple.
    Ok(prop
        .as_ref()
        .and_then(property_cardinals)
        .and_then(parse_work_area))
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

fn crtc_bounds(
    crtc: &randr::GetCrtcInfoReply,
    output: randr::Output,
    resources: &randr::GetScreenResourcesCurrentReply,
) -> Option<PhysicalRect> {
    if crtc.status != randr::SetConfig::SUCCESS
        || crtc.mode == x11rb::NONE
        || crtc.width == 0
        || crtc.height == 0
        || !crtc.outputs.contains(&output)
        || !resources.modes.iter().any(|mode| mode.id == crtc.mode)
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

fn same_randr_snapshot(
    before: &randr::GetScreenResourcesCurrentReply,
    after: &randr::GetScreenResourcesCurrentReply,
) -> bool {
    before.config_timestamp == after.config_timestamp
        && before.timestamp == after.timestamp
        && before.outputs == after.outputs
        && before.crtcs == after.crtcs
}

fn randr_monitors(
    conn: &RustConnection,
    root: Window,
    root_size: PhysicalSize,
    struts: &[[u32; 12]],
    wm_work_area: Option<PhysicalRect>,
    scale: ScaleFactor,
) -> Result<Option<Vec<NativeMonitor>>, ReplyError> {
    // 1.3 added the current resources and output-primary requests.
    if optional_reply(randr::query_version(conn, 1, 3))?
        .is_none_or(|version| (version.major_version, version.minor_version) < (1, 3))
    {
        return Ok(Some(Vec::new()));
    }
    let Some(resources) = optional_reply(randr::get_screen_resources_current(conn, root))? else {
        return Ok(None);
    };
    let Some(primary) = optional_reply(randr::get_output_primary(conn, root))? else {
        return Ok(None);
    };
    if primary.output != x11rb::NONE && !resources.outputs.contains(&primary.output) {
        return Ok(None);
    }
    let mut monitors = Vec::new();
    let config_time = resources.config_timestamp;
    for &output in &resources.outputs {
        let Some(info) = optional_reply(randr::get_output_info(conn, output, config_time))? else {
            return Ok(None);
        };
        if info.status != randr::SetConfig::SUCCESS {
            return Ok(None);
        }
        if info.crtc == x11rb::NONE {
            continue;
        }
        if info.connection == randr::Connection::DISCONNECTED
            || !resources.crtcs.contains(&info.crtc)
        {
            return Ok(None);
        }
        let Some(crtc) = optional_reply(randr::get_crtc_info(conn, info.crtc, config_time))? else {
            return Ok(None);
        };
        let Some(bounds) = crtc_bounds(&crtc, output, &resources) else {
            return Ok(None);
        };
        monitors.push(NativeMonitor {
            id: u64::from(output),
            work_area: MonitorWorkArea::physical(
                output_work_area(bounds, root_size, struts, wm_work_area),
                bounds,
                scale,
                primary.output == output,
            ),
        });
    }
    let current = optional_reply(randr::get_screen_resources_current(conn, root))?;
    let size_now = conn.get_geometry(root)?.reply()?;
    if !current.is_some_and(|current| same_randr_snapshot(&resources, &current))
        || root_size != root_rect(&size_now).size()
    {
        return Ok(None);
    }
    if !monitors.iter().any(|monitor| monitor.work_area.is_primary)
        && let Some(first) = monitors.first_mut()
    {
        first.work_area.is_primary = true;
    }
    Ok(Some(monitors))
}

fn root_rect(geom: &GetGeometryReply) -> PhysicalRect {
    PhysicalRect::new(0.0, 0.0, f64::from(geom.width), f64::from(geom.height))
        .expect("X11 root dimensions are finite and non-negative")
}

impl X11Display {
    /// Enumerates output bounds and per-output work areas on this X screen.
    ///
    /// Returns an empty list if the display configuration changes during enumeration.
    #[must_use]
    pub fn native_monitors(&self) -> Vec<NativeMonitor> {
        self.with_connection(|x11, _| {
            let conn = &x11.conn;
            let root = x11.root();
            let bounds = root_rect(&conn.get_geometry(root)?.reply()?);
            let struts = desktop_struts(conn, root)?;
            let wm_work_area = desktop_work_area(conn, root)?;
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
            let Some(monitors) =
                randr_monitors(conn, root, bounds.size(), &struts, wm_work_area, scale)?
            else {
                return Ok(Vec::new());
            };
            if !monitors.is_empty() {
                return Ok(monitors);
            }
            Ok(vec![NativeMonitor {
                id: u64::from(root),
                work_area: MonitorWorkArea::physical(
                    output_work_area(bounds, bounds.size(), &struts, wm_work_area),
                    bounds,
                    scale,
                    true,
                ),
            }])
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cardinal_reply(values: &[u32], bytes_after: u32) -> GetPropertyReply {
        GetPropertyReply {
            format: 32,
            sequence: 0,
            length: values.len() as u32,
            type_: AtomEnum::CARDINAL.into(),
            bytes_after,
            value_len: values.len() as u32,
            value: values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect(),
        }
    }

    #[test]
    fn malformed_partial_struts_fall_back_to_the_legacy_property() {
        let partial = [0, 0, 24, 0, 0, 0, 0, 0, 0, 1279, 0, 0];
        let legacy = [0, 0, 30, 0];
        assert_eq!(fixed_cardinals(&cardinal_reply(&partial, 0)), Some(partial));
        let mut wrong_type = cardinal_reply(&partial, 0);
        wrong_type.type_ = AtomEnum::INTEGER.into();
        let mut wrong_format = cardinal_reply(&partial, 0);
        wrong_format.format = 8;

        for invalid in [
            cardinal_reply(&partial[..11], 0),
            cardinal_reply(&partial, 4),
            wrong_type,
            wrong_format,
        ] {
            let strut = window_strut(fixed_cardinals(&invalid), || {
                Ok::<_, ()>(fixed_cardinals(&cardinal_reply(&legacy, 0)))
            })
            .unwrap()
            .unwrap();
            assert_eq!(strut[..4], legacy);
            assert_eq!(strut[9], u32::MAX);
        }
    }

    #[test]
    fn work_area_reads_one_desktop_with_later_entries_still_present() {
        let work_area = cardinal_reply(&[0, 30, 1280, 770], 16);
        assert_eq!(fixed_cardinals::<4>(&work_area), None);
        assert_eq!(
            property_cardinals(&work_area).and_then(parse_work_area),
            PhysicalRect::new(0.0, 30.0, 1280.0, 770.0).ok()
        );
        assert_eq!(
            property_cardinals::<4>(&cardinal_reply(&[0, 30, 1280], 0)),
            None
        );
    }

    #[test]
    fn randr_rejects_crtc_mismatches_and_changes_during_enumeration() {
        let before = randr::GetScreenResourcesCurrentReply {
            timestamp: 10,
            config_timestamp: 20,
            crtcs: vec![3],
            outputs: vec![4, 5],
            modes: vec![randr::ModeInfo {
                id: 6,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut crtc = randr::GetCrtcInfoReply {
            status: randr::SetConfig::SUCCESS,
            mode: 6,
            width: 1000,
            height: 700,
            outputs: vec![4],
            ..Default::default()
        };
        assert!(crtc_bounds(&crtc, 4, &before).is_some());
        assert!(crtc_bounds(&crtc, 5, &before).is_none());
        crtc.status = randr::SetConfig::INVALID_CONFIG_TIME;
        assert!(crtc_bounds(&crtc, 4, &before).is_none());
        let mut after = before.clone();
        assert!(same_randr_snapshot(&before, &after));
        after.timestamp += 1;
        assert!(!same_randr_snapshot(&before, &after));
        after.timestamp = before.timestamp;
        after.config_timestamp += 1;
        assert!(!same_randr_snapshot(&before, &after));
        after.config_timestamp = before.config_timestamp;
        after.outputs.pop();
        assert!(!same_randr_snapshot(&before, &after));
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
    fn placement_origin_accounts_for_wm_gravity() {
        let outer = PhysicalPoint::new(-124.0, 10.0).unwrap();
        let extents = [4, 6, 20, 8];
        assert_eq!(
            managed_request_origin(outer, extents, 0, Gravity::NORTH_WEST),
            (-124, 10),
        );
        assert_eq!(
            managed_request_origin(outer, extents, 2, Gravity::NORTH_WEST),
            (-122, 12),
        );
        assert_eq!(
            managed_request_origin(outer, extents, 2, Gravity::SOUTH_EAST),
            (-116, 36),
        );
        assert_eq!(
            managed_request_origin(outer, extents, 2, Gravity::STATIC),
            (-120, 30),
        );
    }

    #[test]
    fn bounding_shape_is_checked_before_input_shape_is_available() {
        assert_eq!(ShapeSupport::from_version(0, 0).hit_test_kinds(), []);
        assert_eq!(
            ShapeSupport::from_version(1, 0).hit_test_kinds(),
            &[SK::BOUNDING]
        );
        assert_eq!(
            ShapeSupport::from_version(1, 1).hit_test_kinds(),
            &[SK::BOUNDING, SK::INPUT]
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

    #[test]
    fn icccm_iconic_or_nonviewable_map_state_wins_over_maximized() {
        use NativeWindowState::{Maximized, Minimized, Normal};

        assert_eq!(
            presentation_state(Maximized, None, MapState::VIEWABLE),
            Maximized
        );
        assert_eq!(
            presentation_state(Normal, Some(ICCCM_ICONIC_STATE), MapState::VIEWABLE),
            Minimized
        );
        assert_eq!(
            presentation_state(Maximized, None, MapState::UNMAPPED),
            Minimized
        );
        assert_eq!(
            presentation_state(Maximized, None, MapState::UNVIEWABLE),
            Minimized
        );
        assert_eq!(
            presentation_state(Minimized, None, MapState::VIEWABLE),
            Minimized
        );
    }
}
