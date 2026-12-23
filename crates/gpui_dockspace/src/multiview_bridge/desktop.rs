use super::{App, DesktopDragInput, Window, WindowRegistry};
#[cfg(feature = "native-multiview")]
use super::{HasWindowHandle, native_tear_off};

#[cfg(not(feature = "native-multiview"))]
pub(crate) fn sample_desktop(
    _windows: &WindowRegistry,
    _current: &Window,
    _cx: &mut App,
) -> Option<DesktopDragInput> {
    None
}

#[cfg(feature = "native-multiview")]
pub(crate) fn sample_desktop(
    windows: &WindowRegistry,
    current: &Window,
    cx: &mut App,
) -> Option<DesktopDragInput> {
    use dockspace::{LogicalRect, ScaleFactor};
    use dockspace_os::{NativeWindowKey, WindowProbe};
    if !native_tear_off(current) {
        return None;
    }
    let mut probes = Vec::new();
    for handle in cx.windows() {
        let id = handle.window_id();
        let slot = windows
            .lookup(id)
            .and_then(|stamp| Some((stamp, windows.get(stamp)?)));
        let probe = |window: &Window| {
            let raw = HasWindowHandle::window_handle(window).ok()?;
            let mut p = WindowProbe::new(
                slot.map_or(windows.primary, |(s, _)| s.surface),
                LogicalRect::new(0., 0., 0., 0.).ok()?,
                ScaleFactor::ONE,
            );
            p.key = NativeWindowKey::from_handle(raw);
            p.is_excluded = windows.retiring.contains_key(&id)
                || slot.is_some_and(|(_, s)| s.closing() || s.ghost.is_some());
            if !p.is_excluded
                && let Some(frame) = slot.and_then(|(_, s)| s.frame.as_ref())
            {
                let b = frame.bounds;
                p.logical_bounds = LogicalRect::new(
                    b.origin.x.into(),
                    b.origin.y.into(),
                    b.size.width.into(),
                    b.size.height.into(),
                )
                .ok()?;
                p.scale_factor = ScaleFactor::new(window.scale_factor().into()).ok()?;
                p.mounted_size = Some(p.logical_bounds.size());
                p.is_focused = window.is_window_active();
                p.geometry = dockspace_os::window_geometry(raw);
            }
            Some(p)
        };
        if let Some(p) = if current.window_handle() == handle {
            probe(current)
        } else {
            handle.update(cx, |_, w, _| probe(w)).ok().flatten()
        } {
            probes.push(p);
        }
    }
    windows.sampler.sample(&probes)
}
