//! Asynchronous window lifecycle for a `DockWorkspace`.

use std::collections::BTreeSet;
use std::rc::Rc;

use dockspace::{
    DockEffect, DragSource, ItemId, PaneSizing, PhysicalRect, SurfaceId, SurfaceKind,
    ViewportPlacement, WorkspaceInstanceId,
};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Context, DisplayId, Entity, EntityId,
    FocusHandle, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Task,
    WeakEntity, Window, WindowId, WindowOptions, div,
};

use super::DockWorkspace;
use crate::multiview_bridge::{
    SurfaceWindowRecord, apply_window_placement, pop_out_window_options,
    provisional_window_options, viewport_placement,
};
use crate::panel::DockPanelHandle;
use crate::view::{DockSurfaceView, ProvisionalDragView};

/// Identity allocated before submitting an asynchronous open to GPUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SurfaceInstanceId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SurfaceInstance {
    pub(crate) surface: SurfaceId,
    // A physical window may survive a reset. Callbacks retain its original binding.
    id: SurfaceInstanceId,
    pub(super) host_session: u64,
    core: WorkspaceInstanceId,
}

impl SurfaceInstance {
    pub(crate) fn menu_id(self, name: &'static str, id: u64) -> gpui::ElementId {
        if self.host_session == 0 {
            (name, id).into()
        } else {
            SharedString::from(format!("{name}:{}:{id}", self.host_session)).into()
        }
    }
}

struct PendingSurfaceOpen {
    instance: SurfaceInstance,
    origin_display: Option<DisplayId>,
    task: Option<Task<()>>,
}

/// Window options apply the revision captured at submission. Later requests update this same
/// entry even when the first frame has already registered the window.
#[derive(Default)]
struct DesiredPlacement {
    placement: Option<ViewportPlacement>,
    cleared_bounds: Option<ViewportPlacement>,
    minimized: bool,
    revision: u64,
    bounds_revision: u64,
    applied_revision: u64,
    #[cfg(feature = "test-support")]
    applied_placement: Option<ViewportPlacement>,
}

impl DesiredPlacement {
    fn request(&mut self, placement: ViewportPlacement, minimized: bool) {
        self.cleared_bounds = None;
        self.revision += 1;
        if self.placement.is_none_or(|current| {
            current.bounds != placement.bounds
                || current.coordinate_space != placement.coordinate_space
                || current.scale_factor.to_bits() != placement.scale_factor.to_bits()
        }) {
            self.bounds_revision = self.revision;
        }
        self.placement = Some(placement);
        self.minimized = minimized;
    }

    fn request_minimized(&mut self, minimized: bool) {
        self.revision += 1;
        self.minimized = minimized;
    }

    fn mark_applied(&mut self, revision: u64, placement: Option<ViewportPlacement>) {
        self.applied_revision = revision;
        #[cfg(feature = "test-support")]
        {
            self.applied_placement = placement;
        }
        #[cfg(not(feature = "test-support"))]
        let _ = placement;
    }

    fn needs_apply(&self) -> bool {
        self.revision != self.applied_revision
    }
}

#[derive(Clone, Copy, PartialEq)]
struct GhostPlacement {
    bounds: PhysicalRect,
    visible: bool,
    passthrough: bool,
}

#[derive(Clone)]
struct GhostWindow {
    desired: GhostPlacement,
    applied: Option<GhostPlacement>,
    source: Option<DragSource>,
    panel: Option<(ItemId, DockPanelHandle)>,
    origin: Option<SurfaceInstance>,
}

pub(super) struct SurfaceWindowState {
    instance: SurfaceInstance,
    kind: SurfaceKind,
    pending: Option<PendingSurfaceOpen>,
    closing: bool,
    placement: DesiredPlacement,
    title: Option<String>,
    title_changed: bool,
    default_title: SharedString,
    activate: bool,
    focus_item: Option<ItemId>,
    ghost: Option<GhostWindow>,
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
    ready: bool,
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
        self.shutting_down = true;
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
                if self.windows.windows.contains_key(&state.instance) {
                    schedule_close(state.instance, cx);
                    continue;
                }
                self.surface_windows.remove(&surface);
            }
            if !self.shutting_down {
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
        state.placement.request_minimized(minimized);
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
            surface,
            id: SurfaceInstanceId(self.next_surface_instance),
            host_session: self.host_session,
            core: self.bound_core.0,
        };
        self.next_surface_instance += 1;
        self.surface_windows.insert(
            surface,
            SurfaceWindowState {
                instance,
                kind,
                pending: None,
                closing: false,
                placement: DesiredPlacement::default(),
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
        instance.host_session == self.host_session
            && instance.core == self.bound_core.0
            && self.core_is_current()
    }

    // Only the mounted view can adopt a new binding, and only for its own physical window.
    pub(crate) fn mounted_instance(&self, previous: SurfaceInstance) -> Option<SurfaceInstance> {
        [previous.surface, self.dockspace.primary_surface()]
            .into_iter()
            .filter_map(|surface| self.current_surface_instance(surface))
            .find(|instance| instance.id == previous.id)
    }

    pub(super) fn rebind_surface_windows(&mut self, cx: &mut Context<Self>) {
        // Rebuild from the final durable snapshot. Queued effects can describe a ghost or
        // an intermediate layout whose IDs have already been recycled.
        let mut requests = self.dockspace.drain_effects();
        requests.retain(|effect| {
            matches!(
                effect,
                DockEffect::FocusItem { .. } | DockEffect::ActivateSurface { .. }
            )
        });
        for (surface, mut state) in std::mem::take(&mut self.surface_windows) {
            let old = state.instance;
            let surface = match state.kind {
                SurfaceKind::Main => self.dockspace.primary_surface(),
                SurfaceKind::PopOut
                    if !state.closing
                        && state.pending.is_none()
                        && self.windows.windows.contains_key(&old)
                        && self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut) =>
                {
                    surface
                }
                _ => {
                    schedule_close(old, cx);
                    continue;
                }
            };
            let instance = SurfaceInstance {
                surface,
                host_session: self.host_session,
                core: self.bound_core.0,
                ..old
            };
            if let Some(record) = self.windows.windows.remove(&old) {
                self.windows.windows.insert(instance, record);
            }
            state.instance = instance;
            state.activate = false;
            state.focus_item = None;
            if state.kind == SurfaceKind::PopOut {
                state.title_changed = true;
                state.placement = DesiredPlacement::default();
                // Apply normal presentation even when the restored placement is absent.
                state.placement.request_minimized(false);
            }
            self.surface_windows.insert(surface, state);
        }
        self.dockspace.emit_open_pop_out_effects();
        let mut effects = self.dockspace.drain_effects();
        effects.extend(requests);
        self.queue_window_effects(effects, cx);
    }

    pub(super) fn resume_pending_focus(&self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        if self.surface_windows[&instance.surface].focus_item.is_some()
            && self.windows.windows[&instance].focus_scope.is_some()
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
        let surface = instance.surface;
        let Some(&item) = self.dockspace.active_items(surface).first() else {
            return;
        };
        let handle = self.surface_window_handle(surface);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |ws, cx| {
                if !ws.live_surface_instance(instance)
                    || handle.is_some_and(|old| ws.surface_window_handle(surface) != Some(old))
                    || ws.surface_windows[&surface].title.is_some()
                    || ws.dockspace.active_items(surface).first() != Some(&item)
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
            .get(&instance.surface)
            .is_some_and(|state| {
                state.instance == instance
                    && !state.closing
                    && self.dockspace.surface_kind(instance.surface) == Some(state.kind)
            })
    }

    pub(crate) fn current_surface_instance(&self, surface: SurfaceId) -> Option<SurfaceInstance> {
        let instance = self.surface_windows.get(&surface)?.instance;
        self.live_surface_instance(instance).then_some(instance)
    }

    pub(crate) fn matches_window(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.live_surface_instance(instance)
            && self.windows.windows.get(&instance).is_some_and(|record| {
                record.handle.window_id() == window.window_handle().window_id()
            })
    }

    pub(super) fn window_record(&self, surface: SurfaceId) -> Option<&SurfaceWindowRecord> {
        self.windows
            .windows
            .get(&self.current_surface_instance(surface)?)
    }

    pub(crate) fn register_from_window(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
    ) -> Option<&mut SurfaceWindowRecord> {
        if !self.live_surface_instance(instance) {
            return None;
        }
        self.windows.register_from_window(instance, window)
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
        let state = &self.surface_windows[&instance.surface];
        if state.kind != SurfaceKind::PopOut
            || state.pending.is_some()
            || state.placement.needs_apply()
        {
            return;
        }
        let previous = self.dockspace.surface_viewport_placement(instance.surface);
        let observed = viewport_placement(window, previous);
        if previous.is_none() && state.placement.cleared_bounds == observed.placement {
            return;
        }
        if let Some(minimized) = observed.minimized {
            self.surface_windows
                .get_mut(&instance.surface)
                .expect("live window state")
                .placement
                .minimized = minimized;
        }
        if let Some(placement) = observed.placement
            && previous != Some(placement)
            && self
                .dockspace
                .record_viewport_placement(instance.surface, placement)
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
        let desired = &mut state.placement;
        if desired.placement == Some(placement) {
            return;
        }
        if state.pending.is_some() || desired.needs_apply() {
            desired.request(placement, desired.minimized);
            let instance = state.instance;
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = workspace.upgrade() {
                    reconcile_window(&workspace, instance, cx);
                }
            });
        } else {
            desired.placement = Some(placement);
        }
    }

    pub(super) fn handle_window_closed(&mut self, window_id: WindowId, cx: &mut Context<Self>) {
        let Some(instance) = self.windows.instance_for_window(window_id) else {
            return;
        };
        self.windows.windows.remove(&instance);
        if !self.core_is_current() {
            self.ensure_bound_core(cx);
            return;
        }
        self.release_live_preview(instance);
        self.forget_tab_context_menu(instance);
        let surface = instance.surface;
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
        self.remove_surface_state(instance);
        if self.active_gesture_surface == Some(instance) {
            self.cancel_gestures();
        }
        match kind {
            SurfaceKind::Main => {
                self.cancel_primary_close();
            }
            SurfaceKind::PopOut
                if !self.shutting_down
                    && (closing
                        || self
                            .window_record(self.dockspace.primary_surface())
                            .is_some()) =>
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

    fn remove_surface_state(&mut self, instance: SurfaceInstance) {
        let surface = instance.surface;
        self.surface_windows.remove(&surface);
        self.last_layouts.remove(&surface);
        self.surface_geometries.remove(&surface);
        self.measured_tab_bars.remove(&surface);
        self.focused_nodes.remove(&surface);
        if self
            .resize_hover
            .as_ref()
            .is_some_and(|hover| hover.instance == instance)
        {
            self.resize_hover = None;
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
                        .get(&instance.surface)
                        .is_none_or(|state| state.instance == instance)
                {
                    handler(instance.surface, error, cx);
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
        let kind = self.surface_windows[&instance.surface].kind;
        self.remove_surface_state(instance);
        schedule_close(instance, cx);
        if kind == SurfaceKind::Provisional {
            self.cancel_gestures();
        } else {
            let _ = self.dockspace.recover_surface_to_primary(instance.surface);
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

    pub(super) fn queue_window_effects(
        &mut self,
        effects: Vec<DockEffect>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = BTreeSet::new();
        for effect in effects {
            let instance = match effect {
                DockEffect::CloseSurface { surface } => {
                    if let Some(state) = self.surface_windows.get(&surface)
                        && state.kind != SurfaceKind::Main
                    {
                        let instance = state.instance;
                        self.remove_surface_state(instance);
                        schedule_close(instance, cx);
                    }
                    continue;
                }
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    if self.shutting_down
                        || self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut)
                    {
                        continue;
                    }
                    let Some(instance) = self.prepare_surface_open(surface, SurfaceKind::PopOut)
                    else {
                        continue;
                    };
                    if title.is_none() {
                        self.defer_pop_out_title(instance, cx);
                    }
                    let state = self
                        .surface_windows
                        .get_mut(&surface)
                        .expect("prepared window");
                    if let Some(placement) = placement {
                        state.placement.request(placement, false);
                    }
                    state.title_changed |= state.title != title;
                    state.title = title;
                    instance
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    if self.shutting_down
                        || self.dockspace.surface_kind(surface) != Some(SurfaceKind::Provisional)
                    {
                        continue;
                    }
                    let Some(instance) =
                        self.prepare_surface_open(surface, SurfaceKind::Provisional)
                    else {
                        continue;
                    };
                    let source = self.dockspace.active_drag_source();
                    let panel = source.and_then(|source| self.single_drag_panel(source));
                    let state = self
                        .surface_windows
                        .get_mut(&surface)
                        .expect("prepared window");
                    state.title = title.or_else(|| Some(self.active_drag_title.to_string()));
                    state.ghost = Some(GhostWindow {
                        desired: GhostPlacement {
                            bounds,
                            visible: true,
                            passthrough: false,
                        },
                        applied: None,
                        source,
                        panel,
                        origin: self.active_gesture_surface,
                    });
                    instance
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.bounds = bounds;
                    } else {
                        state
                            .placement
                            .request(desktop_viewport_placement(bounds), false);
                    }
                    state.instance
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.placement.request(placement, false);
                    state.instance
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.title = title;
                    state.title_changed = true;
                    state.instance
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.visible = visible;
                    }
                    state.instance
                }
                DockEffect::SetSurfacePassthrough {
                    surface,
                    passthrough,
                } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.passthrough = passthrough;
                    }
                    state.instance
                }
                DockEffect::ActivateSurface { surface } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.activate = true;
                    state.instance
                }
                DockEffect::FocusItem { surface, item } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.focus_item = Some(item);
                    state.instance
                }
            };
            changed.insert(instance);
        }
        if !changed.is_empty() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = weak.upgrade() {
                    for instance in changed {
                        reconcile_window(&workspace, instance, cx);
                    }
                }
            });
        }
    }

    fn effect_state(&mut self, surface: SurfaceId) -> Option<&mut SurfaceWindowState> {
        let instance = self.current_surface_instance(surface)?;
        self.surface_windows.get_mut(&instance.surface)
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

    fn single_drag_panel(&self, source: DragSource) -> Option<(ItemId, DockPanelHandle)> {
        match self.dockspace.items_in_drag_source(source).ok()?.as_slice() {
            [item] => Some((*item, self.panel(*item)?)),
            _ => None,
        }
    }

    #[cfg(any(feature = "test-support", feature = "native-multiview"))]
    pub(super) fn ghost_window_state(&self) -> Option<(AnyWindowHandle, bool, bool)> {
        self.surface_windows.values().find_map(|state| {
            let config = state.ghost.as_ref()?.applied?;
            let record = self.window_record(state.instance.surface)?;
            Some((record.handle, config.visible, config.passthrough))
        })
    }

    #[cfg(feature = "test-support")]
    pub(super) fn applied_placement(&self, surface: SurfaceId) -> Option<ViewportPlacement> {
        self.surface_windows
            .get(&self.current_surface_instance(surface)?.surface)?
            .placement
            .applied_placement
    }

    pub(crate) fn ghost_is_visible(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.matches_window(instance, window)
            && self.surface_windows[&instance.surface]
                .ghost
                .as_ref()
                .and_then(|ghost| ghost.applied)
                .is_some_and(|config| config.visible && config.passthrough)
    }

    pub(crate) fn live_preview_ready(&self, ghost: SurfaceInstance, panel: EntityId) -> bool {
        self.live_preview_mount
            .as_ref()
            .is_some_and(|mount| mount.ghost == ghost && mount.entity == panel && mount.ready)
    }

    pub(crate) fn live_preview_entity(&self) -> Option<EntityId> {
        self.live_preview_mount.as_ref().map(|mount| mount.entity)
    }

    pub(crate) fn release_live_preview(&mut self, instance: SurfaceInstance) -> bool {
        if self
            .live_preview_mount
            .as_ref()
            .is_some_and(|mount| mount.ghost == instance)
        {
            self.live_preview_mount = None;
            return true;
        }
        false
    }

    pub(crate) fn request_live_preview(
        workspace: &Entity<Self>,
        instance: SurfaceInstance,
        item: ItemId,
        panel: &DockPanelHandle,
        cx: &mut App,
    ) {
        let Some((origin, ghost)) = workspace.update(cx, |ws, cx| {
            let (origin, ghost) = ws.preview_windows(instance, item, panel.view().entity_id())?;
            if ws.live_preview_mount.is_some() {
                return None;
            }
            ws.live_preview_mount = Some(LivePreviewMount {
                ghost: instance,
                entity: panel.view().entity_id(),
                item,
                title: panel.title_text(cx),
                sizing: panel.sizing(cx),
                closable: panel.closable(cx),
                zoomable: panel.zoomable(cx),
                dirty: panel.is_dirty(cx),
                ready: false,
            });
            Some((origin, ghost))
        }) else {
            return;
        };
        // Rebuild the source frame with a placeholder before the ghost mounts the entity.
        let source_detached = draw_window(origin, cx);
        workspace.update(cx, |ws, cx| {
            if source_detached && ws.live_surface_instance(instance) {
                if let Some(mount) = &mut ws.live_preview_mount
                    && mount.ghost == instance
                {
                    mount.ready = true;
                }
            } else if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
        let _ = ghost.update(cx, |_, window, _| window.refresh());
    }

    pub(crate) fn restore_custom_preview_source(
        workspace: &Entity<Self>,
        instance: SurfaceInstance,
        item: ItemId,
        panel: EntityId,
        cx: &mut App,
    ) {
        let Some((origin, _)) = workspace.read(cx).preview_windows(instance, item, panel) else {
            return;
        };
        workspace.update(cx, |ws, cx| {
            if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
        if cx.with_window(panel, |window, _| window.window_handle().window_id())
            != Some(origin.window_id())
        {
            draw_window(origin, cx);
        }
    }

    fn preview_windows(
        &self,
        instance: SurfaceInstance,
        item: ItemId,
        panel: EntityId,
    ) -> Option<(AnyWindowHandle, AnyWindowHandle)> {
        if !self.live_surface_instance(instance) {
            return None;
        }
        let ghost = self
            .surface_windows
            .get(&instance.surface)?
            .ghost
            .as_ref()?;
        let origin = ghost.origin?;
        if self.active_gesture_surface != Some(origin)
            || self.dockspace.active_drag_source() != ghost.source
            || self.dockspace.item_location(item)?.surface != origin.surface
            || self.panels.get(&item)?.view().entity_id() != panel
            || !ghost
                .applied
                .is_some_and(|config| config.visible && config.passthrough)
        {
            return None;
        }
        Some((
            self.windows.windows.get(&origin)?.handle,
            self.windows.windows.get(&instance)?.handle,
        ))
    }
}

fn desktop_viewport_placement(bounds: PhysicalRect) -> ViewportPlacement {
    let mut placement = ViewportPlacement::physical(bounds);
    if cfg!(target_os = "macos") {
        placement.coordinate_space = dockspace::ViewportCoordinateSpace::Logical;
    }
    placement
}

fn schedule_close(instance: SurfaceInstance, cx: &mut Context<DockWorkspace>) {
    let weak = cx.weak_entity();
    cx.defer(move |cx| {
        let Some(workspace) = weak.upgrade() else {
            return;
        };
        let ws = workspace.read(cx);
        // Retired bindings still own their exact handle until the platform reports closure.
        // A surviving window was rekeyed, so an old close cannot reach its new binding.
        if ws
            .surface_windows
            .get(&instance.surface)
            .is_some_and(|state| {
                state.instance == instance && (!state.closing || !ws.session_matches(instance))
            })
        {
            return;
        }
        let handle = ws
            .windows
            .windows
            .get(&instance)
            .map(|record| record.handle);
        if let Some(handle) = handle {
            close_window(handle, cx);
        }
    });
}

fn close_window(handle: AnyWindowHandle, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| window.remove_window());
}

fn draw_window(handle: AnyWindowHandle, cx: &mut App) -> bool {
    handle
        .update(cx, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .is_ok()
}

fn start_open(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    origin_display: Option<DisplayId>,
    cx: &mut App,
) {
    let (placement, initial_revision, initial_minimized, title, ghost, customizer) = workspace
        .update(cx, |ws, _| {
            let state = ws
                .surface_windows
                .get_mut(&instance.surface)
                .expect("live window state");
            state.title_changed = false;
            (
                state.placement.placement,
                state.placement.revision,
                state.placement.minimized,
                state.title.clone(),
                state.ghost.clone(),
                ws.pop_out_window_customizer.clone(),
            )
        });
    let mut options = if let Some(ghost) = &ghost {
        provisional_window_options(ghost.desired.bounds, cx)
    } else {
        pop_out_window_options(placement, origin_display, title.as_deref(), cx)
    };
    if ghost.is_none()
        && let Some(customize) = &customizer.options
        && let Err(error) = customize(instance.surface, &mut options, cx)
    {
        workspace.update(cx, |ws, cx| ws.fail_surface_open(instance, error, cx));
        return;
    }
    if !workspace.read(cx).live_surface_instance(instance) {
        return;
    }
    let default_title = options
        .titlebar
        .as_ref()
        .and_then(|t| t.title.clone())
        .filter(|customized| Some(customized.as_ref()) != title.as_deref())
        .unwrap_or_default();
    let weak = workspace.downgrade();
    let for_view = weak.clone();
    let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
        let content =
            build_window_content(&for_view, instance, ghost, title, customizer, window, cx);
        cx.new(|_| WindowContent(content))
    });
    let task = cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(|cx| {
            let Some(workspace) = weak.upgrade() else {
                if let Ok((handle, _)) = result {
                    close_window(handle, cx);
                }
                return;
            };
            match result {
                Ok((handle, _)) => {
                    let opened = workspace.update(cx, |ws, _| {
                        if !ws.live_surface_instance(instance)
                            || ws.windows.windows.get(&instance).is_none_or(|record| {
                                record.handle.window_id() != handle.window_id()
                            })
                        {
                            return false;
                        }
                        let state = ws
                            .surface_windows
                            .get_mut(&instance.surface)
                            .expect("live window state");
                        if state
                            .pending
                            .as_ref()
                            .is_none_or(|open| open.instance != instance)
                        {
                            return false;
                        }
                        state.pending = None;
                        state.default_title = default_title;
                        if !initial_minimized {
                            state.placement.mark_applied(initial_revision, placement);
                        }
                        true
                    });
                    if opened {
                        reconcile_window(&workspace, instance, cx);
                        schedule_geometry_sync(&workspace, instance, handle, cx);
                    } else {
                        close_window(handle, cx);
                    }
                }
                Err(error) => workspace.update(cx, |ws, cx| {
                    ws.fail_surface_open(instance, error.to_string(), cx);
                }),
            }
        });
    });
    workspace.update(cx, |ws, _| {
        if let Some(pending) = ws
            .surface_windows
            .get_mut(&instance.surface)
            .and_then(|state| state.pending.as_mut())
            && pending.instance == instance
        {
            pending.task = Some(task);
        }
    });
}

fn build_window_content(
    weak: &WeakEntity<DockWorkspace>,
    instance: SurfaceInstance,
    ghost: Option<GhostWindow>,
    title: Option<String>,
    customizer: PopOutWindowCustomizer,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyView> {
    let registered = weak.update(cx, |ws, _| {
        ws.register_from_window(instance, window).is_some()
    });
    if !registered.unwrap_or(false) {
        window.defer(cx, |window, _| window.remove_window());
        return None;
    }
    let workspace = weak.upgrade()?;
    if let Some(ghost) = ghost {
        return Some(
            cx.new(|cx| {
                ProvisionalDragView::new(
                    workspace,
                    instance,
                    title.unwrap_or_default().into(),
                    ghost.source,
                    ghost.panel,
                    cx,
                )
            })
            .into(),
        );
    }
    let view: AnyView = cx
        .new(|cx| DockSurfaceView::new_for_instance(workspace, instance, cx))
        .into();
    let view = match customizer.wrap {
        Some(wrap) => wrap(instance.surface, view, window, cx),
        None => view,
    };
    install_pop_out_close(weak.clone(), instance, window, cx);
    Some(view)
}

fn install_pop_out_close(
    weak: WeakEntity<DockWorkspace>,
    instance: SurfaceInstance,
    window: &Window,
    cx: &App,
) {
    window.on_window_should_close(cx, move |window, cx| {
        weak.update(cx, |ws, cx| {
            ws.ensure_bound_core(cx);
            ws.matches_window(instance, window)
                && ws.request_close_surface(instance.surface, window, cx)
        })
        .unwrap_or(true)
    });
}

fn reconcile_window(workspace: &Entity<DockWorkspace>, instance: SurfaceInstance, cx: &mut App) {
    if !workspace.read(cx).live_surface_instance(instance) {
        return;
    }
    let state = &workspace.read(cx).surface_windows[&instance.surface];
    if let Some(open) = &state.pending {
        if open.task.is_none() {
            start_open(workspace, instance, open.origin_display, cx);
        }
        return;
    }
    let Some(handle) = workspace
        .read(cx)
        .window_record(instance.surface)
        .map(|record| record.handle)
    else {
        return;
    };
    if let Some(ghost) = &state.ghost {
        let (desired, applied) = (ghost.desired, ghost.applied);
        if applied != Some(desired) {
            reconcile_ghost(workspace, instance, handle, desired, applied, cx);
        }
        return;
    }
    let (placement, title, activate, focus) = workspace.update(cx, |ws, _| {
        let state = ws
            .surface_windows
            .get_mut(&instance.surface)
            .expect("live window state");
        let placement = state.placement.needs_apply().then_some({
            (
                state.placement.revision,
                state.placement.placement,
                state.placement.minimized,
                state.placement.bounds_revision > state.placement.applied_revision,
            )
        });
        let title = std::mem::take(&mut state.title_changed).then(|| {
            state
                .title
                .clone()
                .map_or_else(|| state.default_title.clone(), SharedString::from)
        });
        (
            placement,
            title,
            std::mem::take(&mut state.activate),
            if ws.windows.windows[&instance].focus_scope.is_some() {
                state.focus_item.take()
            } else {
                None
            },
        )
    });
    if placement.is_none() && title.is_none() && !activate && focus.is_none() {
        return;
    }
    let mut cleared_bounds = None;
    if handle
        .update(cx, |_, window, cx| {
            if let Some((_, placement, minimized, update_bounds)) = placement {
                apply_window_placement(window, placement, minimized, update_bounds, cx);
                if placement.is_none() {
                    cleared_bounds = viewport_placement(window, None).placement;
                }
            }
            if let Some(title) = title {
                window.set_window_title(&title);
            }
            if activate {
                window.activate_window();
            }
            if let Some(item) = focus {
                focus_item(workspace, instance, item, window, cx);
            }
        })
        .is_ok()
        && let Some((revision, placement, _, _)) = placement
    {
        workspace.update(cx, |ws, _| {
            if ws.live_surface_instance(instance) {
                let desired = &mut ws
                    .surface_windows
                    .get_mut(&instance.surface)
                    .expect("live window state")
                    .placement;
                desired.cleared_bounds = cleared_bounds;
                desired.mark_applied(revision, placement);
            }
        });
        schedule_geometry_sync(workspace, instance, handle, cx);
    }
}

fn reconcile_ghost(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    handle: AnyWindowHandle,
    desired: GhostPlacement,
    applied: Option<GhostPlacement>,
    cx: &mut App,
) {
    #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
    let simulated =
        cx.background_executor().is_test() && workspace.read(cx).desktop_drag_sampler.is_some();
    #[cfg(not(any(test, feature = "test-support", feature = "native-multiview")))]
    let simulated = false;
    let success = handle
        .update(cx, |_, window, _| {
            #[cfg(feature = "native-multiview")]
            let native = || {
                crate::multiview_bridge::apply_provisional_window(
                    window,
                    desired.bounds,
                    desired.visible,
                    desired.passthrough,
                    applied.map(|p| (p.bounds, p.visible, p.passthrough)),
                )
            };
            #[cfg(not(feature = "native-multiview"))]
            let native = || {
                let _ = (window, applied);
                false
            };
            simulated || native()
        })
        .unwrap_or(false);
    if !success {
        workspace.update(cx, |ws, cx| {
            ws.fail_surface_open(
                instance,
                "could not configure the tear-off preview window".into(),
                cx,
            );
        });
        return;
    }
    workspace.update(cx, |ws, cx| {
        if ws.live_surface_instance(instance)
            && let Some(ghost) = ws
                .surface_windows
                .get_mut(&instance.surface)
                .and_then(|state| state.ghost.as_mut())
        {
            ghost.applied = Some(desired);
            cx.notify();
        }
    });
    schedule_geometry_sync(workspace, instance, handle, cx);
    if (!desired.visible || !desired.passthrough)
        && workspace
            .read(cx)
            .live_preview_mount
            .as_ref()
            .is_some_and(|mount| mount.ghost == instance)
        && draw_window(handle, cx)
    {
        workspace.update(cx, |ws, cx| {
            if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
    }
}

fn schedule_geometry_sync(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    handle: AnyWindowHandle,
    cx: &mut App,
) {
    let weak = workspace.downgrade();
    // Native moves and state changes can notify synchronously, while GPUI cannot reborrow the
    // window or App. Re-read platform geometry on a separate foreground turn to deliver those
    // callbacks. This also runs after the resize posted by the non-native GPUI fallback.
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            if workspace.read(cx).live_surface_instance(instance) {
                let _ = handle.update(cx, |_, window, cx| {
                    if workspace.read(cx).matches_window(instance, window) {
                        if workspace.read(cx).dockspace.surface_kind(instance.surface)
                            == Some(SurfaceKind::PopOut)
                        {
                            install_pop_out_close(workspace.downgrade(), instance, window, cx);
                        }
                        window.bounds_changed(cx);
                        workspace.update(cx, |ws, cx| {
                            ws.observe_window_placement(instance, window, cx);
                        });
                    }
                });
            }
        });
    })
    .detach();
}

fn focus_item(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    item: ItemId,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(focus) = focus_target(workspace, instance, item, window, cx) else {
        return;
    };
    window.activate_window();
    window.focus(&focus, cx);
    if !focus.is_focused(window) {
        let weak = workspace.downgrade();
        window.defer(cx, move |window, cx| {
            if window.focused(cx).is_none()
                && let Some(workspace) = weak.upgrade()
                && let Some(focus) = focus_target(&workspace, instance, item, window, cx)
            {
                window.focus(&focus, cx);
            }
        });
    }
}

fn focus_target(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    item: ItemId,
    window: &Window,
    cx: &App,
) -> Option<FocusHandle> {
    let ws = workspace.read(cx);
    let location = ws
        .dockspace
        .item_location(item)
        .filter(|location| location.surface == instance.surface && location.active)?;
    if !ws.matches_window(instance, window)
        || ws.detached_panel(item).is_some()
        || ws
            .last_layouts
            .get(&instance.surface)
            .is_some_and(|layout| {
                !crate::workspace::focus::item_is_visible_in_layout(layout, item, location.node)
            })
        || window.has_active_prompt()
    {
        return None;
    }
    let record = ws.windows.windows.get(&instance)?;
    let target = ws
        .panels
        .get(&item)
        .and_then(|panel| panel.focus_handle(cx))
        .or_else(|| record.focus_scope.clone())?;
    let focus_belongs_to_workspace = |focused: &FocusHandle| {
        record.focus_scope.as_ref().is_some_and(|scope| {
            scope.contains(focused, window)
                || (!focused.is_rendered(window)
                    && (window
                        .focus_lost_restore_target(cx)
                        .as_ref()
                        .is_some_and(|restore| scope.contains(restore, window))
                        || ws
                            .panels
                            .values()
                            .filter_map(|panel| panel.focus_handle(cx))
                            .any(|handle| handle == *focused)))
        })
    };
    let focus_is_outside = window
        .focused(cx)
        .is_some_and(|focused| focused != target && !focus_belongs_to_workspace(&focused));
    (!focus_is_outside).then_some(target)
}
