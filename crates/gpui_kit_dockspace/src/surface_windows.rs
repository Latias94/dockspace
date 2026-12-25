//! Asynchronous window lifecycle for a `DockWorkspace`.

#[path = "surface_windows/effects.rs"]
mod effects;
#[path = "surface_windows/operations.rs"]
mod operations;
#[path = "surface_windows/preview.rs"]
mod preview;
use operations::{draw_window, reconcile_window, schedule_close};
use std::collections::BTreeMap;
use std::rc::Rc;

use dockspace::{
    DockEffect, DragSource, ItemId, PaneSizing, SurfaceId, SurfaceKind, ViewportPlacement,
};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Context, DisplayId, Entity, EntityId,
    FocusHandle, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Task,
    WeakEntity, Window, WindowId, WindowOptions, div,
};

use super::DockWorkspace;
use crate::multiview_bridge::{
    BoundsApplication, SurfaceWindowRecord, apply_window_placement, desktop_viewport_placement,
    pop_out_window_options, provisional_window_options, viewport_placement,
};
use crate::panel::DockPanelHandle;
use crate::view::{DockSurfaceView, ProvisionalDragView};

use dockspace_host::session::{
    ExistingWindowSlot, ReconcilePlan, SessionStamp, ShutdownMode, SurfaceInstance as HostInstance,
    WindowSlotState, retain_focus_effects,
};
use dockspace_host::windows::{
    CustomPreviewPolicy, PlacementSync, PlacementWrite, PreviewMount, ProvisionalCoordinator,
    ProvisionalTarget, ProvisionalTransition,
};

/// A GPUI mount carries the session stamp allocated before asynchronous open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceInstance {
    pub(super) stamp: SessionStamp,
}
impl SurfaceInstance {
    pub(crate) const fn surface(self) -> SurfaceId {
        self.stamp.instance.0
    }

    pub(crate) fn chrome_id(self) -> gpui::ElementId {
        gpui::ElementId::NamedInteger(
            format!("dockspace-chrome:{}", self.stamp.instance.1).into(),
            self.stamp.session.generation(),
        )
    }

    pub(crate) fn menu_id(self, name: &'static str, id: u64) -> gpui::ElementId {
        if self.stamp.session.generation() == 0 {
            (name, id).into()
        } else {
            SharedString::from(format!("{name}:{}:{id}", self.stamp.session.generation())).into()
        }
    }
}

struct PendingSurfaceOpen {
    instance: SurfaceInstance,
    origin_display: Option<DisplayId>,
    task: Option<Task<()>>,
}

#[derive(Clone)]
struct GhostWindow {
    coordinator: ProvisionalCoordinator,
    #[cfg(feature = "native-multiview")]
    native: dockspace_os::ProvisionalWindowState,
    source: Option<DragSource>,
    panel: Option<(ItemId, DockPanelHandle)>,
    origin: Option<SurfaceInstance>,
}

impl GhostWindow {
    fn is_visible_with_passthrough(&self) -> bool {
        self.coordinator.is_effectively_visible()
            && self
                .coordinator
                .applied()
                .is_some_and(|target| target.passthrough)
    }
}

pub(super) struct SurfaceWindowState {
    instance: SurfaceInstance,
    kind: SurfaceKind,
    pub(super) record: Option<SurfaceWindowRecord>,
    pending: Option<PendingSurfaceOpen>,
    pub(super) closing: bool,
    placement: PlacementSync,
    // A restored or newly opened surface without durable bounds can still need a presentation change.
    presentation_override: Option<bool>,
    // Diagnostic API reports programmatic writes independently of subsequent OS observations.
    #[cfg(feature = "test-support")]
    last_applied_placement: Option<ViewportPlacement>,
    title: Option<String>,
    title_changed: bool,
    default_title: SharedString,
    activate: bool,
    focus_item: Option<ItemId>,
    ghost: Option<GhostWindow>,
}

impl SurfaceWindowState {
    fn request_placement(&mut self, placement: ViewportPlacement, minimized: bool) {
        self.presentation_override = None;
        self.placement.request(placement, minimized);
    }

    fn request_minimized(&mut self, minimized: bool) {
        if self
            .placement
            .desired()
            .or(self.placement.applied())
            .is_some()
        {
            self.presentation_override = None;
            self.placement.request_minimized(minimized);
        } else {
            self.presentation_override = Some(minimized);
        }
    }

    fn desired_minimized(&self) -> bool {
        self.presentation_override
            .unwrap_or_else(|| self.placement.desired().is_some_and(|w| w.minimized))
    }

    fn has_pending_placement(&self) -> bool {
        self.placement.pending().is_some() || self.presentation_override.is_some()
    }

    fn record_application(
        &mut self,
        application: BoundsApplication,
        write: Option<PlacementWrite>,
        minimized: bool,
        unplaced_baseline: Option<ViewportPlacement>,
    ) {
        if application == BoundsApplication::Failed {
            return;
        }
        #[cfg(feature = "test-support")]
        if self.placement.desired() == write {
            self.last_applied_placement = write.map(|w| w.placement);
        }
        if application == BoundsApplication::ResizeOnly {
            if write.is_some() && self.placement.pending() == write {
                if self.presentation_override == Some(minimized) {
                    self.presentation_override = None;
                }
                self.placement.clear_for_unplaced_surface(unplaced_baseline);
            } else if write.is_none() && self.presentation_override == Some(minimized) {
                self.presentation_override = None;
                self.placement.clear_for_unplaced_surface(unplaced_baseline);
            }
            return;
        }
        if application != BoundsApplication::Applied {
            return;
        }
        if let Some(write) = write {
            self.placement.acknowledge(write, true);
        } else if self.presentation_override == Some(minimized) {
            self.presentation_override = None;
            self.placement.clear_for_unplaced_surface(unplaced_baseline);
        }
    }
}

pub(super) struct LivePreviewMount {
    ghost: SurfaceInstance,
    entity: EntityId,
    pub(super) item: ItemId,
    pub(super) title: SharedString,
    pub(super) sizing: PaneSizing,
    pub(super) closable: bool,
    pub(super) zoomable: bool,
    pub(super) dirty: bool,
    lease: PreviewMount,
}

type CustomizeOptions = Rc<dyn Fn(SurfaceId, &mut WindowOptions, &mut App) -> Result<(), String>>;
type WrapContent = Rc<dyn Fn(SurfaceId, AnyView, &mut Window, &mut App) -> AnyView>;

/// Customizes desktop pop-outs opened asynchronously by [`DockWorkspace`].
///
/// The workspace builds the surface view, installs the close handler, and wraps the result in
/// `gpui_kit::base::Root`. A wrapper should mount the supplied view inside its application chrome.
#[derive(Clone, Default)]
pub struct PopOutWindowCustomizer {
    options: Option<CustomizeOptions>,
    wrap: Option<WrapContent>,
}

impl PopOutWindowCustomizer {
    /// Adds an options callback. Returning an error cancels the open and recovers the surface.
    #[must_use]
    pub fn with_options(
        mut self,
        customize: impl Fn(SurfaceId, &mut WindowOptions, &mut App) -> Result<(), String> + 'static,
    ) -> Self {
        self.options = Some(Rc::new(customize));
        self
    }

    /// Wraps the supplied pop-out content with application views, themes, or key contexts.
    #[must_use]
    pub fn with_root(
        mut self,
        wrap: impl Fn(SurfaceId, AnyView, &mut Window, &mut App) -> AnyView + 'static,
    ) -> Self {
        self.wrap = Some(Rc::new(wrap));
        self
    }
}

struct WindowContent(Option<AnyView>);

impl Render for WindowContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

impl DockWorkspace {
    /// Installs callbacks for customizing and wrapping future pop-out windows.
    pub fn set_pop_out_window_customizer(&mut self, customizer: PopOutWindowCustomizer) {
        self.pop_out_window_customizer = customizer;
    }

    /// Closes all pop-out windows and cancels outstanding opens for workspace shutdown.
    /// This preserves the durable pop-out layout for persistence.
    pub fn shutdown_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        self.ensure_bound_core(cx);
        self.close.accept_shutdown(&mut self.dockspace);
        self.close_pop_out_windows(cx);
    }

    /// Closes all pop-out windows while the primary workspace remains active. Panels are recovered
    /// into the primary surface when each window closes, including surfaces still waiting to open.
    pub fn close_all_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        self.ensure_bound_core(cx);
        self.close_pop_out_windows(cx);
    }

    fn close_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        self.cancel_primary_close();
        self.cancel_gestures();
        let primary = self.dockspace.primary_surface();
        for surface in self
            .dockspace
            .surfaces()
            .into_iter()
            .filter(|s| *s != primary)
        {
            if let Some(state) = self.surface_windows.get_mut(&surface) {
                state.closing = true;
                state.pending = None;
                if let Some(record) = &state.record {
                    schedule_close(state.instance, record.handle, cx);
                    continue;
                }
                self.surface_windows.remove(&surface);
            }
            if self.close.shutdown() == ShutdownMode::Running {
                let _ = self.dockspace.recover_surface_to_primary(surface);
            }
        }
        self.sync_and_notify(cx);
    }

    /// Changes the live minimized state of a pop-out while retaining its durable placement.
    /// Returns whether a placement could be scheduled for the current window instance.
    pub fn set_pop_out_minimized(
        &mut self,
        surface: SurfaceId,
        minimized: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let Some(state) = self
            .effect_state(surface)
            .filter(|state| state.kind == SurfaceKind::PopOut)
        else {
            return false;
        };
        state.request_minimized(minimized);
        let instance = state.instance;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            if let Some(workspace) = weak.upgrade() {
                reconcile_window(&workspace, instance, cx);
            }
        });
        true
    }

    fn allocate_surface_instance(
        &mut self,
        surface: SurfaceId,
        kind: SurfaceKind,
    ) -> SurfaceInstance {
        let instance = SurfaceInstance {
            stamp: SessionStamp {
                instance: HostInstance(surface, self.next_surface_instance),
                session: self.current_session(),
            },
        };
        self.next_surface_instance += 1;
        self.surface_windows.insert(
            surface,
            SurfaceWindowState {
                instance,
                kind,
                record: None,
                pending: None,
                closing: false,
                placement: PlacementSync::default(),
                presentation_override: None,
                #[cfg(feature = "test-support")]
                last_applied_placement: None,
                title: None,
                title_changed: false,
                default_title: SharedString::default(),
                activate: false,
                focus_item: None,
                ghost: None,
            },
        );
        instance
    }

    pub(crate) fn host_surface_instance(&mut self, surface: SurfaceId) -> Option<SurfaceInstance> {
        if self.dockspace.surface_kind(surface) != Some(SurfaceKind::Main) {
            return None;
        }
        if let Some(state) = self.surface_windows.get(&surface) {
            return self
                .live_surface_instance(state.instance)
                .then_some(state.instance);
        }
        Some(self.allocate_surface_instance(surface, SurfaceKind::Main))
    }

    fn session_matches(&self, instance: SurfaceInstance) -> bool {
        instance.stamp.session == self.current_session() && self.core_is_current()
    }

    // Only the mounted view can adopt a new binding, and only for its own physical window.
    pub(crate) fn mounted_instance(&self, previous: SurfaceInstance) -> Option<SurfaceInstance> {
        [previous.surface(), self.dockspace.primary_surface()]
            .into_iter()
            .filter_map(|surface| self.current_surface_instance(surface))
            .find(|instance| instance.stamp.instance.1 == previous.stamp.instance.1)
    }

    pub(super) fn existing_window_slots(&self) -> Vec<ExistingWindowSlot<Option<AnyWindowHandle>>> {
        self.surface_windows
            .values()
            .map(|state| ExistingWindowSlot {
                instance: state.instance.stamp.instance,
                kind: state.kind,
                state: if state.closing {
                    WindowSlotState::Closing
                } else if state.pending.is_some() || state.record.is_none() {
                    WindowSlotState::Opening
                } else {
                    WindowSlotState::Ready
                },
                handle: state.record.as_ref().map(|r| r.handle),
            })
            .collect()
    }

    pub(super) fn apply_reconcile_plan(
        &mut self,
        plan: ReconcilePlan<Option<AnyWindowHandle>>,
        cx: &mut Context<Self>,
    ) {
        // Rebuild from the final durable snapshot. Queued effects can describe a ghost or
        // an intermediate layout whose IDs have already been recycled.
        let mut requests = self.dockspace.drain_effects();
        retain_focus_effects(&self.dockspace, &mut requests);
        for (slot, _) in plan.retire {
            if let Some(state) = self.surface_windows.remove(&slot.instance.0)
                && let Some(handle) = slot.handle
            {
                schedule_close(state.instance, handle, cx);
            }
        }
        // Only the host main window and ready pop-outs survived the diff.
        let session = self.current_session();
        for (surface, mut state) in std::mem::take(&mut self.surface_windows) {
            let surface = if state.kind == SurfaceKind::Main {
                self.dockspace.primary_surface()
            } else {
                surface
            };
            state.instance.stamp.instance.0 = surface;
            state.instance.stamp.session = session;
            state.activate = false;
            state.focus_item = None;
            if state.kind == SurfaceKind::PopOut {
                state.title_changed = true;
                state.placement.clear_for_unplaced_surface(None);
                state.presentation_override = None;
                #[cfg(feature = "test-support")]
                {
                    state.last_applied_placement = None;
                }
                // Apply normal presentation even when the restored placement is absent.
                state.request_minimized(false);
            }
            self.surface_windows.insert(surface, state);
        }
        if !plan.rebind.is_empty() || !plan.open.is_empty() {
            self.dockspace.emit_open_pop_out_effects();
        }
        let mut effects = self.dockspace.drain_effects();
        effects.extend(requests);
        self.queue_window_effects(effects, cx);
    }

    pub(super) fn resume_pending_focus(&self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        if self.surface_windows[&instance.surface()]
            .focus_item
            .is_some()
            && self
                .window_record(instance.surface())
                .is_some_and(|record| record.focus_scope.is_some())
        {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = weak.upgrade() {
                    reconcile_window(&workspace, instance, cx);
                }
            });
        }
    }

    fn defer_pop_out_title(&self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        let surface = instance.surface();
        let Some(item) = self.dockspace.first_active_item(surface) else {
            return;
        };
        let handle = self.surface_window_handle(surface);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |ws, cx| {
                if !ws.live_surface_instance(instance)
                    || handle.is_some_and(|old| ws.surface_window_handle(surface) != Some(old))
                    || ws.surface_windows[&surface].title.is_some()
                    || ws.dockspace.first_active_item(surface) != Some(item)
                {
                    return;
                }
                let title = ws.title_for_item(item, cx);
                let state = ws.surface_windows.get_mut(&surface).expect("live pop-out");
                state.title = Some(title);
                state.title_changed = true;
            });
        });
    }

    pub(crate) fn live_surface_instance(&self, instance: SurfaceInstance) -> bool {
        if !self.session_matches(instance) {
            return false;
        }
        self.surface_windows
            .get(&instance.surface())
            .is_some_and(|state| {
                state.instance == instance
                    && !state.closing
                    && self.dockspace.surface_kind(instance.surface()) == Some(state.kind)
            })
    }

    pub(crate) fn current_surface_instance(&self, surface: SurfaceId) -> Option<SurfaceInstance> {
        let instance = self.surface_windows.get(&surface)?.instance;
        self.live_surface_instance(instance).then_some(instance)
    }

    pub(crate) fn matches_window(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.live_surface_instance(instance)
            && self
                .window_record(instance.surface())
                .is_some_and(|record| {
                    record.handle.window_id() == window.window_handle().window_id()
                })
    }

    pub(super) fn window_record(&self, surface: SurfaceId) -> Option<&SurfaceWindowRecord> {
        self.current_surface_instance(surface)?;
        self.surface_windows.get(&surface)?.record.as_ref()
    }

    pub(super) fn window_record_mut(
        &mut self,
        instance: SurfaceInstance,
    ) -> Option<&mut SurfaceWindowRecord> {
        let slot = self.surface_windows.get_mut(&instance.surface())?;
        (slot.instance == instance).then_some(())?;
        slot.record.as_mut()
    }

    pub(crate) fn window_records(
        &self,
    ) -> impl Iterator<Item = (SurfaceInstance, &SurfaceWindowRecord)> {
        self.surface_windows.values().filter_map(|slot| {
            self.live_surface_instance(slot.instance)
                .then_some((slot.instance, slot.record.as_ref()?))
        })
    }

    pub(super) fn instance_for_window(&self, id: WindowId) -> Option<SurfaceInstance> {
        self.surface_windows.values().find_map(|slot| {
            (slot.record.as_ref()?.handle.window_id() == id).then_some(slot.instance)
        })
    }

    pub(crate) fn register_from_window(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
    ) -> Option<&mut SurfaceWindowRecord> {
        if !self.live_surface_instance(instance) {
            return None;
        }
        SurfaceWindowRecord::register(
            &mut self.surface_windows.get_mut(&instance.surface())?.record,
            window,
        )
    }

    pub(crate) fn observe_window_placement(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.matches_window(instance, window) {
            return;
        }
        let state = &self.surface_windows[&instance.surface()];
        if state.kind != SurfaceKind::PopOut
            || state.pending.is_some()
            || state.has_pending_placement()
        {
            return;
        }
        let previous = self
            .dockspace
            .surface_viewport_placement(instance.surface());
        let observed = viewport_placement(window, previous);
        let state = self
            .surface_windows
            .get_mut(&instance.surface())
            .expect("live window state");
        let minimized = observed
            .minimized
            .unwrap_or_else(|| state.desired_minimized());
        if let Some(placement) = observed.placement.or(previous)
            && let Some(placement) = state.placement.observe(placement, minimized)
            && previous != Some(placement)
            && self
                .dockspace
                .record_viewport_placement(instance.surface(), placement)
                .is_ok()
        {
            self.sync_and_notify(cx);
        }
    }

    pub(super) fn record_placement_event(
        &mut self,
        surface: SurfaceId,
        placement: ViewportPlacement,
        cx: &mut Context<Self>,
    ) {
        if self.dockspace.surface_viewport_placement(surface) != Some(placement) {
            return;
        }
        let Some(state) = self
            .effect_state(surface)
            .filter(|state| state.kind == SurfaceKind::PopOut)
        else {
            return;
        };
        if state
            .placement
            .desired()
            .is_some_and(|w| w.placement == placement)
        {
            return;
        }
        let minimized = state.desired_minimized();
        if state.pending.is_some() || state.has_pending_placement() {
            state.request_placement(placement, minimized);
            let instance = state.instance;
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = workspace.upgrade() {
                    reconcile_window(&workspace, instance, cx);
                }
            });
        } else {
            state.placement.seed_applied(placement, minimized);
        }
    }

    pub(super) fn handle_window_closed(&mut self, window_id: WindowId, cx: &mut Context<Self>) {
        let Some(instance) = self.instance_for_window(window_id) else {
            return;
        };
        self.surface_windows
            .get_mut(&instance.surface())
            .expect("registered slot")
            .record = None;
        if !self.core_is_current() {
            self.ensure_bound_core(cx);
            return;
        }
        self.release_live_preview(instance);
        self.forget_tab_context_menu(instance);
        let surface = instance.surface();
        let Some(state) = self
            .surface_windows
            .get(&surface)
            .filter(|state| state.instance == instance)
        else {
            // A retired window can finish closing after a replacement has registered.
            cx.notify();
            return;
        };
        let (kind, closing) = (state.kind, state.closing);
        self.remove_surface_state(instance, cx);
        if self.active_gesture_surface == Some(instance) {
            self.cancel_gestures();
        }
        match kind {
            SurfaceKind::Main => {
                self.cancel_primary_close();
            }
            SurfaceKind::PopOut
                if !self.close.retiring_children()
                    && (closing || self.has_live_primary_window()) =>
            {
                let _ = self.dockspace.recover_surface_to_primary(surface);
            }
            SurfaceKind::Provisional
                if !closing && self.dockspace.surface_kind(surface) == Some(kind) =>
            {
                self.cancel_gestures();
                self.report_window_error(
                    instance,
                    "tear-off preview window closed unexpectedly".into(),
                    cx,
                );
            }
            _ => {}
        }
        self.sync_and_notify(cx);
    }

    fn remove_surface_state(&mut self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        let surface = instance.surface();
        if let Some(record) = self
            .surface_windows
            .remove(&surface)
            .and_then(|slot| slot.record)
        {
            schedule_close(instance, record.handle, cx);
        }
        self.solve_buffers.remove(&surface);
        self.last_layouts.remove(&surface);
        self.surface_geometries.remove(&surface);
        self.measured_tab_bars.remove(&surface);
        self.focused_nodes.remove(&surface);
        if self.resize_hover.hovered_instance() == Some(instance) {
            self.resize_hover.reset();
        }
    }

    fn report_window_error(
        &self,
        instance: SurfaceInstance,
        error: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(handler) = self.surface_open_error_handler.clone() {
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = workspace.upgrade()
                    && workspace.read(cx).session_matches(instance)
                    && workspace
                        .read(cx)
                        .surface_windows
                        .get(&instance.surface())
                        .is_none_or(|state| state.instance == instance)
                {
                    handler(instance.surface(), error, cx);
                }
            });
        }
    }

    fn fail_surface_open(
        &mut self,
        instance: SurfaceInstance,
        error: String,
        cx: &mut Context<Self>,
    ) {
        if !self.live_surface_instance(instance) {
            return;
        }
        let kind = self.surface_windows[&instance.surface()].kind;
        self.remove_surface_state(instance, cx);
        if kind == SurfaceKind::Provisional {
            self.cancel_gestures();
        } else {
            let _ = self
                .dockspace
                .recover_surface_to_primary(instance.surface());
        }
        self.report_window_error(instance, error, cx);
        self.sync_and_notify(cx);
    }

    pub(super) fn sync_programmatic_pop_out(
        &mut self,
        surface: SurfaceId,
        origin_display: Option<DisplayId>,
        cx: &mut Context<Self>,
    ) {
        // Sync creates the pending instance now and defers GPUI window creation.
        self.sync_and_notify(cx);
        if let Some(open) = self
            .effect_state(surface)
            .and_then(|state| state.pending.as_mut())
        {
            open.origin_display = origin_display;
        }
    }

    fn effect_state(&mut self, surface: SurfaceId) -> Option<&mut SurfaceWindowState> {
        let instance = self.current_surface_instance(surface)?;
        self.surface_windows.get_mut(&instance.surface())
    }

    fn prepare_surface_open(
        &mut self,
        surface: SurfaceId,
        kind: SurfaceKind,
    ) -> Option<SurfaceInstance> {
        if let Some(state) = self.surface_windows.get(&surface) {
            return (!state.closing && state.kind == kind).then_some(state.instance);
        }
        let instance = self.allocate_surface_instance(surface, kind);
        self.surface_windows.get_mut(&surface)?.pending = Some(PendingSurfaceOpen {
            instance,
            origin_display: None,
            task: None,
        });
        Some(instance)
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    use dockspace::{DockLayout, DockNode, DockPolicy, MAIN_SURFACE, PhysicalRect};
    use gpui::TestAppContext;

    #[gpui_kit::test]
    fn only_a_full_application_releases_the_observation_gate(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>()]));
            let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            workspace.update(cx, |ws, _| {
                ws.host_surface_instance(MAIN_SURFACE).unwrap();
                let slot = ws.surface_windows.get_mut(&MAIN_SURFACE).unwrap();
                let saved =
                    ViewportPlacement::physical(PhysicalRect::new(180., 120., 540., 300.).unwrap());
                let observed =
                    ViewportPlacement::physical(PhysicalRect::new(0., 0., 540., 300.).unwrap());
                slot.request_placement(saved, false);
                let write = slot.placement.pending().unwrap();
                slot.record_application(BoundsApplication::Failed, Some(write), false, None);
                assert_eq!(slot.placement.pending(), Some(write));
                assert_eq!(slot.placement.observe(observed, false), None);
                assert_eq!(slot.placement.applied(), None);

                // ResizeOnly clears the pending write so unrelated effects do not snap back user
                // resizes, while suppressing the immediate unchanged-origin observation until the
                // user actually resizes or moves to another DPI.
                slot.record_application(
                    BoundsApplication::ResizeOnly,
                    Some(write),
                    false,
                    Some(observed),
                );
                assert_eq!(slot.placement.pending(), None);
                assert_eq!(slot.placement.observe(observed, false), None);
                let resized =
                    ViewportPlacement::physical(PhysicalRect::new(0., 0., 720., 460.).unwrap());
                assert_eq!(slot.placement.observe(resized, false), Some(resized));

                slot.request_placement(saved, false);
                let write = slot.placement.pending().unwrap();
                slot.record_application(BoundsApplication::Applied, Some(write), false, None);
                assert_eq!(slot.placement.pending(), None);
                assert_eq!(slot.placement.applied(), Some(write));
                assert_eq!(slot.placement.observe(observed, false), Some(observed));
            });
        });
    }
}
