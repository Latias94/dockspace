//! Central [`EguiDockWorkspace`] controller bridging `dockspace` core, `dockspace_chrome`,
//! `egui` immediate-mode rendering, and optional `dockspace_os` native multiview.

mod close;
mod floating;
mod focus;
mod gestures;
mod menus;
mod paint;
mod render_tree;
mod surface;
mod tab_bar;
mod viewports;

use self::close::PrimaryClose;
use self::gestures::{CrossViewportDrop, DesktopDragSampler, Gesture};
use self::menus::{OverflowMenuState, TabContextMenuState};
use self::render_tree::DividerHover;
use self::surface::{SurfaceMount, ViewportPass};
use self::tab_bar::{TabClickTarget, TabPress};
use self::viewports::{
    HostedPopOut, PopOutPlacement, ProvisionalViewportState, embedded_window_layer,
};
use crate::multiview::{
    InitialPopOutPlacement, PopOutCloseBehavior, invalidate_monitor_cache, surface_viewport_id_for,
};
#[cfg(feature = "native-multiview")]
use crate::multiview::{NativeViewportHandles, NoNativeHandles};
use crate::pane::PaneViewer;
use crate::style::{EguiDockStyle, ResolvedMetrics};
use dockspace::{
    DesktopDragInput, DockEffect, DockError, DockEvent, DockLayout, DockPolicy, Dockspace, ItemId,
    LayoutDirection, LogicalRect, MAIN_SURFACE, NodeId, SurfaceId, SurfaceKind, SurfaceLayout,
    TabKey, WorkspaceInstanceId, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionPreference, MotionSettings};
use dockspace_chrome::{ChromeSurfaceState, SolvedTabStrip};
use dockspace_host::{
    SurfaceUnzoomFallbackPolicy,
    a11y::A11yTree,
    close::CloseCoordinator,
    focus::FocusCommand,
    gesture::GestureCoordinator,
    press::{MiddleClickTrigger, PressContext, PressPolicy, PressTracker, SlopMetric},
    session::{SessionState, ShutdownMode},
};
use egui::{Context, Id, Rect, Ui, ViewportCommand, ViewportId};
use std::collections::BTreeMap;
use std::hash::Hash;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

fn press_tracker<T: Clone + PartialEq>() -> PressTracker<T> {
    PressTracker::new(PressPolicy {
        slop: SlopMetric::Euclidean(5.0),
        middle: MiddleClickTrigger::OnRelease,
        ..PressPolicy::default()
    })
}

type StyleCustomizer = dyn Fn(&egui::Visuals, &mut EguiDockStyle);

enum StyleSource {
    FollowVisuals,
    Fixed(Box<EguiDockStyle>),
    Custom(Box<StyleCustomizer>),
}

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

/// Complete `egui` docking workspace owning a [`Dockspace`] controller, theme-adaptive
/// [`EguiDockStyle`], interactive drag/resize gestures, pending close approvals, and optional
/// multi-viewport OS windows.
pub struct EguiDockWorkspace {
    dockspace: Dockspace,
    session: SessionState,
    bound_workspace: WorkspaceInstanceId,
    bound_primary: SurfaceId,
    instance_id: u64,
    id_salt: Option<Id>,
    style_source: StyleSource,
    surface_metrics: BTreeMap<SurfaceId, ResolvedMetrics>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    pop_out_close_behavior: PopOutCloseBehavior,
    primary_close: Option<PrimaryClose>,
    closes: CloseCoordinator,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference: MotionPreference,
    tab_scroll_offsets: BTreeMap<NodeId, f64>,
    scroll_pruned_at: Option<u64>,
    pending_tab_reveals: BTreeMap<(SurfaceId, NodeId), TabKey>,
    revealed_closes: BTreeMap<(SurfaceId, NodeId), (TabKey, u64)>,
    used_tab_suffixes: BTreeMap<(SurfaceId, NodeId), LogicalRect>,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    focused_bare_panes: BTreeMap<SurfaceId, NodeId>,
    tab_press: PressTracker<TabPress>,
    middle_tab_press: PressTracker<TabClickTarget>,
    divider_hovers: BTreeMap<SurfaceId, DividerHover>,
    last_layouts: BTreeMap<SurfaceId, Rc<SurfaceLayout>>,
    solve_buffers: BTreeMap<SurfaceId, dockspace::SolveBuffers>,
    last_tab_selections: BTreeMap<SurfaceId, BTreeMap<NodeId, TabKey>>,
    surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy,
    surface_unzoom_handler: Option<Rc<dyn Fn(SurfaceId)>>,
    surface_mounts: BTreeMap<SurfaceId, SurfaceMount>,
    elevated_layers: BTreeMap<SurfaceId, floating::ElevatedLayers>,
    stale_elevated_layers: Vec<floating::ElevatedLayers>,
    last_tab_strips: BTreeMap<(SurfaceId, NodeId), SolvedTabStrip>,
    chrome_states: BTreeMap<SurfaceId, ChromeSurfaceState>,
    initial_pop_out_placements: BTreeMap<SurfaceId, InitialPopOutPlacement>,
    placement_sync: BTreeMap<SurfaceId, PopOutPlacement>,
    pop_out_titles: BTreeMap<SurfaceId, String>,
    hosted_pop_outs: BTreeMap<SurfaceId, HostedPopOut>,
    hosted_provisional: Option<(dockspace_host::session::SurfaceInstance, ViewportId)>,
    next_window: u64,
    preview: dockspace_host::windows::PreviewMount,
    provisional: Option<ProvisionalViewportState>,
    drag_buffers: dockspace::SolveBuffers,
    gestures: GestureCoordinator,
    gesture: Gesture,
    pending_cross_viewport_drop: Option<CrossViewportDrop>,
    overflow_menu: Option<OverflowMenuState>,
    last_overflow_menu_rect: Option<(SurfaceId, Rect)>,
    context_menu: Option<TabContextMenuState>,
    last_context_menu_rect: Option<(SurfaceId, Rect)>,
    pending_activate_surfaces: Vec<SurfaceId>,
    pending_focus_items: BTreeMap<SurfaceId, ItemId>,
    host_effects: Option<Vec<DockEffect>>,
    native_tear_off_available: bool,
    render_context: Option<Context>,
    render_passes: BTreeMap<ViewportId, ViewportPass>,
    drained_events: Vec<DockEvent>,
    desktop_drag_sampler: Option<DesktopDragSampler>,
}

impl EguiDockWorkspace {
    /// Creates a new [`EguiDockWorkspace`] initialized with `layout` and `policy`.
    pub fn new(layout: DockLayout, policy: DockPolicy) -> Result<Self, DockError> {
        let mut dockspace = Dockspace::from_layout(layout, policy)?;
        dockspace.emit_open_pop_out_effects();
        Ok(Self {
            session: SessionState::new(&dockspace),
            bound_workspace: dockspace.instance_id(),
            bound_primary: dockspace.primary_surface(),
            dockspace,
            instance_id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            id_salt: None,
            style_source: StyleSource::FollowVisuals,
            surface_metrics: BTreeMap::new(),
            direction: LayoutDirection::Ltr,
            docking_with_shift: false,
            pop_out_close_behavior: PopOutCloseBehavior::CloseWithMain,
            primary_close: None,
            closes: close::coordinator(PopOutCloseBehavior::CloseWithMain),
            #[cfg(feature = "motion")]
            motion_settings: MotionSettings::default(),
            #[cfg(feature = "motion")]
            motion_preference: MotionPreference::Full,
            tab_scroll_offsets: BTreeMap::new(),
            scroll_pruned_at: None,
            pending_tab_reveals: BTreeMap::new(),
            revealed_closes: BTreeMap::new(),
            used_tab_suffixes: BTreeMap::new(),
            focused_nodes: BTreeMap::new(),
            focused_bare_panes: BTreeMap::new(),
            tab_press: press_tracker(),
            middle_tab_press: press_tracker(),
            divider_hovers: BTreeMap::new(),
            last_layouts: BTreeMap::new(),
            solve_buffers: BTreeMap::new(),
            last_tab_selections: BTreeMap::new(),
            surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy::Builtin,
            surface_unzoom_handler: None,
            surface_mounts: BTreeMap::new(),
            elevated_layers: BTreeMap::new(),
            stale_elevated_layers: Vec::new(),
            last_tab_strips: BTreeMap::new(),
            chrome_states: BTreeMap::new(),
            initial_pop_out_placements: BTreeMap::new(),
            placement_sync: BTreeMap::new(),
            pop_out_titles: BTreeMap::new(),
            hosted_pop_outs: BTreeMap::new(),
            hosted_provisional: None,
            next_window: 0,
            preview: dockspace_host::windows::PreviewMount::default(),
            provisional: None,
            drag_buffers: dockspace::SolveBuffers::default(),
            gestures: GestureCoordinator::default(),
            gesture: Gesture::Idle,
            pending_cross_viewport_drop: None,
            overflow_menu: None,
            last_overflow_menu_rect: None,
            context_menu: None,
            last_context_menu_rect: None,
            pending_activate_surfaces: Vec::new(),
            pending_focus_items: BTreeMap::new(),
            host_effects: Some(Vec::new()),
            native_tear_off_available: false,
            render_context: None,
            render_passes: BTreeMap::new(),
            drained_events: Vec::new(),
            desktop_drag_sampler: None,
        })
    }

    /// Adds a salt to widget and child viewport IDs without replacing the unique instance ID.
    #[must_use]
    pub fn with_id_salt(mut self, salt: Id) -> Self {
        self.id_salt = Some(salt);
        self
    }

    /// Configures how this workspace handles headerless zoomed surfaces
    /// (`layout.needs_surface_unzoom_fallback()`).
    #[must_use]
    pub const fn with_surface_unzoom_fallback_policy(
        mut self,
        policy: SurfaceUnzoomFallbackPolicy,
    ) -> Self {
        self.surface_unzoom_fallback_policy = policy;
        self
    }

    /// Returns the active [`SurfaceUnzoomFallbackPolicy`] for headerless zoomed surfaces.
    #[must_use]
    pub const fn surface_unzoom_fallback_policy(&self) -> SurfaceUnzoomFallbackPolicy {
        self.surface_unzoom_fallback_policy
    }

    /// Updates the active [`SurfaceUnzoomFallbackPolicy`] for headerless zoomed surfaces.
    pub fn set_surface_unzoom_fallback_policy(&mut self, policy: SurfaceUnzoomFallbackPolicy) {
        self.surface_unzoom_fallback_policy = policy;
    }

    /// Installs a custom click callback invoked instead of calling `dockspace.unzoom(surface)`
    /// directly when the built-in headerless Restore/Unzoom button is clicked.
    pub fn on_surface_unzoom(&mut self, handler: impl Fn(SurfaceId) + 'static) {
        self.surface_unzoom_handler = Some(Rc::new(handler));
    }

    /// Clears any custom [`Self::on_surface_unzoom`] callback, restoring default unzoom behavior.
    pub fn clear_surface_unzoom_handler(&mut self) {
        self.surface_unzoom_handler = None;
    }

    /// Identifies this workspace instance independently of its logical layout IDs.
    #[must_use]
    pub const fn instance_id(&self) -> u64 {
        self.instance_id
    }

    /// Returns the viewport ID for a workspace-owned surface, or its mounted ID in a custom host.
    #[must_use]
    pub fn viewport_id(&self, surface: SurfaceId) -> ViewportId {
        let primary = self.dockspace.primary_surface();
        // A raw replacement can precede the next mutable host call. Follow the primary
        // mount by role, even when the old primary is now a child (or vice versa).
        let mounted = |sid| {
            self.surface_mounts
                .get(&sid)
                .and_then(|mount| mount.viewport)
        };
        if surface == primary {
            return mounted(self.bound_primary).unwrap_or(ViewportId::ROOT);
        }
        let current = self.core_is_current();
        if let Some(viewport) = mounted(surface)
            && (current || self.surviving_pop_out(surface))
        {
            return viewport;
        }
        let id = surface_viewport_id_for(self.instance_id, surface, primary);
        if current
            && self
                .provisional
                .as_ref()
                .is_some_and(|prov| prov.surface() == surface)
        {
            return ViewportId::from_hash_of((
                id,
                self.id_salt,
                "provisional",
                self.session.session(),
            ));
        }
        match self.id_salt {
            Some(salt) if surface != primary => ViewportId::from_hash_of((id, salt)),
            _ => id,
        }
    }

    fn press_context(&self, surface: SurfaceId) -> PressContext {
        PressContext {
            stamp: dockspace_host::session::SessionStamp {
                session: self.session.session(),
                instance: self.surface_instance(surface),
            },
            popup: None,
        }
    }

    fn widget_id(&self, salt: impl Hash + std::fmt::Debug) -> Id {
        Id::unique((
            "dockspace_workspace",
            self.instance_id,
            self.session.session(),
            self.id_salt,
            salt,
        ))
    }

    /// Borrows the underlying renderer-neutral [`Dockspace`] controller.
    #[must_use]
    pub const fn dockspace(&self) -> &Dockspace {
        &self.dockspace
    }

    /// Mutably borrows the underlying [`Dockspace`] controller.
    pub fn dockspace_mut(&mut self) -> &mut Dockspace {
        self.reconcile_core_identity();
        &mut self.dockspace
    }

    /// Starts a new host session and reconciles mounted windows even for the same controller.
    ///
    /// Returns [`DockError::InvalidLayout`] if the primary surface ID differs.
    pub fn replace_dockspace(&mut self, dockspace: Dockspace) -> Result<(), DockError> {
        if dockspace.primary_surface() != self.dockspace.primary_surface() {
            return Err(DockError::InvalidLayout(
                "primary surface id does not match workspace main surface",
            ));
        }
        // Retire the outgoing batch while its controller is still available.
        self.closes.cancel_primary(&mut self.dockspace);
        self.dockspace = dockspace;
        self.closes.cancel_detached_for(&mut self.dockspace);
        self.drained_events.clear();
        self.rebind_core();
        Ok(())
    }

    /// Installs an explicit custom [`EguiDockStyle`] overriding automatic `egui::Visuals` adaptation.
    pub fn set_style(&mut self, style: EguiDockStyle) {
        self.style_source = StyleSource::Fixed(Box::new(style));
    }

    /// Rebuilds the style from each viewport's host visuals before applying overrides.
    pub fn set_style_customizer(
        &mut self,
        customize: impl Fn(&egui::Visuals, &mut EguiDockStyle) + 'static,
    ) {
        self.style_source = StyleSource::Custom(Box::new(customize));
    }

    /// Clears any explicit style override so the workspace follows `ui.visuals()` automatically.
    pub fn clear_style_override(&mut self) {
        self.style_source = StyleSource::FollowVisuals;
    }

    /// Sets the workspace layout direction (`Ltr` or `Rtl`).
    pub fn set_direction(&mut self, direction: LayoutDirection) {
        self.direction = direction;
    }

    /// Returns the workspace layout direction.
    #[must_use]
    pub const fn direction(&self) -> LayoutDirection {
        self.direction
    }

    /// Configures Shift-key docking polarity (like Dear `ImGui` `io.ConfigDockingWithShift`).
    ///
    /// - `false` (default): dragging docks normally; holding `Shift` keeps the drag floating.
    /// - `true`: dragging floats freely; holding `Shift` enables docking guides and snap.
    pub fn set_docking_with_shift(&mut self, enabled: bool) {
        self.docking_with_shift = enabled;
    }

    /// Returns whether holding `Shift` is required to activate docking during drags.
    #[must_use]
    pub const fn docking_with_shift(&self) -> bool {
        self.docking_with_shift
    }

    /// Returns whether a workspace gesture is armed or in progress, including external drags.
    #[must_use]
    pub fn has_active_gesture(&self) -> bool {
        (self.core_is_current() && matches!(self.gesture, Gesture::Armed(_)))
            || self.gestures.has_active_gesture(&self.dockspace)
    }

    /// Configures the cascade when the host confirms closing the primary viewport.
    pub fn set_pop_out_close_behavior(&mut self, behavior: PopOutCloseBehavior) {
        if self.pop_out_close_behavior != behavior {
            let shutdown = self.closes.shutdown();
            self.closes.cancel_primary(&mut self.dockspace);
            self.primary_close = None;
            self.closes = close::coordinator(behavior);
            if shutdown == ShutdownMode::Accepted {
                self.closes.accept_shutdown(&mut self.dockspace);
            }
            self.pop_out_close_behavior = behavior;
        }
    }

    /// Returns the current pop-out close cascade behavior.
    #[must_use]
    pub const fn pop_out_close_behavior(&self) -> PopOutCloseBehavior {
        self.pop_out_close_behavior
    }

    /// Configures spring/bezier motion settings (`feature = "motion"`).
    #[cfg(feature = "motion")]
    pub fn set_motion_settings(&mut self, settings: MotionSettings) {
        self.motion_settings = settings;
    }

    /// Sets the motion accessibility preference (`Full`, `Reduced`, or `Unknown`).
    #[cfg(feature = "motion")]
    pub fn set_motion_preference(&mut self, preference: MotionPreference) {
        self.motion_preference = preference;
    }

    /// Returns whether layout and overlay motion is enabled for the current
    /// [`MotionSettings`] and [`MotionPreference`].
    #[cfg(feature = "motion")]
    #[must_use]
    pub fn effective_motion_enabled(&self) -> bool {
        self.dockspace
            .effective_motion_enabled(Some(self.motion_settings), self.motion_preference)
    }

    /// Drains all committed [`DockEvent`]s emitted since the last call.
    pub fn drain_events(&mut self) -> Vec<DockEvent> {
        self.drain_core_outputs();
        std::mem::take(&mut self.drained_events)
    }

    /// Returns the most recently solved [`SurfaceLayout`] for `surface`.
    #[must_use]
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        self.last_layouts
            .get(&surface)
            .map(Rc::as_ref)
            .filter(|_| self.core_is_current())
    }

    /// Returns the most recently solved [`SolvedTabStrip`] for `(surface, tabs_node)`.
    #[must_use]
    pub fn last_tab_strip(&self, surface: SurfaceId, tabs_node: NodeId) -> Option<&SolvedTabStrip> {
        self.last_tab_strips
            .get(&(surface, tabs_node))
            .filter(|_| self.core_is_current())
    }

    /// Pins a direct tab member to the leading edge of `tabs`.
    pub fn pin_tab(&mut self, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, true)
    }

    /// Unpins a pinned direct tab member in `tabs`.
    pub fn unpin_tab(&mut self, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, false)
    }

    /// Sets whether `key` is pinned at the leading edge of `tabs`.
    pub fn set_tab_pinned(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        pinned: bool,
    ) -> Result<(), DockError> {
        self.reconcile_core_identity();
        self.dockspace.set_tab_pinned(tabs, key, pinned)?;
        self.drain_core_outputs();
        Ok(())
    }

    /// Returns whether `key` is currently pinned inside `tabs`.
    #[must_use]
    pub fn is_tab_pinned(&self, tabs: NodeId, key: TabKey) -> bool {
        self.dockspace.is_tab_pinned(tabs, key)
    }

    /// Projects the accessibility tree for `surface` into `out`, reusing its arena capacity.
    ///
    /// Returns `false` (leaving `out` empty) if `surface` has not been solved in the current
    /// workspace session.
    pub fn a11y_tree_into(&self, surface: SurfaceId, out: &mut A11yTree) -> bool {
        let Some(layout) = self.last_layout(surface) else {
            out.clear();
            return false;
        };
        out.project_into(&self.dockspace, layout, self.chrome_states.get(&surface));
        true
    }

    /// Returns the currently focused node on `surface`, if any.
    #[must_use]
    pub fn focused_node(&self, surface: SurfaceId) -> Option<NodeId> {
        self.focused_nodes
            .get(&surface)
            .copied()
            .filter(|_| self.core_is_current())
    }

    /// Dispatches a keyboard [`FocusCommand`] against the most recently solved layout of `surface`.
    ///
    /// Returns `true` when the command resolved to an eligible intent and was applied.
    pub fn dispatch_focus_command(
        &mut self,
        surface: SurfaceId,
        command: FocusCommand,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        self.reconcile_core_identity();
        let Some(solved) = self.last_layouts.get(&surface).cloned() else {
            return false;
        };
        let focused = self.focused_nodes.get(&surface).copied();
        let Some(intent) = (dockspace_host::focus::FocusNavigator {
            core: &self.dockspace,
            layout: &solved,
        })
        .resolve(focused, command) else {
            return false;
        };
        self.execute_focus_intent(&solved, intent, viewer, None)
    }

    /// Returns whether the most recently rendered host and platform support native tear-off.
    #[must_use]
    pub fn supports_live_tear_off(&self) -> bool {
        self.core_is_current() && self.native_tear_off_available
    }

    /// Replaces desktop cursor sampling (useful for deterministic headless cross-window tests).
    pub fn set_desktop_drag_sampler(
        &mut self,
        sampler: impl FnMut() -> Option<DesktopDragInput> + 'static,
    ) {
        self.desktop_drag_sampler = Some(Box::new(sampler));
    }

    /// Captures a Schema v4 [`DockDocument`] using external keys (`feature = "serde"`).
    #[cfg(feature = "serde")]
    pub fn save_document(
        &self,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<DockDocument, DockError> {
        self.dockspace.save_document(keys, app_version)
    }

    /// Restores a Schema v4 [`DockDocument`] (`feature = "serde"`).
    #[cfg(feature = "serde")]
    pub fn load_document(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        is_known: impl FnMut(&ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        self.load_document_with_policy(document, keys, UnknownKeyPolicy::KeepVisible, is_known)
    }

    /// Restores a Schema v4 [`DockDocument`] with explicit [`UnknownKeyPolicy`] (`feature = "serde"`).
    #[cfg(feature = "serde")]
    pub fn load_document_with_policy(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        unknown_policy: UnknownKeyPolicy,
        is_known: impl FnMut(&ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        self.reconcile_core_identity();
        self.run_workspace_transition(|dockspace| {
            dockspace.load_document_with_policy(document, keys, unknown_policy, is_known)
        })
    }

    /// Resets the workspace layout atomically.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        self.reconcile_core_identity();
        self.run_workspace_transition(|dockspace| dockspace.reset_layout(layout))
    }

    fn core_is_current(&self) -> bool {
        self.session.is_current(&self.dockspace)
    }

    fn reconcile_core_identity(&mut self) {
        if !self.core_is_current() {
            // A raw swap has already detached the old controller. The coordinator
            // records its requests and vetoes any belonging to the incoming one.
            self.rebind_core();
        }
    }

    fn run_workspace_transition<R, E>(
        &mut self,
        apply: impl FnOnce(&mut Dockspace) -> Result<R, E>,
    ) -> Result<R, E> {
        self.collect_core_events();
        let custom_host = self.host_effects.is_some();
        let delivered: Vec<SurfaceId> = self.hosted_pop_outs.keys().copied().collect();
        let delivered_pop_outs = custom_host.then_some(delivered.as_slice());
        let slots = viewports::existing_window_slots(
            self.hosted_provisional,
            &self.hosted_pop_outs,
            &self.placement_sync,
            custom_host,
        );
        let (result, plan) = self.session.run_workspace_transition(
            &mut self.dockspace,
            &mut self.closes,
            &slots,
            delivered_pop_outs,
            apply,
        )?;
        let outcome = viewports::extract_reconcile_outcome(&mut self.dockspace, &plan);
        drop(plan);
        drop(slots);
        self.finish_rebind(outcome);
        Ok(result)
    }

    fn rebind_core(&mut self) {
        if self.bound_workspace != self.dockspace.instance_id() {
            self.drained_events.clear();
        }
        self.run_workspace_transition(|_| Ok::<(), std::convert::Infallible>(()))
            .unwrap_or_else(|never| match never {});
    }

    fn finish_rebind(&mut self, outcome: viewports::ReconcileOutcome) {
        self.bound_workspace = self.dockspace.instance_id();
        self.collect_core_events();
        self.gestures.cancel_all(&mut self.dockspace);
        self.gesture = Gesture::Idle;
        self.preview.release();
        self.primary_close = None;
        self.pending_cross_viewport_drop = None;
        self.overflow_menu = None;
        self.last_overflow_menu_rect = None;
        self.context_menu = None;
        self.last_context_menu_rect = None;
        self.surface_metrics.clear();
        self.last_layouts.clear();
        self.solve_buffers.clear();
        self.last_tab_selections.clear();
        self.last_tab_strips.clear();
        self.chrome_states.clear();
        self.tab_scroll_offsets.clear();
        self.scroll_pruned_at = None;
        self.pending_tab_reveals.clear();
        self.revealed_closes.clear();
        self.used_tab_suffixes.clear();
        self.focused_nodes.clear();
        self.focused_bare_panes.clear();
        self.pending_focus_items.clear();
        self.pending_activate_surfaces.clear();
        self.render_passes.clear();
        self.render_context = None;
        for layers in std::mem::take(&mut self.elevated_layers).into_values() {
            self.retire_layer_stack(layers);
        }
        self.native_tear_off_available = false;
        self.tab_press.cancel();
        self.middle_tab_press.cancel();
        self.divider_hovers.clear();
        invalidate_monitor_cache();
        self.finish_viewport_reconcile(outcome);
    }

    /// Docks a pop-out OS window surface back into the primary surface's main layout.
    pub fn dock_surface_back(&mut self, surface: SurfaceId) -> Result<(), DockError> {
        self.reconcile_core_identity();
        self.dockspace.dock_back_to_primary(surface)?;
        self.drain_core_outputs();
        Ok(())
    }

    /// Renders the entire docking workspace — primary surface in `ui`, plus any open pop-out OS
    /// viewports via `egui::Context::show_viewport_immediate`.
    pub fn show(&mut self, ui: &mut Ui, viewer: &mut impl PaneViewer) {
        self.show_impl(
            ui,
            viewer,
            #[cfg(feature = "native-multiview")]
            None::<&NoNativeHandles>,
        );
    }

    /// Renders the entire docking workspace with optional `dockspace_os` live OS tear-off and
    /// cross-window Z-order hit-testing backed by `handles` (for `winit` hosts or `eframe`
    /// hosts using `patches/eframe-0.38-viewport-handles.patch`).
    #[cfg(feature = "native-multiview")]
    pub fn show_with_native_handles(
        &mut self,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        handles: &impl NativeViewportHandles,
    ) {
        self.show_impl(ui, viewer, Some(handles));
    }

    fn show_impl(
        &mut self,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let ctx = ui.ctx().clone();
        self.host_effects = None;
        self.drain_core_outputs();
        #[cfg(feature = "native-multiview")]
        self.set_native_tear_off_available(handles.filter(|_| !ctx.embed_viewports()), &ctx);
        // Let a confirmed destination commit before the source paints. This also keeps the
        // source live if the destination is blocked or disappears before it can accept the drop.
        let receiving = self.pending_cross_viewport_drop.as_ref().and_then(|drop| {
            drop.first_target_pass?;
            let index = self
                .pop_out_surfaces()
                .position(|sid| sid == drop.surface)?;
            Some((index, drop.surface))
        });
        if let Some((index, sid)) = receiving {
            self.show_pop_out(
                sid,
                index,
                ui,
                viewer,
                #[cfg(feature = "native-multiview")]
                handles,
            );
        }
        self.render_surface_internal(
            self.dockspace.primary_surface(),
            Some(ctx.viewport_id()),
            ui,
            viewer,
            #[cfg(feature = "native-multiview")]
            handles,
        );
        let pop_outs = self.pop_out_surfaces().collect::<Vec<_>>();
        for (index, sid) in pop_outs.into_iter().enumerate() {
            if receiving.is_none_or(|(_, first)| first != sid) {
                self.show_pop_out(
                    sid,
                    index,
                    ui,
                    viewer,
                    #[cfg(feature = "native-multiview")]
                    handles,
                );
            }
        }

        self.flush_stale_elevated_layers(&ctx);
        self.show_provisional_viewport(
            &ctx,
            viewer,
            #[cfg(feature = "native-multiview")]
            handles,
        );

        for sid in std::mem::take(&mut self.pending_activate_surfaces) {
            let viewport = self.viewport_id(sid);
            if ctx.embed_viewports()
                && self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut)
            {
                ctx.move_to_top(embedded_window_layer(viewport));
            } else {
                ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
            }
        }
    }

    /// Renders a single logical [`SurfaceId`] inside `ui` (useful for custom multi-window `winit`
    /// loops that manage their own window list outside `show_viewport_immediate`).
    pub fn show_surface(&mut self, surface: SurfaceId, ui: &mut Ui, viewer: &mut impl PaneViewer) {
        self.show_custom_surface(
            surface,
            ui,
            viewer,
            #[cfg(feature = "native-multiview")]
            None::<&NoNativeHandles>,
        );
    }

    /// Renders one surface in a custom host, using `ui.ctx().viewport_id()` for native handle lookup.
    ///
    /// The host owns window lifecycle and should consume [`Self::drain_host_effects`] to open,
    /// close, move and focus windows. Use [`Self::request_close`] for user window close requests.
    #[cfg(feature = "native-multiview")]
    pub fn show_surface_with_native_handles(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        handles: &impl NativeViewportHandles,
    ) {
        self.show_custom_surface(surface, ui, viewer, Some(handles));
    }

    fn show_custom_surface(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        self.host_effects.get_or_insert_with(Vec::new);
        self.drain_core_outputs();
        self.flush_stale_elevated_layers(ui.ctx());
        if self.dockspace.surface_kind(surface).is_none() {
            return;
        }
        let viewport = ui.ctx().viewport_id();
        #[cfg(feature = "native-multiview")]
        self.set_native_tear_off_available(handles, ui.ctx());
        if let Some(prov) = self
            .provisional
            .clone()
            .filter(|prov| prov.surface() == surface)
        {
            self.remember_surface_mount(surface, Some(viewport), ui);
            self.render_provisional(&prov, ui, viewer);
        } else {
            self.render_surface_internal(
                surface,
                Some(viewport),
                ui,
                viewer,
                #[cfg(feature = "native-multiview")]
                handles,
            );
        }
    }

    /// Drains native window effects for a custom host using [`Self::show_surface`].
    ///
    /// Consume these in order. Automatic [`Self::show`] handles its own viewport effects instead.
    pub fn drain_host_effects(&mut self) -> Vec<DockEffect> {
        self.drain_core_outputs();
        let mut effects = self
            .host_effects
            .as_mut()
            .map_or_else(Vec::new, std::mem::take);
        if self.closes.retiring_children() {
            effects.retain(|effect| matches!(effect, DockEffect::CloseSurface { .. }));
        }
        self.record_host_effects(&effects);
        effects
    }

    fn resolve_style(&self, surface: SurfaceId, visuals: &egui::Visuals) -> EguiDockStyle {
        let mut style = match &self.style_source {
            StyleSource::Fixed(style) => (**style).clone(),
            StyleSource::FollowVisuals => EguiDockStyle::from_visuals(visuals),
            StyleSource::Custom(customize) => {
                let mut style = EguiDockStyle::from_visuals(visuals);
                customize(visuals, &mut style);
                style
            }
        };
        let opacity = &mut style.theme.tabs.dragging_opacity;
        *opacity = dockspace_chrome::sanitize_bounded_f32(*opacity, 0.42, 0.0, 1.0);
        style.metrics = if (self.dockspace.is_dragging()
            || self.is_external_dragging()
            || self.pending_cross_viewport_drop.is_some())
            && let Some(frozen) = self.surface_metrics.get(&surface)
        {
            frozen.0.clone()
        } else {
            ResolvedMetrics::new(style.metrics).0
        };
        style
    }

    fn metrics_changed(&self, surface: SurfaceId, style: &EguiDockStyle) -> bool {
        !self
            .surface_metrics
            .get(&surface)
            .is_some_and(|prior| prior.0 == style.metrics)
    }

    fn prepare_metrics(&mut self, surface: SurfaceId, style: &EguiDockStyle) {
        if !self.metrics_changed(surface, style) {
            return;
        }
        self.surface_metrics
            .insert(surface, ResolvedMetrics(style.metrics.clone()));
        if self
            .tab_press
            .last_click()
            .is_some_and(|p| p.target.surface == surface)
        {
            self.tab_press.cancel();
        }
        if let Some(previous) = self.last_layouts.remove(&surface) {
            self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
            self.chrome_states.remove(&surface);
            self.pending_tab_reveals
                .retain(|(sid, _), _| *sid != surface);
            self.revealed_closes.retain(|(sid, _), _| *sid != surface);
            for tabs in previous.all_tabs() {
                self.tab_scroll_offsets.remove(&tabs.node);
                if let Some(selected) = tabs.selected {
                    self.pending_tab_reveals
                        .insert((surface, tabs.node), selected);
                }
            }
        }
    }
}

/// Convenience helper returning the primary surface ID ([`MAIN_SURFACE`]).
#[must_use]
pub const fn main_surface() -> SurfaceId {
    MAIN_SURFACE
}

pub(super) fn viewer_allows_zoom(
    core: &Dockspace,
    surface: SurfaceId,
    target: ZoomTarget,
    explicit_key: Option<TabKey>,
    viewer: &impl PaneViewer,
) -> bool {
    match (target, explicit_key) {
        (ZoomTarget::Node(tabs), Some(key)) => {
            core.can_zoom_tab_with(surface, tabs, key, |item| viewer.zoomable(item))
        }
        _ => core.can_zoom_with(surface, target, |item| viewer.zoomable(item)),
    }
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{DockNode, DockRoot, DockSide, DockSurface, EdgeDockSpec, MAIN_ROOT, RootId};

    #[test]
    fn scroll_offsets_follow_model_liveness_across_collapse_hide_and_close() {
        let [editor, drawer, child] = [1, 2, 3].map(|i| ItemId::try_new(i).unwrap());
        let pop = SurfaceId::const_new::<2>();
        let main = DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([editor])),
        )
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([drawer])),
            160.0,
        ));
        let other = DockSurface::new(
            pop,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([child])),
        );
        let mut ws = EguiDockWorkspace::new(
            DockLayout::new([main, other]).unwrap(),
            DockPolicy::default(),
        )
        .unwrap();
        let [a, b, c] =
            [editor, drawer, child].map(|id| ws.dockspace.item_location(id).unwrap().node);
        ws.tab_scroll_offsets = BTreeMap::from([(a, 12.0), (b, 24.0), (c, 36.0)]);
        ws.dockspace.set_item_visibility(editor, false).unwrap();
        ws.dockspace
            .set_edge_dock_open(MAIN_SURFACE, DockSide::Bottom, false)
            .unwrap();
        ws.dockspace.remove_item(child).unwrap();
        ws.drain_core_outputs();
        assert_eq!(
            ws.tab_scroll_offsets,
            BTreeMap::from([(a, 12.0), (b, 24.0)])
        );
        ws.dockspace.remove_item(drawer).unwrap();
        ws.drain_core_outputs();
        assert_eq!(ws.tab_scroll_offsets, BTreeMap::from([(a, 12.0)]));
    }

    #[test]
    fn workspace_transition_error_preserves_session_and_filters_undelivered_pop_outs() {
        let [a, b] = [1, 2].map(|i| ItemId::try_new(i).unwrap());
        let child = SurfaceId::const_new::<2>();
        let with_child = || {
            DockLayout::new([
                DockSurface::new(
                    MAIN_SURFACE,
                    DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a])),
                ),
                DockSurface::new(
                    child,
                    DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([b])),
                ),
            ])
            .unwrap()
        };
        let single_main = || DockLayout::single(DockNode::central_tabs([a]));
        let mut ws = EguiDockWorkspace::new(with_child(), DockPolicy::default()).unwrap();
        let initial_session = ws.session.session();
        ws.begin_external_drag(MAIN_SURFACE, "file").unwrap();

        let mut swapped = with_child();
        swapped.surfaces.swap(0, 1);
        assert!(matches!(
            ws.reset_layout(swapped),
            Err(DockError::InvalidLayout(_))
        ));
        assert_eq!(ws.session.session(), initial_session);
        assert!(ws.has_active_gesture());
        assert!(ws.is_external_dragging());

        // CHILD was never delivered via drain_host_effects, so retiring it must not emit CloseSurface.
        ws.reset_layout(single_main()).unwrap();
        assert_ne!(ws.session.session(), initial_session);
        assert!(!ws.has_active_gesture());
        assert_eq!(ws.drain_host_effects(), []);

        // Once delivered, a subsequent reset removing CHILD must emit CloseSurface.
        ws.reset_layout(with_child()).unwrap();
        assert!(matches!(
            ws.drain_host_effects().as_slice(),
            [DockEffect::OpenSurface { surface, .. }] if *surface == child
        ));
        ws.reset_layout(single_main()).unwrap();
        assert_eq!(
            ws.drain_host_effects(),
            [DockEffect::CloseSurface { surface: child }]
        );
    }

    #[cfg(feature = "motion")]
    #[test]
    fn effective_motion_enabled_tracks_settings_and_preference() {
        let a = ItemId::const_new::<1>();
        let mut ws = EguiDockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([a])),
            DockPolicy::default(),
        )
        .unwrap();
        assert!(ws.effective_motion_enabled());

        ws.set_motion_preference(MotionPreference::Reduced);
        assert!(!ws.effective_motion_enabled());

        ws.set_motion_preference(MotionPreference::Unknown);
        assert!(ws.effective_motion_enabled());

        let mut settings = MotionSettings {
            unknown_prefers_reduced_motion: true,
            ..MotionSettings::default()
        };
        ws.set_motion_settings(settings);
        assert!(!ws.effective_motion_enabled());

        ws.set_motion_preference(MotionPreference::Full);
        assert!(ws.effective_motion_enabled());

        settings.mode = dockspace::MotionMode::Off;
        ws.set_motion_settings(settings);
        assert!(!ws.effective_motion_enabled());
    }
}
