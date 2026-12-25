use dockspace::SurfaceKind;
use dockspace_host::{
    session::{
        ExistingWindowSlot, HostSession, ReconcilePlan, RetireReason, SessionStamp, ShutdownMode,
        SurfaceInstance, WindowSlotState, retain_focus_effects,
    },
    windows::{
        PlacementSync, PreviewMount, ProvisionalCoordinator, ProvisionalTarget,
        ProvisionalTransition,
    },
};
use std::collections::BTreeMap;
use std::rc::Rc;

use dockspace::{
    DesktopDragInput, DockEffect, ItemId, PhysicalRect, SurfaceId, SurfaceLayout,
    ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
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

mod desktop;
mod effects;
mod open;
mod placement;
mod primary_close;
pub(crate) use desktop::sample_desktop;
use open::begin_open;
use placement::{apply_window, can_apply_native_bounds, viewport_placement, window_bounds};
#[cfg(all(test, feature = "native-multiview"))]
use placement::{logical_window_bounds, native_target};
pub(crate) use placement::{native_tear_off, relative_pop_out};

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
    host_session: HostSession,
}

impl WindowSession {
    pub(crate) fn identity(self) -> SessionStamp {
        SessionStamp {
            session: self.host_session,
            instance: SurfaceInstance(self.stamp.surface, self.stamp.instance.get()),
        }
    }

    fn same_document(self, ws: &DockWorkspace) -> bool {
        self.host_session == ws.session.session() && ws.session.is_current(&ws.core)
    }

    pub(crate) fn current(self, ws: &DockWorkspace) -> bool {
        self.same_document(ws)
            && ws
                .windows
                .get(self.stamp)
                .is_some_and(|slot| !slot.closing())
    }

    pub(crate) fn matches(self, ws: &DockWorkspace, window: &Window) -> bool {
        self.current(ws) && ws.window_stamp(window) == Some(self.stamp)
    }
}

pub(crate) struct Ghost {
    pub(crate) mount: std::cell::RefCell<PreviewMount>,
    pub(crate) coordinator: ProvisionalCoordinator,
    pub(crate) direction: dockspace::LayoutDirection,
    #[cfg(feature = "native-multiview")]
    applied: dockspace_os::ProvisionalWindowState,
}

pub(crate) struct WindowSlot {
    pub(crate) instance: SurfaceInstanceId,
    pub(crate) handle: Option<AnyWindowHandle>,
    pub(crate) frame: Option<FrameGeometry>,
    pub(crate) buffers: dockspace::SolveBuffers,
    pub(crate) layout: Option<Rc<SurfaceLayout>>,
    pub(crate) origin: gpui::Point<gpui::Pixels>,
    placement: PlacementSync,
    // Public revisions span all windows. PlacementSync revisions are per slot.
    version: u64,
    pub(crate) applied_version: Option<u64>,
    resized_version: Option<u64>,
    pub(crate) ghost: Option<Ghost>,
    state: WindowSlotState,
    pub(crate) title: SharedString,
    closed_observer: Option<Subscription>,
    applied_title: Option<SharedString>,
    derived_title: bool,
    open_task: Option<Task<()>>,
    apply_queued: bool,
    activate: bool,
    pub(crate) pending_focus: Option<ItemId>,
}

impl WindowSlot {
    pub(crate) fn clear_geometry(&mut self) {
        self.frame = None;
        if let Some(layout) = self.layout.take().and_then(Rc::into_inner) {
            self.buffers.recycle_layout(layout);
        }
    }

    pub(crate) fn closing(&self) -> bool {
        self.state == WindowSlotState::Closing
    }

    pub(crate) fn desired(&self) -> Option<DesiredPlacement> {
        if self.version == 0 {
            return None;
        }
        Some(DesiredPlacement {
            placement: self.placement.desired()?.placement,
            version: self.version,
        })
    }

    fn acknowledge(&mut self, desired: DesiredPlacement) {
        if self.version == desired.version
            && let Some(write) = self.placement.pending()
        {
            self.placement.acknowledge(write, true);
            self.applied_version = Some(desired.version);
            self.resized_version = None;
        }
    }

    fn note_resize_only(&mut self, desired: DesiredPlacement) {
        if self.version == desired.version && self.placement.pending().is_some() {
            self.resized_version = Some(desired.version);
        }
    }

    fn placement_to_apply(&self) -> Option<DesiredPlacement> {
        self.placement
            .pending()
            .filter(|_| self.resized_version != Some(self.version))
            .and_then(|_| self.desired())
    }

    fn new(instance: SurfaceInstanceId, title: SharedString, ghost: Option<Ghost>) -> Self {
        Self {
            instance,
            title,
            ghost,
            handle: None,
            frame: None,
            buffers: dockspace::SolveBuffers::default(),
            layout: None,
            origin: gpui::Point::default(),
            placement: PlacementSync::default(),
            version: 0,
            applied_version: None,
            resized_version: None,
            state: WindowSlotState::Opening,
            closed_observer: None,
            applied_title: None,
            derived_title: false,
            open_task: None,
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
    pub(crate) primary: SurfaceId,
    pub(crate) slots: BTreeMap<SurfaceId, WindowSlot>,
    retiring: BTreeMap<WindowId, RetiringWindow>,
    pub(crate) primary_close: Option<(Stamp, AnyWindowHandle)>,
    next_instance: u64,
    placement_version: u64,
    #[cfg(feature = "native-multiview")]
    sampler: dockspace_os::DesktopSampler,
}

impl WindowRegistry {
    pub(crate) fn existing(&self) -> impl Iterator<Item = ExistingWindowSlot> + '_ {
        self.slots.iter().map(|(&id, slot)| ExistingWindowSlot {
            instance: SurfaceInstance(id, slot.instance.get()),
            kind: if id == self.primary {
                SurfaceKind::Main
            } else if slot.ghost.is_some() {
                SurfaceKind::Provisional
            } else {
                SurfaceKind::PopOut
            },
            state: slot.state,
            handle: (),
        })
    }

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
            #[cfg(feature = "native-multiview")]
            sampler: dockspace_os::DesktopSampler {
                monitors: dockspace_os::MonitorCache::default(),
            },
        }
    }

    fn reserve(
        &mut self,
        surface: SurfaceId,
        title: SharedString,
        ghost: Option<Ghost>,
    ) -> Option<Stamp> {
        if self.slots.contains_key(&surface) {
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
            slot.desired()
                .is_some_and(|desired| desired.placement == placement)
        }) {
            return;
        }
        let Some(version) = self.placement_version.checked_add(1) else {
            return;
        };
        self.placement_version = version;
        if let Some(slot) = self.get_mut(stamp) {
            slot.placement.request(placement, false);
            slot.version = version;
        }
    }

    pub(crate) fn reserves_panel(&self, item: ItemId) -> bool {
        self.slots.values().any(|slot| {
            slot.ghost
                .as_ref()
                .is_some_and(|ghost| ghost.mount.borrow().omit_source() == Some(item))
        }) || self.retiring.values().any(|window| {
            window
                .preview
                .as_ref()
                .is_some_and(|ghost| ghost.mount.borrow().omit_source() == Some(item))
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
            host_session: self.session.session(),
        }
    }

    pub(crate) fn reconcile_windows(&mut self, mut plan: ReconcilePlan, cx: &mut Context<Self>) {
        self.windows.primary_close = None;
        if self.close.retiring_children() {
            plan.open.clear();
            plan.retire.extend(
                plan.rebind
                    .drain(..)
                    .map(|slot| (slot, RetireReason::Shutdown)),
            );
        }
        for (slot, _) in plan.retire {
            self.retire_window(slot.instance.0, cx);
        }
        // A raw edit can exchange primary and child IDs. The mounted primary
        // follows its physical window after the conflicting child has retired.
        let primary = self.core.primary_surface();
        if self.windows.primary != primary {
            let previous = std::mem::replace(&mut self.windows.primary, primary);
            if let Some(slot) = self.windows.slots.remove(&previous) {
                self.windows.slots.insert(primary, slot);
            }
        }
        for surface in
            std::iter::once(primary).chain(plan.rebind.into_iter().map(|slot| slot.instance.0))
        {
            let Some(slot) = self.windows.slots.get_mut(&surface) else {
                continue;
            };
            slot.clear_geometry();
            slot.apply_queued = false;
            slot.activate = false;
            slot.pending_focus = None;
        }
        // Reset diffs may refer to an old ghost or an intermediate layout in the edit.
        let mut effects = self.core.drain_effects();
        retain_focus_effects(&self.core, &mut effects);
        self.core.emit_open_pop_out_effects();
        // Core emits durable surfaces in the same order as the plan. Replay
        // metadata on survivors too, including a cleared placement or title.
        let mut opening = plan.open.into_iter().peekable();
        for effect in self.core.drain_effects().into_iter().chain(effects) {
            if let DockEffect::OpenSurface { surface, .. } = &effect
                && opening.next_if_eq(surface).is_none()
                && !self.windows.slots.contains_key(surface)
            {
                continue;
            }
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
                slot.state = WindowSlotState::Closing;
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
        // Application exit always retires children, even for independent windows.
        self.close =
            Self::close_coordinator(dockspace_host::close::PopOutCloseBehavior::CloseWithMain);
        self.close.accept_shutdown(&mut self.core);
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
            if self.close.shutdown() == ShutdownMode::Running || self.close.retiring_children() {
                self.shutdown_pop_out_windows(cx);
            }
        } else if !self.close.retiring_children() && self.is_pop_out(stamp.surface) {
            let _ = self.core.recover_surface_to_primary(stamp.surface);
        }
        self.flush_effects(cx);
    }

    pub(crate) fn has_live_primary_window(&self) -> bool {
        self.windows
            .slots
            .get(&self.core.primary_surface())
            .is_some_and(|slot| slot.state == WindowSlotState::Ready && slot.handle.is_some())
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
        if self.close.retiring_children() {
            return;
        }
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
        let Some(slot) = self.windows.get_mut(stamp).filter(|slot| !slot.closing()) else {
            return false;
        };
        let handle = window.window_handle();
        if slot.handle.is_some_and(|existing| existing != handle) {
            return false;
        }
        #[cfg(feature = "native-multiview")]
        if let Some(ghost) = &mut slot.ghost {
            let native = HasWindowHandle::window_handle(window)
                .ok()
                .and_then(dockspace_os::NativeWindowKey::from_handle)
                .is_some();
            ghost.coordinator.set_native_managed(native);
        } else {
            sync_dark_titlebar(window, self.style.theme.is_dark());
        }
        if slot.handle.is_some() {
            return true;
        }
        slot.handle = Some(handle);
        if stamp.surface == self.core.primary_surface() {
            slot.state = WindowSlotState::Ready;
        }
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
            .filter(|(_, slot)| slot.ghost.is_none() && !slot.closing())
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
                slot.state != WindowSlotState::Ready
                    || slot.handle != Some(window.window_handle())
                    || slot.placement.pending().is_some()
            })
        {
            return;
        }
        let previous = self.core.surface_viewport_placement(stamp.surface);
        if let Some((sample, minimized)) = viewport_placement(window, previous)
            && let Some(placement) = self
                .windows
                .get_mut(stamp)
                .and_then(|s| s.placement.observe(sample, minimized))
            && Some(placement) != previous
            && self
                .core
                .record_viewport_placement(stamp.surface, placement)
                .is_ok()
        {
            self.flush_effects(cx);
        }
    }

    /// Returns whether the window has opened and presented its first docking frame.
    pub fn is_surface_window_ready(&self, surface: SurfaceId) -> bool {
        self.windows.slots.get(&surface).is_some_and(|slot| {
            slot.state == WindowSlotState::Ready && slot.handle.is_some() && slot.frame.is_some()
        })
    }

    fn queue_window_apply(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        let Some(slot) = self
            .windows
            .get_mut(stamp)
            .filter(|slot| slot.state == WindowSlotState::Ready && !slot.apply_queued)
        else {
            return;
        };
        slot.apply_queued = true;
        let weak = cx.weak_entity();
        let session = self.window_session(stamp);
        cx.defer(move |cx| apply_window(&weak, session, cx));
    }

    fn open_failed(&mut self, stamp: Stamp, message: SharedString, cx: &mut Context<Self>) {
        let Some(slot) = self.windows.get(stamp).filter(|slot| !slot.closing()) else {
            return;
        };
        if slot.ghost.is_some() {
            self.clear_interaction(cx);
        }
        self.retire_window(stamp.surface, cx);
        if !self.close.retiring_children() && self.is_pop_out(stamp.surface) {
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

#[cfg(all(test, feature = "native-multiview"))]
#[path = "../tests/gpui_integration/placement.rs"]
mod placement_tests;
