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
use self::tab_bar::{TabClick, TabClickTarget, TabPress};
use self::viewports::{
    HostedPopOut, PendingPopOutPlacement, ProvisionalViewportState, embedded_window_layer,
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
    TabKey, WorkspaceInstanceId,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionPreference, MotionSettings};
use dockspace_chrome::SolvedTabStrip;
use egui::{Context, Id, LayerId, Rect, Ui, ViewportCommand, ViewportId};
use std::collections::BTreeMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};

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
    bound_core: (WorkspaceInstanceId, u64),
    bound_primary: SurfaceId,
    host_session: u64,
    instance_id: u64,
    id_salt: Option<Id>,
    style_source: StyleSource,
    surface_metrics: BTreeMap<SurfaceId, ResolvedMetrics>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    pop_out_close_behavior: PopOutCloseBehavior,
    primary_close: Option<PrimaryClose>,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference: MotionPreference,
    tab_scroll_offsets: BTreeMap<NodeId, f64>,
    pending_tab_reveals: BTreeMap<(SurfaceId, NodeId), TabKey>,
    revealed_closes: BTreeMap<(SurfaceId, NodeId), (TabKey, u64)>,
    used_tab_suffixes: BTreeMap<(SurfaceId, NodeId), LogicalRect>,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    focused_bare_panes: BTreeMap<SurfaceId, NodeId>,
    tab_press: Option<TabPress>,
    middle_tab_press: Option<TabClickTarget>,
    last_tab_click: Option<TabClick>,
    divider_hovers: BTreeMap<SurfaceId, DividerHover>,
    last_layouts: BTreeMap<SurfaceId, SurfaceLayout>,
    surface_mounts: BTreeMap<SurfaceId, SurfaceMount>,
    elevated_layers: BTreeMap<SurfaceId, Vec<LayerId>>,
    last_tab_strips: BTreeMap<(SurfaceId, NodeId), SolvedTabStrip>,
    initial_pop_out_placements: BTreeMap<SurfaceId, InitialPopOutPlacement>,
    pending_placement_updates: BTreeMap<SurfaceId, PendingPopOutPlacement>,
    pop_out_titles: BTreeMap<SurfaceId, String>,
    hosted_pop_outs: BTreeMap<SurfaceId, HostedPopOut>,
    hosted_provisional: Option<SurfaceId>,
    provisional: Option<ProvisionalViewportState>,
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
            bound_core: (dockspace.instance_id(), dockspace.reset_generation()),
            bound_primary: dockspace.primary_surface(),
            host_session: 0,
            dockspace,
            instance_id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            id_salt: None,
            style_source: StyleSource::FollowVisuals,
            surface_metrics: BTreeMap::new(),
            direction: LayoutDirection::Ltr,
            docking_with_shift: false,
            pop_out_close_behavior: PopOutCloseBehavior::CloseWithMain,
            primary_close: None,
            #[cfg(feature = "motion")]
            motion_settings: MotionSettings::default(),
            #[cfg(feature = "motion")]
            motion_preference: MotionPreference::Full,
            tab_scroll_offsets: BTreeMap::new(),
            pending_tab_reveals: BTreeMap::new(),
            revealed_closes: BTreeMap::new(),
            used_tab_suffixes: BTreeMap::new(),
            focused_nodes: BTreeMap::new(),
            focused_bare_panes: BTreeMap::new(),
            tab_press: None,
            middle_tab_press: None,
            last_tab_click: None,
            divider_hovers: BTreeMap::new(),
            last_layouts: BTreeMap::new(),
            surface_mounts: BTreeMap::new(),
            elevated_layers: BTreeMap::new(),
            last_tab_strips: BTreeMap::new(),
            initial_pop_out_placements: BTreeMap::new(),
            pending_placement_updates: BTreeMap::new(),
            pop_out_titles: BTreeMap::new(),
            hosted_pop_outs: BTreeMap::new(),
            hosted_provisional: None,
            provisional: None,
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
                .is_some_and(|prov| prov.surface == surface)
        {
            return ViewportId::from_hash_of((id, self.id_salt, "provisional", self.host_session));
        }
        match self.id_salt {
            Some(salt) if surface != primary => ViewportId::from_hash_of((id, salt)),
            _ => id,
        }
    }

    fn widget_id(&self, salt: impl Hash + std::fmt::Debug) -> Id {
        Id::unique((
            "dockspace_workspace",
            self.instance_id,
            self.host_session,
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
        self.dockspace = dockspace;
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
        (self.core_is_current() && !matches!(self.gesture, Gesture::Idle))
            || self.dockspace.has_active_gesture()
    }

    /// Configures the cascade when the host confirms closing the primary viewport.
    pub fn set_pop_out_close_behavior(&mut self, behavior: PopOutCloseBehavior) {
        self.pop_out_close_behavior = behavior;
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

    /// Sets the motion accessibility preference (`Full`, `Reduced`, or `Off`).
    #[cfg(feature = "motion")]
    pub fn set_motion_preference(&mut self, preference: MotionPreference) {
        self.motion_preference = preference;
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
            .filter(|_| self.core_is_current())
    }

    /// Returns the most recently solved [`SolvedTabStrip`] for `(surface, tabs_node)`.
    #[must_use]
    pub fn last_tab_strip(&self, surface: SurfaceId, tabs_node: NodeId) -> Option<&SolvedTabStrip> {
        self.last_tab_strips
            .get(&(surface, tabs_node))
            .filter(|_| self.core_is_current())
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
        self.reconcile_core_identity();
        let report = self.dockspace.load_document(document, keys, is_known)?;
        self.drain_core_outputs();
        Ok(report)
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
        let report =
            self.dockspace
                .load_document_with_policy(document, keys, unknown_policy, is_known)?;
        self.drain_core_outputs();
        Ok(report)
    }

    /// Resets the workspace layout atomically.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        self.reconcile_core_identity();
        self.dockspace.reset_layout(layout)?;
        self.drain_core_outputs();
        Ok(())
    }

    fn core_is_current(&self) -> bool {
        self.bound_core
            == (
                self.dockspace.instance_id(),
                self.dockspace.reset_generation(),
            )
    }

    fn reconcile_core_identity(&mut self) {
        if !self.core_is_current() {
            self.rebind_core();
        }
    }

    fn rebind_core(&mut self) {
        self.host_session = self
            .host_session
            .checked_add(1)
            .expect("host session exhausted");
        if self.bound_core.0 != self.dockspace.instance_id() {
            self.drained_events.clear();
        }
        self.bound_core = (
            self.dockspace.instance_id(),
            self.dockspace.reset_generation(),
        );
        self.dockspace.cancel_all_gestures();
        self.gesture = Gesture::Idle;
        self.primary_close = None;
        self.pending_cross_viewport_drop = None;
        self.overflow_menu = None;
        self.last_overflow_menu_rect = None;
        self.context_menu = None;
        self.last_context_menu_rect = None;
        self.surface_metrics.clear();
        self.last_layouts.clear();
        self.last_tab_strips.clear();
        self.tab_scroll_offsets.clear();
        self.pending_tab_reveals.clear();
        self.revealed_closes.clear();
        self.used_tab_suffixes.clear();
        self.focused_nodes.clear();
        self.focused_bare_panes.clear();
        self.pending_focus_items.clear();
        self.pending_activate_surfaces.clear();
        self.render_passes.clear();
        self.render_context = None;
        self.elevated_layers.clear();
        self.native_tear_off_available = false;
        self.tab_press = None;
        self.middle_tab_press = None;
        self.last_tab_click = None;
        self.divider_hovers.clear();
        invalidate_monitor_cache();
        self.reconcile_viewports();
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
        if self.dockspace.surface_kind(surface).is_none() {
            return;
        }
        let viewport = ui.ctx().viewport_id();
        #[cfg(feature = "native-multiview")]
        self.set_native_tear_off_available(handles, ui.ctx());
        if let Some(prov) = self
            .provisional
            .clone()
            .filter(|prov| prov.surface == surface)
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
        let effects = self
            .host_effects
            .as_mut()
            .map_or_else(Vec::new, std::mem::take);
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
        *opacity = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            0.42
        };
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
        self.last_tab_click
            .take_if(|click| click.press.target.surface == surface);
        if let Some(previous) = self.last_layouts.remove(&surface) {
            self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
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
