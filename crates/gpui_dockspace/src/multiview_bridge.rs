use std::collections::BTreeMap;
use std::rc::Rc;

use dockspace::{
    DesktopDragInput, DockEffect, ItemId, PhysicalRect, SurfaceId, SurfaceLayout,
    ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState, WorkspaceInstanceId,
};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, SharedString,
    Subscription, Task, TitlebarOptions, WeakEntity, Window, WindowBackgroundAppearance,
    WindowBounds, WindowId, WindowKind, WindowOptions, px,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::HasWindowHandle;

use crate::element::FrameGeometry;
use crate::view::{DockSurfaceView, ProvisionalDragView, WindowRoot};
use crate::workspace::DockWorkspace;

mod primary_close;
use primary_close::PrimaryClose;

/// Monotonic identity of one host window reservation within a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SurfaceInstanceId(u64);

impl SurfaceInstanceId {
    /// Returns the serial number of this instance.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A placement request ordered with respect to every other request in the workspace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesiredPlacement {
    /// Monotonic placement revision.
    pub version: u64,
    /// Desired normal geometry and window state.
    pub placement: ViewportPlacement,
}

/// Customizes a durable pop-out while leaving its lifetime under workspace control.
pub trait PopOutWindowCustomizer: 'static {
    /// Changes the initial native window options before the asynchronous open is requested.
    fn customize_options(&self, _surface: SurfaceId, _options: &mut WindowOptions, _cx: &App) {}

    /// Wraps the dock surface with application chrome. Include `root` once in the returned view.
    fn wrap_root(
        &self,
        _surface: SurfaceId,
        root: Entity<DockSurfaceView>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyView {
        root.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) surface: SurfaceId,
    pub(crate) instance: SurfaceInstanceId,
}

/// A physical window can outlive the document that queued an operation on it.
#[derive(Clone, Copy)]
pub(crate) struct WindowSession {
    pub(crate) stamp: Stamp,
    host_session: u64,
    core: WorkspaceInstanceId,
}

impl WindowSession {
    fn same_document(self, ws: &DockWorkspace) -> bool {
        self.host_session == ws.host_session && self.core == ws.bound_core.0
    }

    pub(crate) fn current(self, ws: &DockWorkspace) -> bool {
        self.same_document(ws) && ws.windows.get(self.stamp).is_some_and(|slot| !slot.closing)
    }

    pub(crate) fn matches(self, ws: &DockWorkspace, window: &Window) -> bool {
        self.current(ws) && ws.window_stamp(window) == Some(self.stamp)
    }
}

#[derive(Clone)]
pub(crate) struct Ghost {
    pub(crate) item: Option<ItemId>,
    pub(crate) visible: bool,
    pub(crate) direction: dockspace::LayoutDirection,
    passthrough: bool,
    #[cfg(feature = "native-multiview")]
    applied_options: Option<(bool, bool)>,
}

pub(crate) struct WindowSlot {
    pub(crate) instance: SurfaceInstanceId,
    pub(crate) handle: Option<AnyWindowHandle>,
    pub(crate) frame: Option<FrameGeometry>,
    pub(crate) layout: Option<SurfaceLayout>,
    pub(crate) desired: Option<DesiredPlacement>,
    pub(crate) applied: Option<u64>,
    pub(crate) ghost: Option<Ghost>,
    pub(crate) closing: bool,
    pub(crate) title: SharedString,
    closed_observer: Option<Subscription>,
    applied_title: Option<SharedString>,
    derived_title: bool,
    open_task: Option<Task<()>>,
    ready: bool,
    apply_queued: bool,
    activate: bool,
    pub(crate) pending_focus: Option<ItemId>,
}

impl WindowSlot {
    fn new(instance: SurfaceInstanceId, title: SharedString, ghost: Option<Ghost>) -> Self {
        Self {
            instance,
            title,
            ghost,
            handle: None,
            frame: None,
            layout: None,
            desired: None,
            applied: None,
            closing: false,
            closed_observer: None,
            applied_title: None,
            derived_title: false,
            open_task: None,
            ready: false,
            apply_queued: false,
            activate: false,
            pending_focus: None,
        }
    }

    pub(crate) const fn stamp(&self, surface: SurfaceId) -> Stamp {
        Stamp {
            surface,
            instance: self.instance,
        }
    }
}

struct RetiringWindow {
    stamp: Stamp,
    preview: Option<Ghost>,
    _closed_observer: Subscription,
}

pub(crate) struct WindowRegistry {
    primary: SurfaceId,
    pub(crate) slots: BTreeMap<SurfaceId, WindowSlot>,
    retiring: BTreeMap<WindowId, RetiringWindow>,
    primary_close: Option<PrimaryClose>,
    next_instance: u64,
    placement_version: u64,
    shutting_down: bool,
    #[cfg(feature = "native-multiview")]
    monitors: std::cell::RefCell<Option<(std::time::Instant, Vec<dockspace::MonitorWorkArea>)>>,
}

impl WindowRegistry {
    pub(crate) fn new(primary: SurfaceId) -> Self {
        Self {
            primary,
            slots: BTreeMap::from([(
                primary,
                WindowSlot::new(SurfaceInstanceId(1), SharedString::default(), None),
            )]),
            retiring: BTreeMap::new(),
            primary_close: None,
            next_instance: 1,
            placement_version: 0,
            shutting_down: false,
            #[cfg(feature = "native-multiview")]
            monitors: std::cell::RefCell::default(),
        }
    }

    fn reserve(
        &mut self,
        surface: SurfaceId,
        title: SharedString,
        ghost: Option<Ghost>,
    ) -> Option<Stamp> {
        if self.shutting_down || self.slots.contains_key(&surface) {
            return None;
        }
        self.next_instance = self.next_instance.checked_add(1)?;
        let instance = SurfaceInstanceId(self.next_instance);
        self.slots
            .insert(surface, WindowSlot::new(instance, title, ghost));
        Some(Stamp { surface, instance })
    }

    pub(crate) fn get(&self, stamp: Stamp) -> Option<&WindowSlot> {
        self.slots
            .get(&stamp.surface)
            .filter(|slot| slot.instance == stamp.instance)
    }

    pub(crate) fn get_mut(&mut self, stamp: Stamp) -> Option<&mut WindowSlot> {
        self.slots
            .get_mut(&stamp.surface)
            .filter(|slot| slot.instance == stamp.instance)
    }

    pub(crate) fn lookup(&self, id: WindowId) -> Option<Stamp> {
        self.slots.iter().find_map(|(&surface, slot)| {
            (slot.handle.is_some_and(|handle| handle.window_id() == id))
                .then(|| slot.stamp(surface))
        })
    }

    fn request_placement(&mut self, stamp: Stamp, placement: ViewportPlacement) {
        if self.get(stamp).is_none_or(|slot| {
            slot.desired
                .is_some_and(|desired| desired.placement == placement)
        }) {
            return;
        }
        let Some(version) = self.placement_version.checked_add(1) else {
            return;
        };
        self.placement_version = version;
        if let Some(slot) = self.get_mut(stamp) {
            slot.desired = Some(DesiredPlacement { version, placement });
        }
    }

    pub(crate) fn reserves_panel(&self, item: ItemId) -> bool {
        self.slots.values().any(|slot| {
            slot.ghost
                .as_ref()
                .is_some_and(|ghost| ghost.item == Some(item))
        }) || self.retiring.values().any(|window| {
            window
                .preview
                .as_ref()
                .is_some_and(|ghost| ghost.item == Some(item))
        })
    }

    pub(crate) fn panel_is_mounted(&self, item: ItemId) -> bool {
        self.slots.values().any(|slot| {
            slot.frame
                .as_ref()
                .is_some_and(|frame| frame.mounted.contains(&item))
        })
    }
}

impl DockWorkspace {
    pub(crate) fn window_session(&self, stamp: Stamp) -> WindowSession {
        WindowSession {
            stamp,
            host_session: self.host_session,
            core: self.bound_core.0,
        }
    }

    pub(crate) fn reconcile_windows(&mut self, cx: &mut Context<Self>) {
        // The previous batch belongs to the old document. Its tokens cannot be applied here.
        self.windows.primary_close = None;
        let previous = self.windows.primary;
        let primary = self.core.primary_surface();
        let retire: Vec<_> = self
            .windows
            .slots
            .iter()
            .filter_map(|(&surface, slot)| {
                (surface != previous
                    && (slot.ghost.is_some()
                        || slot.closing
                        || !slot.ready
                        || !self.is_pop_out(surface)))
                .then_some(surface)
            })
            .collect();
        for surface in retire {
            self.retire_window(surface, cx);
        }
        if previous != primary {
            self.windows.primary = primary;
            if let Some(slot) = self.windows.slots.remove(&previous) {
                self.windows.slots.insert(primary, slot);
            }
        }
        for slot in self.windows.slots.values_mut() {
            slot.frame = None;
            slot.layout = None;
            slot.apply_queued = false;
            slot.activate = false;
            slot.pending_focus = None;
        }
        // Reset diffs may refer to an old ghost or an intermediate layout in the edit.
        // Rebuild native window requests from the final durable surfaces, including titles.
        let effects = self.core.drain_effects();
        self.core.emit_open_pop_out_effects();
        for effect in self
            .core
            .drain_effects()
            .into_iter()
            .chain(effects.into_iter().filter(|effect| {
                matches!(
                    effect,
                    DockEffect::FocusItem { .. } | DockEffect::ActivateSurface { .. }
                )
            }))
        {
            self.apply_effect(effect, cx);
        }
    }

    /// Closes live pop-outs and recovers their panels to the primary surface, even under locked policy.
    /// Pending opens are cancelled and their contents are recovered immediately.
    pub fn close_all_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        self.cancel_primary_close();
        self.cancel_active_gestures(cx);
        let primary = self.core.primary_surface();
        for surface in self
            .core
            .surfaces()
            .into_iter()
            .filter(|&surface| surface != primary)
        {
            let handle = self.windows.slots.get_mut(&surface).and_then(|slot| {
                slot.closing = true;
                slot.open_task = None;
                slot.handle
            });
            if let Some(handle) = handle {
                close_window(handle, cx);
            } else {
                self.windows.slots.remove(&surface);
                let _ = self.core.recover_surface_to_primary(surface);
            }
        }
        self.flush_effects(cx);
    }

    /// Cancels opens and closes secondary windows as the app exits, preserving their saved layout.
    pub fn shutdown_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        self.cancel_primary_close();
        self.windows.shutting_down = true;
        self.clear_interaction(cx);
        let primary = self.core.primary_surface();
        let secondary: Vec<_> = self
            .windows
            .slots
            .keys()
            .copied()
            .filter(|&surface| surface != primary)
            .collect();
        for surface in secondary {
            self.retire_window(surface, cx);
        }
        self.flush_effects(cx);
    }

    fn retire_window(&mut self, surface: SurfaceId, cx: &mut App) {
        if let Some(slot) = self.windows.slots.remove(&surface)
            && let Some(handle) = slot.handle
        {
            let stamp = slot.stamp(surface);
            if let Some(observer) = slot.closed_observer {
                self.windows.retiring.insert(
                    handle.window_id(),
                    RetiringWindow {
                        stamp,
                        preview: slot.ghost,
                        _closed_observer: observer,
                    },
                );
            }
            close_window(handle, cx);
        }
    }

    fn window_closed(&mut self, stamp: Stamp, id: WindowId, cx: &mut Context<Self>) {
        if self
            .windows
            .retiring
            .get(&id)
            .is_some_and(|window| window.stamp == stamp)
        {
            self.windows.retiring.remove(&id);
            cx.notify();
            return;
        }
        // A raw controller replacement can rebind the same physical primary window.
        let Some(stamp) = self
            .windows
            .lookup(id)
            .filter(|live| live.instance == stamp.instance)
        else {
            return;
        };
        let ghost = self
            .windows
            .slots
            .remove(&stamp.surface)
            .is_some_and(|slot| slot.ghost.is_some());
        if ghost {
            self.clear_interaction(cx);
        } else {
            self.lost_capture(stamp, cx);
        }
        if stamp.surface == self.core.primary_surface() {
            self.shutdown_pop_out_windows(cx);
        } else if !self.windows.shutting_down && self.is_pop_out(stamp.surface) {
            let _ = self.core.recover_surface_to_primary(stamp.surface);
        }
        self.flush_effects(cx);
    }

    pub(crate) fn apply_effect(&mut self, effect: DockEffect, cx: &mut Context<Self>) {
        match effect {
            DockEffect::OpenSurface {
                surface,
                placement,
                title,
            } => {
                if self.is_pop_out(surface) {
                    let derive = title.is_none();
                    let title = title.map_or_else(|| self.labels().window.clone(), Into::into);
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        let stamp = slot.stamp(surface);
                        slot.title = title;
                        if let Some(placement) = placement {
                            self.windows.request_placement(stamp, placement);
                        } else {
                            slot.desired = None;
                            slot.applied = None;
                        }
                        self.queue_window_apply(stamp, cx);
                    } else {
                        self.reserve_window(surface, title, placement, None, cx);
                    }
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        slot.derived_title = derive;
                    }
                    if derive {
                        self.defer_derived_title(surface, cx);
                    }
                }
            }
            DockEffect::CloseSurface { surface } => self.retire_window(surface, cx),
            DockEffect::UpdateSurfacePlacement { surface, placement } => {
                if self.is_pop_out(surface)
                    && let Some(stamp) = self.stamp_for(surface)
                {
                    self.windows.request_placement(stamp, placement);
                    self.queue_window_apply(stamp, cx);
                }
            }
            DockEffect::CreateProvisionalSurface {
                surface,
                bounds,
                title,
            } => {
                let Some(source) = self.core.active_drag_source() else {
                    return;
                };
                let items = self.source_items(source);
                let item = if let [item] = items.as_slice() {
                    Some(*item)
                } else {
                    None
                };
                let title = title.map_or_else(|| self.source_title(source, cx), Into::into);
                let ghost = Ghost {
                    item,
                    visible: true,
                    direction: self.direction,
                    passthrough: true,
                    #[cfg(feature = "native-multiview")]
                    applied_options: None,
                };
                self.reserve_window(
                    surface,
                    title,
                    Some(native_placement(bounds)),
                    Some(ghost),
                    cx,
                );
            }
            DockEffect::MoveSurface { surface, bounds } => {
                if let Some(stamp) = self.stamp_for(surface) {
                    self.windows
                        .request_placement(stamp, native_placement(bounds));
                    self.queue_window_apply(stamp, cx);
                }
            }
            DockEffect::SetSurfaceVisible { surface, visible } => {
                self.change_window(surface, cx, |slot| {
                    if let Some(ghost) = &mut slot.ghost {
                        ghost.visible = visible;
                    }
                });
            }
            DockEffect::SetSurfacePassthrough {
                surface,
                passthrough,
            } => {
                self.change_window(surface, cx, |slot| {
                    if let Some(ghost) = &mut slot.ghost {
                        ghost.passthrough = passthrough;
                    }
                });
            }
            DockEffect::UpdateSurfaceTitle { surface, title } => {
                let derive = title.is_none();
                let title = title.map_or_else(|| self.labels().window.clone(), Into::into);
                self.change_window(surface, cx, |slot| {
                    slot.title = title;
                    slot.derived_title = derive;
                });
                if derive {
                    self.defer_derived_title(surface, cx);
                }
            }
            DockEffect::ActivateSurface { surface } => {
                self.activate_surface_window(surface, cx);
            }
            DockEffect::FocusItem { surface, item } => {
                if let Some(location) = self
                    .core
                    .item_location(item)
                    .filter(|location| location.active && location.surface == surface)
                {
                    let focus_node = if location.tab_index.is_some() {
                        location.node
                    } else {
                        self.core
                            .focusable_tabs_nodes(surface)
                            .into_iter()
                            .rev()
                            .find(|&tabs| self.core.items_in_node(tabs).contains(&item))
                            .unwrap_or(location.node)
                    };
                    self.focus_node(surface, focus_node, cx);
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        if slot.frame.is_none() {
                            slot.pending_focus = Some(item);
                        } else {
                            let stamp = slot.stamp(surface);
                            self.defer_focus(stamp, item, cx);
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn defer_focus(&self, stamp: Stamp, item: ItemId, cx: &mut Context<Self>) {
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if session.current(ws)
                && let Some(handle) = ws.surface_window_handle(stamp.surface)
            {
                let _ = handle.update(cx, |_, window, cx| {
                    if let Some(target) = workspace.read(cx).focus_target(stamp, item, window, cx) {
                        target.focus(window, cx);
                    }
                });
            }
        });
    }

    pub(crate) fn refresh_derived_titles(&self, cx: &mut Context<Self>) {
        for (&surface, slot) in &self.windows.slots {
            if slot.derived_title && !slot.closing {
                self.defer_derived_title(surface, cx);
            }
        }
    }

    fn defer_derived_title(&self, surface: SurfaceId, cx: &mut Context<Self>) {
        let Some(stamp) = self.stamp_for(surface) else {
            return;
        };
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |ws, cx| {
                if !session.current(ws) || !ws.is_pop_out(surface) {
                    return;
                }
                let Some(slot) = ws.windows.get(stamp).filter(|slot| slot.derived_title) else {
                    return;
                };
                let title = ws.pop_out_title(surface, cx);
                if title != slot.title {
                    ws.change_window(surface, cx, |slot| slot.title = title);
                }
            });
        });
    }

    fn pop_out_title(&self, surface: SurfaceId, cx: &App) -> SharedString {
        if let Some(root) = self.core.main_root(surface) {
            let mut visible = self.core.items_in_root(root);
            visible.retain(|item| self.core.is_item_open(*item));
            if let [item] = visible.as_slice()
                && self
                    .core
                    .item_location(*item)
                    .is_some_and(|location| location.active && location.surface == surface)
                && let Some(panel) = self.panel(*item)
            {
                return panel.title(cx);
            }
        }
        self.labels().window.clone()
    }

    pub(crate) fn activate_surface_window(&mut self, surface: SurfaceId, cx: &mut Context<Self>) {
        if surface == self.core.primary_surface() {
            if let Some(handle) = self.surface_window_handle(surface)
                && let Some(stamp) = self.stamp_for(surface)
            {
                let weak = cx.weak_entity();
                let session = self.window_session(stamp);
                cx.defer(move |cx| {
                    if weak
                        .upgrade()
                        .is_some_and(|ws| session.current(ws.read(cx)))
                    {
                        let _ = handle.update(cx, |_, window, _| window.activate_window());
                    }
                });
            }
        } else {
            self.change_window(surface, cx, |slot| slot.activate = true);
        }
    }

    pub(crate) fn stamp_for(&self, surface: SurfaceId) -> Option<Stamp> {
        Some(self.windows.slots.get(&surface)?.stamp(surface))
    }

    fn change_window(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut WindowSlot),
    ) {
        if let Some(slot) = self.windows.slots.get_mut(&surface) {
            edit(slot);
            let stamp = slot.stamp(surface);
            self.queue_window_apply(stamp, cx);
        }
    }

    fn reserve_window(
        &mut self,
        surface: SurfaceId,
        title: SharedString,
        placement: Option<ViewportPlacement>,
        ghost: Option<Ghost>,
        cx: &mut Context<Self>,
    ) {
        let Some(stamp) = self.windows.reserve(surface, title, ghost) else {
            return;
        };
        if let Some(placement) = placement {
            self.windows.request_placement(stamp, placement);
        }
        let weak = cx.weak_entity();
        let session = self.window_session(stamp);
        cx.defer(move |cx| begin_open(&weak, session, cx));
    }

    pub(crate) fn register_window(
        &mut self,
        stamp: Stamp,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        let Some(slot) = self.windows.get_mut(stamp).filter(|slot| !slot.closing) else {
            return false;
        };
        let handle = window.window_handle();
        if slot.handle.is_some_and(|existing| existing != handle) {
            return false;
        }
        #[cfg(feature = "native-multiview")]
        if slot.ghost.is_none() {
            sync_dark_titlebar(window, self.style.theme.is_dark());
        }
        if slot.handle.is_some() {
            return true;
        }
        slot.handle = Some(handle);
        let weak = cx.weak_entity();
        slot.closed_observer = Some(cx.on_window_closed(move |cx, id| {
            if id == handle.window_id() {
                let _ = weak.update(cx, |ws, cx| ws.window_closed(stamp, id, cx));
            }
        }));
        true
    }

    #[cfg(feature = "native-multiview")]
    pub(crate) fn sync_native_theme(&self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        let windows: Vec<_> = self
            .windows
            .slots
            .iter()
            .filter(|(_, slot)| slot.ghost.is_none() && !slot.closing)
            .filter_map(|(&surface, slot)| {
                Some((self.window_session(slot.stamp(surface)), slot.handle?))
            })
            .collect();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            for (session, handle) in windows {
                let ws = workspace.read(cx);
                if session.current(ws) {
                    let is_dark = ws.theme().is_dark();
                    let _ = handle.update(cx, |_, window, _| sync_dark_titlebar(window, is_dark));
                }
            }
        });
    }

    pub(crate) fn observe_placement(
        &mut self,
        stamp: Stamp,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_pop_out(stamp.surface)
            || self.windows.get(stamp).is_none_or(|slot| {
                !slot.ready
                    || slot.closing
                    || slot.handle != Some(window.window_handle())
                    || slot.desired.map(|desired| desired.version) != slot.applied
            })
        {
            return;
        }
        let previous = self.core.surface_viewport_placement(stamp.surface);
        if let Some(placement) = viewport_placement(window, previous)
            && Some(placement) != previous
            && self
                .core
                .record_viewport_placement(stamp.surface, placement)
                .is_ok()
        {
            if let Some(desired) = self
                .windows
                .get_mut(stamp)
                .and_then(|slot| slot.desired.as_mut())
            {
                desired.placement = placement;
            }
            self.flush_effects(cx);
        }
    }

    /// Returns whether the window has opened and presented its first docking frame.
    pub fn is_surface_window_ready(&self, surface: SurfaceId) -> bool {
        self.windows.slots.get(&surface).is_some_and(|slot| {
            !slot.closing
                && slot.handle.is_some()
                && slot.frame.is_some()
                && (slot.ready || surface == self.core.primary_surface())
        })
    }

    fn queue_window_apply(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        let Some(slot) = self
            .windows
            .get_mut(stamp)
            .filter(|slot| slot.ready && !slot.closing && !slot.apply_queued)
        else {
            return;
        };
        slot.apply_queued = true;
        let weak = cx.weak_entity();
        let session = self.window_session(stamp);
        cx.defer(move |cx| apply_window(&weak, session, cx));
    }

    fn open_failed(&mut self, stamp: Stamp, message: SharedString, cx: &mut Context<Self>) {
        let Some(slot) = self.windows.get(stamp).filter(|slot| !slot.closing) else {
            return;
        };
        if slot.ghost.is_some() {
            self.clear_interaction(cx);
        }
        self.retire_window(stamp.surface, cx);
        if !self.windows.shutting_down && self.is_pop_out(stamp.surface) {
            let _ = self.core.recover_surface_to_primary(stamp.surface);
        }
        if let Some(handler) = self.on_window_error.clone() {
            let session = self.window_session(stamp);
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if weak.upgrade().is_some_and(|ws| {
                    let ws = ws.read(cx);
                    session.same_document(ws) && ws.stamp_for(stamp.surface).is_none()
                }) {
                    handler(stamp.surface, message, cx);
                }
            });
        }
        self.flush_effects(cx);
    }
}

#[cfg(feature = "native-multiview")]
pub(crate) fn sync_dark_titlebar(window: &Window, is_dark: bool) {
    if let Ok(handle) = HasWindowHandle::window_handle(window) {
        let _ = dockspace_os::set_window_dark_mode(handle, is_dark);
    }
}

// Retired windows must finish closing across session changes. Only use their
// physical handle here, since a replacement may already own the surface ID.
fn close_window(handle: AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    });
}

fn begin_open(weak: &WeakEntity<DockWorkspace>, session: WindowSession, cx: &mut App) {
    let Some(workspace) = weak.upgrade() else {
        return;
    };
    let ws = workspace.read(cx);
    if !session.current(ws) {
        return;
    }
    let stamp = session.stamp;
    let Some(slot) = ws
        .windows
        .get(stamp)
        .filter(|slot| !slot.closing && slot.open_task.is_none())
    else {
        return;
    };
    let provisional = slot.ghost.is_some();
    let title = slot.title.clone();
    let initial = slot.desired;
    let window_bounds = initial.map(|desire| window_bounds(desire.placement, cx));
    let options = if provisional {
        WindowOptions {
            window_bounds,
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: ws.desktop_sampler.is_some(),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        }
    } else {
        WindowOptions {
            window_bounds,
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone()),
                ..Default::default()
            }),
            ..Default::default()
        }
    };
    let customizer = if provisional {
        None
    } else {
        ws.customizer.clone()
    };
    launch_window(
        &workspace,
        session,
        options,
        initial,
        title,
        customizer,
        provisional,
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn launch_window(
    workspace: &Entity<DockWorkspace>,
    session: WindowSession,
    mut options: WindowOptions,
    initial: Option<DesiredPlacement>,
    title: SharedString,
    customizer: Option<Rc<dyn PopOutWindowCustomizer>>,
    provisional: bool,
    cx: &mut App,
) {
    let stamp = session.stamp;
    if let Some(customizer) = &customizer {
        customizer.customize_options(stamp.surface, &mut options, cx);
    }
    let native_title = options
        .titlebar
        .as_ref()
        .and_then(|bar| bar.title.clone())
        .unwrap_or_else(|| title.clone());
    let weak = workspace.downgrade();
    let root_weak = weak.clone();
    let opening = cx.open_window(options, move |window, cx| {
        let Some(workspace) = root_weak.upgrade().filter(|workspace| {
            workspace.update(cx, |ws, cx| {
                session.current(ws) && ws.register_window(stamp, window, cx)
            })
        }) else {
            window.remove_window();
            return cx.new(|_| WindowRoot(None));
        };
        window.set_window_title(&native_title);
        let body = if provisional {
            cx.new(|cx| ProvisionalDragView::new(workspace, stamp, cx))
                .into()
        } else {
            let close = workspace.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let Some(workspace) = close.upgrade() else {
                    return true;
                };
                let ws = workspace.read(cx);
                // Sample the session at the OS request, even on a reused native window.
                let request = ws.window_session(stamp);
                if !request.matches(ws, window) {
                    return true;
                }
                // An immediate approval can destroy the window. Let the platform close
                // callback return before committing a request that may retire its own window.
                let close = close.clone();
                window
                    .spawn(cx, async move |cx| {
                        let _ = cx.update(|window, cx| {
                            let _ = close.update(cx, |ws, cx| {
                                if request.matches(ws, window) {
                                    let _ = ws.request_close(
                                        dockspace::CloseScope::Surface(stamp.surface),
                                        window,
                                        cx,
                                    );
                                }
                            });
                        });
                    })
                    .detach();
                false
            });
            let root = cx.new(|cx| DockSurfaceView::for_instance(workspace, stamp, cx));
            if let Some(customizer) = customizer {
                customizer.wrap_root(stamp.surface, root, window, cx)
            } else {
                root.into()
            }
        };
        cx.new(|_| WindowRoot(Some(body)))
    });
    let task = cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| {
            finish_open(
                &weak,
                session,
                initial,
                title,
                result
                    .map(Into::into)
                    .map_err(|error| error.to_string().into()),
                cx,
            );
        });
    });
    workspace.update(cx, |ws, _| {
        if session.current(ws)
            && let Some(slot) = ws.windows.get_mut(stamp)
        {
            slot.open_task = Some(task);
        }
    });
}

fn finish_open(
    weak: &WeakEntity<DockWorkspace>,
    session: WindowSession,
    initial: Option<DesiredPlacement>,
    title: SharedString,
    result: Result<AnyWindowHandle, SharedString>,
    cx: &mut App,
) {
    let stamp = session.stamp;
    let Some(workspace) = weak.upgrade().filter(|ws| session.current(ws.read(cx))) else {
        if let Ok(handle) = result {
            close_window(handle, cx);
        }
        return;
    };
    match result {
        Ok(handle) => {
            let accepted = workspace.update(cx, |ws, cx| {
                let Some(slot) = ws
                    .windows
                    .get_mut(stamp)
                    .filter(|slot| !slot.closing && slot.handle == Some(handle))
                else {
                    return false;
                };
                slot.ready = true;
                slot.applied_title = Some(title);
                if slot.ghost.is_none() && !can_apply_native_bounds(handle, cx) {
                    slot.applied = initial.map(|desired| desired.version);
                }
                ws.queue_window_apply(stamp, cx);
                cx.notify();
                true
            });
            if !accepted {
                close_window(handle, cx);
            }
        }
        Err(error) => workspace.update(cx, |ws, cx| ws.open_failed(stamp, error, cx)),
    }
}

struct WindowUpdate {
    handle: AnyWindowHandle,
    placement: Option<DesiredPlacement>,
    title: Option<SharedString>,
    ghost: Option<Ghost>,
    activate: bool,
    simulated_desktop: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundsApplication {
    Applied,
    ResizeOnly,
    Failed,
}

fn apply_window(weak: &WeakEntity<DockWorkspace>, session: WindowSession, cx: &mut App) {
    let stamp = session.stamp;
    let Some(workspace) = weak.upgrade() else {
        return;
    };
    let Some(update) = workspace.update(cx, |ws, _| {
        if !session.current(ws) {
            return None;
        }
        let simulated_desktop = ws.desktop_sampler.is_some();
        let slot = ws
            .windows
            .get_mut(stamp)
            .filter(|slot| slot.ready && !slot.closing)?;
        slot.apply_queued = false;
        Some(WindowUpdate {
            handle: slot.handle?,
            placement: slot
                .desired
                .filter(|desire| slot.applied != Some(desire.version)),
            title: (slot.applied_title.as_ref() != Some(&slot.title)).then(|| slot.title.clone()),
            ghost: slot.ghost.clone(),
            activate: std::mem::take(&mut slot.activate),
            simulated_desktop,
        })
    }) else {
        return;
    };
    let target = update
        .placement
        .map(|desire| window_bounds(desire.placement, cx));
    let application = update.handle.update(cx, |_, window, cx| {
        if let Some(title) = &update.title {
            window.set_window_title(title);
        }
        let application = apply_bounds(window, &update, target);
        if update.activate {
            window.activate_window();
        }
        if update.placement.is_some() || update.ghost.is_some() {
            // The platform can synchronously deliver a resize while GPUI holds this window.
            // Re-read the backend's updated client size and DPI before the next frame.
            window.bounds_changed(cx);
        }
        application
    });
    let application = application.unwrap_or(BoundsApplication::Failed);
    if !session.current(workspace.read(cx)) {
        return;
    }
    if application == BoundsApplication::Failed {
        if update.ghost.is_some() {
            workspace.update(cx, |ws, cx| {
                ws.open_failed(stamp, "Could not configure tear-off preview".into(), cx);
            });
        } else if let Some(handler) = workspace.read(cx).on_window_error.clone() {
            handler(
                stamp.surface,
                "Could not apply dock window geometry".into(),
                cx,
            );
        }
        return;
    }
    workspace.update(cx, |ws, _| {
        if let Some(slot) = ws.windows.get_mut(stamp) {
            if application == BoundsApplication::Applied
                && let Some(placement) = update.placement
            {
                slot.applied = Some(placement.version);
            }
            if let Some(title) = update.title {
                slot.applied_title = Some(title);
            }
            #[cfg(feature = "native-multiview")]
            if let Some(ghost) = &mut slot.ghost {
                ghost.applied_options = Some((ghost.visible, ghost.passthrough));
            }
        }
    });
    if application == BoundsApplication::Applied && update.ghost.is_none() {
        let _ = update.handle.update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
        });
    }
}

fn apply_bounds(
    window: &mut Window,
    update: &WindowUpdate,
    target: Option<WindowBounds>,
) -> BoundsApplication {
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && dockspace_os::NativeWindowKey::from_handle(handle).is_some()
    {
        return if apply_native_bounds(handle, update) {
            BoundsApplication::Applied
        } else {
            BoundsApplication::Failed
        };
    }
    if let Some(bounds) = target {
        window.resize(bounds.get_bounds().size);
        if update.ghost.is_none()
            && window.is_maximized() != matches!(bounds, WindowBounds::Maximized(_))
        {
            window.zoom_window();
        }
    }
    if update.ghost.is_some() {
        return if update.simulated_desktop {
            BoundsApplication::Applied
        } else {
            BoundsApplication::Failed
        };
    }
    if update.placement.is_some_and(|desired| {
        logical_window_bounds(desired.placement).origin
            != window.window_bounds().get_bounds().origin
    }) {
        // GPUI can resize the existing window here. Retain the requested origin and keep
        // observation gated until a placement can be applied in full.
        BoundsApplication::ResizeOnly
    } else {
        BoundsApplication::Applied
    }
}

#[cfg(feature = "native-multiview")]
fn apply_native_bounds(handle: raw_window_handle::WindowHandle<'_>, update: &WindowUpdate) -> bool {
    if let Some(ghost) = &update.ghost {
        if ghost.applied_options.is_none() {
            return update.placement.is_some_and(|desired| {
                let bounds = desired.placement.bounds;
                dockspace_os::configure_provisional_window(
                    handle,
                    bounds.min(),
                    bounds.size(),
                    ghost.visible,
                ) && (ghost.passthrough || dockspace_os::set_hit_test_passthrough(handle, false))
            });
        }
        let moved = update.placement.is_none_or(|desired| {
            let rect = desired.placement.bounds;
            dockspace_os::move_window(handle, rect.min(), Some(rect.size()))
        });
        let (visible, passthrough) = ghost.applied_options.unwrap_or_default();
        return moved
            && (ghost.visible == visible
                || dockspace_os::set_window_visible(handle, ghost.visible))
            && (ghost.passthrough == passthrough
                || dockspace_os::set_hit_test_passthrough(handle, ghost.passthrough));
    }
    if let Some(desired) = update.placement {
        use dockspace_os::NativeWindowState::{Maximized, Normal};
        let caps = dockspace_os::capabilities();
        let bounds = match native_target(
            desired.placement,
            caps.desktop_coordinates_are_logical,
            &dockspace_os::monitor_work_areas(),
        ) {
            Ok(Some(bounds)) => bounds,
            Ok(None) => return true,
            Err(_) => return false,
        };
        let state = dockspace_os::window_placement_snapshot(handle).map(|snapshot| snapshot.state);
        if state.is_some_and(|state| state != Normal)
            && !dockspace_os::set_window_state(handle, Normal)
        {
            return false;
        }
        return dockspace_os::move_window(handle, bounds.min(), Some(bounds.size()))
            && (desired.placement.state == ViewportWindowState::Normal
                || dockspace_os::set_window_state(handle, Maximized));
    }
    true
}

fn can_apply_native_bounds(handle: AnyWindowHandle, cx: &mut App) -> bool {
    #[cfg(feature = "native-multiview")]
    {
        handle
            .update(cx, |_, window, _| {
                HasWindowHandle::window_handle(window)
                    .ok()
                    .and_then(dockspace_os::NativeWindowKey::from_handle)
                    .is_some()
            })
            .unwrap_or(false)
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        let _ = (handle, cx);
        false
    }
}

pub(crate) fn native_tear_off(window: &Window) -> bool {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::capabilities().supports_live_tear_off()
            && HasWindowHandle::window_handle(window)
                .ok()
                .and_then(dockspace_os::NativeWindowKey::from_handle)
                .is_some()
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        let _ = window;
        false
    }
}

fn viewport_placement(
    window: &Window,
    previous: Option<ViewportPlacement>,
) -> Option<ViewportPlacement> {
    let scale_factor = f64::from(window.scale_factor()).max(0.25);
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let Some(snapshot) = dockspace_os::window_placement_snapshot(handle)
    {
        use dockspace_os::NativeWindowState;
        let state = match snapshot.state {
            NativeWindowState::Maximized => ViewportWindowState::Maximized,
            NativeWindowState::Minimized => {
                previous.map_or(ViewportWindowState::Normal, |p| p.state)
            }
            NativeWindowState::Normal => ViewportWindowState::Normal,
        };
        if let Some(bounds) = snapshot.normal_bounds {
            let coordinate_space = if snapshot.desktop_coordinates_are_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            return Some(ViewportPlacement {
                bounds,
                coordinate_space,
                scale_factor,
                state,
            });
        }
        return previous.map(|placement| placement.with_state(state));
    }
    let bounds = window.window_bounds();
    let state = if matches!(bounds, WindowBounds::Windowed(_)) {
        ViewportWindowState::Normal
    } else {
        ViewportWindowState::Maximized
    };
    if state == ViewportWindowState::Maximized
        && let Some(previous) = previous
    {
        return Some(previous.with_state(state));
    }
    ViewportPlacement::logical(pixel_rect(bounds.get_bounds())?, scale_factor)
        .ok()
        .map(|p| p.with_state(state))
}

pub(crate) fn relative_pop_out(window: &Window) -> Option<ViewportPlacement> {
    let mut placement = viewport_placement(window, None)?;
    let unit = if placement.coordinate_space == ViewportCoordinateSpace::Physical {
        placement.scale_factor
    } else {
        1.0
    };
    let bounds = placement.bounds;
    placement.state = ViewportWindowState::Normal;
    placement.bounds = PhysicalRect::new(
        bounds.x() + 48.0 * unit,
        bounds.y() + 48.0 * unit,
        560.0 * unit,
        390.0 * unit,
    )
    .ok()?;
    Some(placement)
}

fn pixel_rect(bounds: Bounds<gpui::Pixels>) -> Option<PhysicalRect> {
    PhysicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .ok()
}

fn native_placement(bounds: PhysicalRect) -> ViewportPlacement {
    #[cfg(feature = "native-multiview")]
    if let Some(monitor) = nearest_monitor(&dockspace_os::monitor_work_areas(), bounds) {
        let coordinate_space = if dockspace_os::capabilities().desktop_coordinates_are_logical {
            ViewportCoordinateSpace::Logical
        } else {
            ViewportCoordinateSpace::Physical
        };
        return ViewportPlacement {
            bounds,
            coordinate_space,
            scale_factor: monitor.scale_factor.get(),
            state: ViewportWindowState::Normal,
        };
    }
    ViewportPlacement::physical(bounds)
}

fn logical_window_bounds(placement: ViewportPlacement) -> Bounds<gpui::Pixels> {
    let scale = if placement.coordinate_space == ViewportCoordinateSpace::Physical {
        placement.scale_factor.max(0.25)
    } else {
        1.0
    };
    let rect = placement.bounds;
    Bounds::new(
        gpui::point(px((rect.x() / scale) as f32), px((rect.y() / scale) as f32)),
        gpui::size(
            px((rect.width() / scale) as f32),
            px((rect.height() / scale) as f32),
        ),
    )
}

fn window_bounds(placement: ViewportPlacement, cx: &App) -> WindowBounds {
    let mut bounds = logical_window_bounds(placement);
    let displays = cx.displays();
    if !displays
        .iter()
        .any(|display| display.bounds().intersects(&bounds))
        && let Some(display) = cx.primary_display()
    {
        bounds.origin = display.bounds().origin + gpui::point(px(48.0), px(48.0));
    }
    match placement.state {
        ViewportWindowState::Normal => WindowBounds::Windowed(bounds),
        ViewportWindowState::Maximized => WindowBounds::Maximized(bounds),
    }
}

#[cfg(feature = "native-multiview")]
fn nearest_monitor(
    monitors: &[dockspace::MonitorWorkArea],
    rect: PhysicalRect,
) -> Option<&dockspace::MonitorWorkArea> {
    let center = rect.center();
    monitors.iter().min_by(|a, b| {
        a.bounds
            .distance_to_point(center)
            .total_cmp(&b.bounds.distance_to_point(center))
            .then_with(|| b.is_primary.cmp(&a.is_primary))
    })
}

#[cfg(feature = "native-multiview")]
fn native_target(
    placement: ViewportPlacement,
    logical_desktop: bool,
    monitors: &[dockspace::MonitorWorkArea],
) -> Result<Option<PhysicalRect>, dockspace::DockError> {
    // Keep GPUI's display-checked origin. An unconstrained resolve would restore a
    // saved origin on a disconnected monitor, overriding the fallback in window_bounds.
    if monitors.is_empty() {
        return Ok(None);
    }
    let space = if logical_desktop {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let options = dockspace::PlacementOptions::new(space).with_min_size(1.0, 1.0);
    let resolved = placement.resolve_for_monitors(monitors, options)?;
    Ok(Some(resolved.bounds))
}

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
    use dockspace::{LogicalRect, ScaleFactor, ViewportSnapshot};
    use dockspace_os::{
        NativeWindowKey, desktop_cursor_position, window_at_desktop_point, window_geometry,
    };

    if !native_tear_off(current) {
        return None;
    }
    let cursor = desktop_cursor_position()?;
    let now = cx.background_executor().now();
    let mut cached = windows.monitors.borrow_mut();
    if cached.as_ref().is_none_or(|(at, _)| {
        now.saturating_duration_since(*at) >= std::time::Duration::from_millis(250)
    }) {
        *cached = Some((now, dockspace_os::monitor_work_areas()));
    }
    let monitors = cached.as_ref()?.1.clone();
    drop(cached);
    let logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
    let mut excluded = Vec::new();
    let mut snapshots = Vec::new();
    let mut own = Vec::new();
    for handle in cx.windows() {
        let slot = windows
            .lookup(handle.window_id())
            .and_then(|stamp| Some((stamp, windows.get(stamp)?)));
        let probe = |window: &Window| {
            let raw = HasWindowHandle::window_handle(window).ok()?;
            // Even an unmapped or retiring window must remain in the exclusion set.
            let geometry = window_geometry(raw);
            let key = geometry
                .as_ref()
                .map(|g| g.key)
                .or_else(|| NativeWindowKey::from_handle(raw))?;
            Some((
                key,
                geometry,
                window.scale_factor(),
                window.is_window_active(),
            ))
        };
        let sample = if current.window_handle() == handle {
            probe(current)
        } else {
            handle
                .update(cx, |_, window, _| probe(window))
                .ok()
                .flatten()
        };
        let Some((key, geometry, scale, active)) = sample else {
            continue;
        };
        if slot.is_some_and(|(_, slot)| slot.ghost.is_some())
            || windows.retiring.contains_key(&handle.window_id())
        {
            excluded.push(key);
            continue;
        }
        own.push(key);
        let (Some((stamp, slot)), Some(geometry)) = (slot, geometry) else {
            continue;
        };
        let Some(frame) = slot.frame.as_ref() else {
            continue;
        };
        let Ok(scale_factor) = ScaleFactor::new(f64::from(scale)) else {
            continue;
        };
        let desktop_unit_scale = if logical {
            ScaleFactor::ONE
        } else {
            scale_factor
        };
        let size = frame.bounds.size;
        let offset = frame.bounds.origin;
        if let Ok(element) = LogicalRect::new(
            f64::from(offset.x),
            f64::from(offset.y),
            f64::from(size.width),
            f64::from(size.height),
        ) && let Ok(snapshot) = ViewportSnapshot::from_client_origin_and_element(
            stamp.surface,
            geometry.outer_bounds,
            geometry.client_origin,
            element,
            None,
            scale_factor,
            desktop_unit_scale,
            active,
        ) {
            snapshots.push((key, snapshot));
        }
    }
    let top = window_at_desktop_point(cursor, &excluded);
    let hovered = snapshots
        .iter()
        .find(|(key, viewport)| Some(*key) == top && viewport.contains_desktop_point(cursor));
    let hovered_surface = hovered.map(|(_, viewport)| viewport.surface);
    let hovered_local_pos =
        hovered.and_then(|(_, viewport)| viewport.desktop_to_local(cursor).ok());
    let own_window = top.is_some_and(|key| own.contains(&key));
    Some(DesktopDragInput {
        cursor,
        hovered_surface,
        hovered_local_pos,
        over_foreign_window: top.is_some() && !own_window,
        over_own_chrome: own_window && hovered_surface.is_none(),
        monitors,
        viewports: snapshots
            .into_iter()
            .map(|(_, viewport)| viewport)
            .collect(),
    })
}

#[cfg(all(test, feature = "native-multiview"))]
#[path = "../tests/gpui_integration/placement.rs"]
mod placement_tests;
