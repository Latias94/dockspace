//! Central [`EguiDockWorkspace`] controller bridging `dockspace` core, `dockspace_chrome`,
//! `egui` immediate-mode rendering, and optional `dockspace_os` native multiview.

use std::collections::BTreeMap;
use std::time::Duration;

use dockspace::{
    Axis, ChromeInsets, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseResolution,
    CloseScope, CloseToken, ContainerChromeKind, ContainerChromeQuery, DesktopDragInput,
    DockEffect, DockError, DockEvent, DockLayout, DockPolicy, DockSide, Dockspace, DragModifiers,
    DragSource, DragUpdate, DropGuideButton, DropZone, ExternalDropTarget, FloatingChromeQuery,
    FloatingId, GuideClusterScope, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics,
    LogicalPoint, LogicalRect, MAIN_SURFACE, NodeId, PaneSizing, PhysicalRect, ResizeEdge,
    SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs,
    SolvedTree, SplitterAdjustment, SurfaceId, SurfaceKind, SurfaceLayout, TabDropSlot, TabKey,
    ViewportPlacement, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionPreference, MotionSettings};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripHit};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Id, Key, LayerId, Layout, Order,
    Painter, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
    ViewportCommand, ViewportId,
};

#[cfg(feature = "native-multiview")]
use crate::multiview::{
    NativePlacementResult, NativeViewportHandles, NoNativeHandles, TrackedSurfaceRect,
    configure_provisional_native, move_window_native, native_viewport_placement,
    sample_desktop_drag, set_window_visible_native,
};
use crate::multiview::{
    PopOutCloseBehavior, invalidate_monitor_cache, placement_to_egui_rect,
    pop_out_viewport_builder, provisional_viewport_builder, surface_viewport_id,
    viewport_placement_from_egui,
};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;

const DRAG_THRESHOLD_PT: f32 = 5.0;
const ACTION_BUTTON_WIDTH: f64 = 20.0;

#[derive(Clone, Debug)]
struct PendingDrag {
    surface: SurfaceId,
    source: DragSource,
    start_pos: Pos2,
    title: String,
}

#[derive(Clone, Debug)]
struct OverflowMenuState {
    surface: SurfaceId,
    tabs_node: NodeId,
    anchor: LogicalRect,
    scroll_offset: f64,
    just_opened: bool,
}

#[derive(Clone, Debug)]
struct TabContextMenuState {
    surface: SurfaceId,
    tabs_node: NodeId,
    key: TabKey,
    pos: Pos2,
}

#[derive(Clone, Debug)]
struct ProvisionalViewportState {
    surface: SurfaceId,
    bounds: PhysicalRect,
    title: String,
    preview_item: Option<ItemId>,
    visible: bool,
    passthrough: bool,
    #[cfg(feature = "native-multiview")]
    native_configured: bool,
}

type DesktopDragSampler = Box<dyn FnMut() -> Option<DesktopDragInput>>;

struct ViewerMetrics<'a, V: PaneViewer> {
    viewer: &'a V,
    style: &'a EguiDockStyle,
}

impl<V: PaneViewer> LayoutMetrics for ViewerMetrics<'_, V> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.viewer.sizing(item)
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, _config: &LayoutConfig) -> ChromeInsets {
        let header_height = if matches!(query.kind, ContainerChromeKind::TabsWithBar) {
            f64::from(self.style.tab_bar_height)
        } else {
            0.0
        };
        let b = f64::from(self.style.border_width);
        ChromeInsets {
            header_height,
            top: b,
            bottom: b,
            left: b,
            right: b,
        }
    }

    fn floating_title_height(
        &self,
        _query: FloatingChromeQuery<'_>,
        _config: &LayoutConfig,
    ) -> f64 {
        f64::from(self.style.floating_title_height)
    }
}

/// Complete `egui` docking workspace owning a [`Dockspace`] controller, theme-adaptive
/// [`EguiDockStyle`], interactive drag/resize gestures, pending close approvals, and optional
/// multi-viewport OS windows.
pub struct EguiDockWorkspace {
    dockspace: Dockspace,
    style_override: Option<EguiDockStyle>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    pop_out_close_behavior: PopOutCloseBehavior,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference: MotionPreference,
    tab_scroll_offsets: BTreeMap<NodeId, f64>,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    last_layouts: BTreeMap<SurfaceId, SurfaceLayout>,
    surface_rects: BTreeMap<SurfaceId, Rect>,
    surface_ppp: BTreeMap<SurfaceId, f32>,
    surface_focused: BTreeMap<SurfaceId, bool>,
    last_tab_strips: BTreeMap<(SurfaceId, NodeId), SolvedTabStrip>,
    last_viewport_placements: BTreeMap<SurfaceId, ViewportPlacement>,
    pending_placement_updates: BTreeMap<SurfaceId, ViewportPlacement>,
    pop_out_titles: BTreeMap<SurfaceId, String>,
    provisional: Option<ProvisionalViewportState>,
    pending_drag: Option<PendingDrag>,
    active_gesture_surface: Option<SurfaceId>,
    active_floating_move: Option<(SurfaceId, FloatingId)>,
    active_resize_cursor: Option<CursorIcon>,
    active_drag_title: String,
    active_drag_modifiers: DragModifiers,
    drag_pointer: Option<(SurfaceId, Pos2)>,
    overflow_menu: Option<OverflowMenuState>,
    last_overflow_menu_rect: Option<(SurfaceId, Rect)>,
    context_menu: Option<TabContextMenuState>,
    last_context_menu_rect: Option<(SurfaceId, Rect)>,
    pending_activate_surfaces: Vec<SurfaceId>,
    external_drag_surface: Option<SurfaceId>,
    external_drag_title: String,
    last_external_target: Option<ExternalDropTarget>,
    pending_close_plans: Vec<ClosePlan>,
    drained_events: Vec<DockEvent>,
    desktop_drag_sampler: Option<DesktopDragSampler>,
}

impl EguiDockWorkspace {
    /// Creates a new [`EguiDockWorkspace`] initialized with `layout` and `policy`.
    pub fn new(layout: DockLayout, policy: DockPolicy) -> Result<Self, DockError> {
        let mut dockspace = Dockspace::from_layout(layout, policy)?;
        let mut pop_out_titles = BTreeMap::new();
        for sid in dockspace.surfaces() {
            if dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                pop_out_titles.insert(sid, format!("Window {}", sid.get()));
            }
        }
        dockspace.emit_open_pop_out_effects();
        let _ = dockspace.drain_effects();
        Ok(Self {
            dockspace,
            style_override: None,
            direction: LayoutDirection::Ltr,
            docking_with_shift: false,
            pop_out_close_behavior: PopOutCloseBehavior::CloseWithMain,
            #[cfg(feature = "motion")]
            motion_settings: MotionSettings::default(),
            #[cfg(feature = "motion")]
            motion_preference: MotionPreference::Full,
            tab_scroll_offsets: BTreeMap::new(),
            focused_nodes: BTreeMap::new(),
            last_layouts: BTreeMap::new(),
            surface_rects: BTreeMap::new(),
            surface_ppp: BTreeMap::new(),
            surface_focused: BTreeMap::new(),
            last_tab_strips: BTreeMap::new(),
            last_viewport_placements: BTreeMap::new(),
            pending_placement_updates: BTreeMap::new(),
            pop_out_titles,
            provisional: None,
            pending_drag: None,
            active_gesture_surface: None,
            active_floating_move: None,
            active_resize_cursor: None,
            active_drag_title: String::new(),
            active_drag_modifiers: DragModifiers::default(),
            drag_pointer: None,
            overflow_menu: None,
            last_overflow_menu_rect: None,
            context_menu: None,
            last_context_menu_rect: None,
            pending_activate_surfaces: Vec::new(),
            external_drag_surface: None,
            external_drag_title: String::new(),
            last_external_target: None,
            pending_close_plans: Vec::new(),
            drained_events: Vec::new(),
            desktop_drag_sampler: None,
        })
    }

    /// Borrows the underlying renderer-neutral [`Dockspace`] controller.
    #[must_use]
    pub const fn dockspace(&self) -> &Dockspace {
        &self.dockspace
    }

    /// Mutably borrows the underlying [`Dockspace`] controller.
    pub fn dockspace_mut(&mut self) -> &mut Dockspace {
        &mut self.dockspace
    }

    /// Installs an explicit custom [`EguiDockStyle`] overriding automatic `egui::Visuals` adaptation.
    pub fn set_style(&mut self, style: EguiDockStyle) {
        self.style_override = Some(style);
    }

    /// Clears any explicit style override so the workspace follows `ui.visuals()` automatically.
    pub fn clear_style_override(&mut self) {
        self.style_override = None;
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

    /// Configures whether closing the primary viewport also closes open pop-out OS viewports.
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

    /// Returns pending deferred close approval plans awaiting user confirmation.
    #[must_use]
    pub fn pending_close_plans(&self) -> &[ClosePlan] {
        &self.pending_close_plans
    }

    /// Resolves one pending [`CloseToken`] (e.g. from a confirmation dialog or banner).
    pub fn resolve_close(&mut self, token: CloseToken, decision: CloseDecision) -> CloseResolution {
        let res = self.dockspace.resolve_close(token, decision);
        match res {
            CloseResolution::Completed { request_id, .. }
            | CloseResolution::Cancelled { request_id } => {
                self.pending_close_plans
                    .retain(|plan| plan.request_id != request_id);
            }
            CloseResolution::Waiting { request_id, .. } => {
                if let Some(plan) = self
                    .pending_close_plans
                    .iter_mut()
                    .find(|p| p.request_id == request_id)
                {
                    plan.pending_items.retain(|i| i.token != token);
                }
            }
            CloseResolution::Stale => {
                for plan in &mut self.pending_close_plans {
                    plan.pending_items.retain(|i| i.token != token);
                }
                self.pending_close_plans
                    .retain(|p| !p.pending_items.is_empty());
            }
        }
        self.drain_core_outputs();
        res
    }

    /// Drains all committed [`DockEvent`]s emitted since the last call.
    pub fn drain_events(&mut self) -> Vec<DockEvent> {
        self.drain_core_outputs();
        std::mem::take(&mut self.drained_events)
    }

    /// Returns the most recently solved [`SurfaceLayout`] for `surface`.
    #[must_use]
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        self.last_layouts.get(&surface)
    }

    /// Returns the most recently solved [`SolvedTabStrip`] for `(surface, tabs_node)`.
    #[must_use]
    pub fn last_tab_strip(&self, surface: SurfaceId, tabs_node: NodeId) -> Option<&SolvedTabStrip> {
        self.last_tab_strips.get(&(surface, tabs_node))
    }

    /// Returns whether live OS tear-off is supported on the current runtime platform.
    #[must_use]
    pub fn supports_live_tear_off(&self) -> bool {
        #[cfg(feature = "native-multiview")]
        {
            dockspace_os::capabilities().supports_live_tear_off()
        }
        #[cfg(not(feature = "native-multiview"))]
        {
            false
        }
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
        let report = self.dockspace.load_document(document, keys, is_known)?;
        self.pending_close_plans.clear();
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
        let report =
            self.dockspace
                .load_document_with_policy(document, keys, unknown_policy, is_known)?;
        self.pending_close_plans.clear();
        self.drain_core_outputs();
        Ok(report)
    }

    /// Resets the workspace layout atomically.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        self.dockspace.reset_layout(layout)?;
        self.pending_close_plans.clear();
        self.overflow_menu = None;
        self.last_overflow_menu_rect = None;
        self.context_menu = None;
        self.last_context_menu_rect = None;
        self.external_drag_surface = None;
        self.external_drag_title.clear();
        self.last_external_target = None;
        self.drain_core_outputs();
        Ok(())
    }

    /// Docks a pop-out OS window surface back into the primary surface's main layout.
    pub fn dock_surface_back(&mut self, surface: SurfaceId) -> Result<(), DockError> {
        self.dockspace.dock_back_to_primary(surface)?;
        self.drain_core_outputs();
        Ok(())
    }

    /// Arms a docking drag from a custom frameless bare [`dockspace::DockNode::Pane`] header (or
    /// any item's tab) when the user presses primary pointer at `pointer_pos`.
    ///
    /// Returns `true` if `item` exists on `surface` and policy permits dragging it.
    pub fn arm_pane_drag(
        &mut self,
        surface: SurfaceId,
        item: ItemId,
        pointer_pos: Pos2,
        title: impl Into<String>,
    ) -> bool {
        let Some(loc) = self.dockspace.item_location(item) else {
            return false;
        };
        if loc.surface != surface || !self.dockspace.policy().can_drag_item(item) {
            return false;
        }
        let source = if loc.tab_index.is_some() {
            DragSource::Tab {
                tabs: loc.node,
                key: TabKey::Item(item),
            }
        } else {
            DragSource::Pane(loc.node)
        };
        self.arm_drag(surface, source, pointer_pos, title.into());
        self.pending_drag.is_some()
    }

    /// Starts an external data drag overlay (for example, dragging a file from a project tree onto
    /// `dockspace` 5-way drop guides without mutating workspace topology).
    pub fn begin_external_drag(
        &mut self,
        surface: SurfaceId,
        title: impl Into<String>,
    ) -> Result<(), DockError> {
        if self.dockspace.surface_kind(surface).is_none() {
            return Err(DockError::UnknownSurface(surface));
        }
        let _ = self.cancel_active_gestures();
        self.external_drag_surface = Some(surface);
        self.active_gesture_surface = Some(surface);
        self.external_drag_title = title.into();
        self.last_external_target = None;
        Ok(())
    }

    /// Returns whether an external data drag overlay is currently active.
    #[must_use]
    pub const fn is_external_dragging(&self) -> bool {
        self.external_drag_surface.is_some()
    }

    /// Returns the most recently resolved [`ExternalDropTarget`] during an external drag.
    #[must_use]
    pub const fn last_external_drop_target(&self) -> Option<ExternalDropTarget> {
        self.last_external_target
    }

    /// Ends an active external data drag overlay and returns the final resolved drop target.
    pub fn finish_external_drag(&mut self) -> Option<ExternalDropTarget> {
        let target = self
            .dockspace
            .clear_external_drag()
            .or(self.last_external_target);
        self.external_drag_surface = None;
        self.external_drag_title.clear();
        self.last_external_target = None;
        self.active_gesture_surface = None;
        self.drain_core_outputs();
        target
    }

    /// Cancels any active drag, resize, or external drag gesture cleanly.
    pub fn cancel_active_gestures(&mut self) -> bool {
        let mut cancelled = self.pending_drag.take().is_some();
        if self.external_drag_surface.take().is_some() {
            cancelled = true;
        }
        self.external_drag_title.clear();
        self.last_external_target = None;
        if self.dockspace.clear_external_drag().is_some() {
            cancelled = true;
        }
        if self.dockspace.cancel_resize() {
            cancelled = true;
        }
        if self.dockspace.cancel_drag() {
            cancelled = true;
        }
        invalidate_monitor_cache();
        self.active_gesture_surface = None;
        self.active_floating_move = None;
        self.active_resize_cursor = None;
        self.drag_pointer = None;
        self.active_drag_modifiers = DragModifiers::default();
        if cancelled {
            self.active_drag_title.clear();
            self.drain_core_outputs();
        }
        cancelled
    }

    /// Renders the entire docking workspace — primary surface in `ui`, plus any open pop-out OS
    /// viewports via official `egui::Context::show_viewport_immediate` (100% pure crates.io, 0 fork).
    pub fn show(&mut self, ui: &mut Ui, viewer: &mut impl PaneViewer) {
        #[cfg(feature = "native-multiview")]
        {
            self.show_with_native_handles(ui, viewer, &NoNativeHandles);
        }
        #[cfg(not(feature = "native-multiview"))]
        {
            self.show_impl(ui, viewer);
        }
    }

    /// Renders the entire docking workspace with full optional `dockspace_os` live OS tear-off and
    /// cross-window Z-order hit-testing backed by `handles` (for 0-fork `winit` hosts or `eframe`
    /// hosts using `patches/eframe-0.38-viewport-handles.patch`).
    #[cfg(feature = "native-multiview")]
    pub fn show_with_native_handles(
        &mut self,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        handles: &impl NativeViewportHandles,
    ) {
        let ctx = ui.ctx().clone();
        self.drain_core_outputs();
        let primary = self.dockspace.primary_surface();

        // Cascade-close open pop-outs when primary viewport closes (if configured).
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain
            && ctx.input(|i| i.viewport().close_requested())
        {
            self.close_all_pop_out_viewports(&ctx);
        }

        // 1. Render primary surface inside `ui`.
        self.render_surface_internal(primary, ui, viewer, Some(handles));

        // 2. Render all durable pop-out OS viewports.
        let pop_outs: Vec<SurfaceId> = self
            .dockspace
            .surfaces()
            .into_iter()
            .filter(|&s| self.dockspace.surface_kind(s) == Some(SurfaceKind::PopOut))
            .collect();
        for sid in pop_outs {
            let vid = surface_viewport_id(sid, primary);
            let title = self
                .pop_out_titles
                .get(&sid)
                .cloned()
                .unwrap_or_else(|| format!("Window {}", sid.get()));
            let placement = self.dockspace.surface_viewport_placement(sid);
            let builder = pop_out_viewport_builder(&title, placement, ctx.pixels_per_point());
            ctx.show_viewport_immediate(vid, builder, |pop_ui, class| {
                self.apply_pending_pop_out_placement(sid, vid, pop_ui.ctx(), Some(handles));
                if class != egui::ViewportClass::EmbeddedWindow {
                    self.record_pop_out_placement(sid, vid, pop_ui.ctx(), Some(handles));
                    self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                }
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(sid, pop_ui, viewer, Some(handles));
                }
            });
        }

        // 3. Render transient provisional live tear-off ghost viewport (if active).
        if let Some(prov) = self.provisional.clone() {
            let prov_vid = surface_viewport_id(prov.surface, primary);
            let builder = provisional_viewport_builder(
                prov.bounds,
                &prov.title,
                prov.visible,
                ctx.pixels_per_point(),
            );
            ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, _class| {
                if let Some(state) = &mut self.provisional
                    && state.surface == prov.surface
                {
                    if state.native_configured {
                        let _ = move_window_native(prov_vid, state.bounds, handles);
                        let _ = set_window_visible_native(prov_vid, state.visible, handles);
                    } else {
                        state.native_configured = configure_provisional_native(
                            prov_vid,
                            state.bounds,
                            state.visible,
                            handles,
                        );
                    }
                }
                let style = self.resolve_style(ghost_ui.visuals());
                let rect = ghost_ui.available_rect_before_wrap();
                let fill = if prov.preview_item.is_some() {
                    style.pane_bg
                } else {
                    style.float_preview_fill
                };
                ghost_ui.painter().rect(
                    rect.shrink(1.0),
                    style.floating_corner_radius,
                    fill,
                    Stroke::new(2.0, style.float_preview_stroke),
                    StrokeKind::Inside,
                );
                let inner = rect.shrink(2.0);
                let mut content_ui = ghost_ui.new_child(
                    UiBuilder::new()
                        .id_salt(("dockspace_provisional_content", prov.surface.get()))
                        .max_rect(inner)
                        .layout(Layout::top_down(egui::Align::Min)),
                );
                content_ui.set_clip_rect(inner.intersect(ghost_ui.clip_rect()));
                viewer.provisional_preview_ui(&mut content_ui, &prov.title, prov.preview_item);
            });
        }

        self.flush_pending_surface_activations(&ctx, primary);
    }

    #[cfg(not(feature = "native-multiview"))]
    fn show_impl(&mut self, ui: &mut Ui, viewer: &mut impl PaneViewer) {
        let ctx = ui.ctx().clone();
        self.drain_core_outputs();
        let primary = self.dockspace.primary_surface();

        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain
            && ctx.input(|i| i.viewport().close_requested())
        {
            self.close_all_pop_out_viewports(&ctx);
        }

        self.render_surface_internal(primary, ui, viewer);

        let pop_outs: Vec<SurfaceId> = self
            .dockspace
            .surfaces()
            .into_iter()
            .filter(|&s| self.dockspace.surface_kind(s) == Some(SurfaceKind::PopOut))
            .collect();
        for sid in pop_outs {
            let vid = surface_viewport_id(sid, primary);
            let title = self
                .pop_out_titles
                .get(&sid)
                .cloned()
                .unwrap_or_else(|| format!("Window {}", sid.get()));
            let placement = self.dockspace.surface_viewport_placement(sid);
            let builder = pop_out_viewport_builder(&title, placement, ctx.pixels_per_point());
            ctx.show_viewport_immediate(vid, builder, |pop_ui, class| {
                self.apply_pending_pop_out_placement(sid, vid, pop_ui.ctx());
                if class != egui::ViewportClass::EmbeddedWindow {
                    self.record_pop_out_placement(sid, vid, pop_ui.ctx());
                    self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                }
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(sid, pop_ui, viewer);
                }
            });
        }

        if let Some(prov) = self.provisional.clone() {
            let prov_vid = surface_viewport_id(prov.surface, primary);
            let builder = provisional_viewport_builder(
                prov.bounds,
                &prov.title,
                prov.visible,
                ctx.pixels_per_point(),
            );
            ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, _class| {
                let style = self.resolve_style(ghost_ui.visuals());
                let rect = ghost_ui.available_rect_before_wrap();
                let fill = if prov.preview_item.is_some() {
                    style.pane_bg
                } else {
                    style.float_preview_fill
                };
                ghost_ui.painter().rect(
                    rect.shrink(1.0),
                    style.floating_corner_radius,
                    fill,
                    Stroke::new(2.0, style.float_preview_stroke),
                    StrokeKind::Inside,
                );
                let inner = rect.shrink(2.0);
                let mut content_ui = ghost_ui.new_child(
                    UiBuilder::new()
                        .id_salt(("dockspace_provisional_content", prov.surface.get()))
                        .max_rect(inner)
                        .layout(Layout::top_down(egui::Align::Min)),
                );
                content_ui.set_clip_rect(inner.intersect(ghost_ui.clip_rect()));
                viewer.provisional_preview_ui(&mut content_ui, &prov.title, prov.preview_item);
            });
        }

        self.flush_pending_surface_activations(&ctx, primary);
    }

    fn flush_pending_surface_activations(&mut self, ctx: &Context, primary: SurfaceId) {
        for sid in self.pending_activate_surfaces.drain(..) {
            ctx.send_viewport_cmd_to(surface_viewport_id(sid, primary), ViewportCommand::Focus);
        }
    }

    /// Sends `ViewportCommand::Close` to every open pop-out and provisional OS viewport.
    pub fn close_all_pop_out_viewports(&mut self, ctx: &Context) {
        let _ = self.cancel_active_gestures();
        let primary = self.dockspace.primary_surface();
        for sid in self.dockspace.surfaces() {
            if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                ctx.send_viewport_cmd_to(surface_viewport_id(sid, primary), ViewportCommand::Close);
            }
        }
        if let Some(prov) = self.provisional.take() {
            ctx.send_viewport_cmd_to(
                surface_viewport_id(prov.surface, primary),
                ViewportCommand::Close,
            );
        }
    }

    /// Renders a single logical [`SurfaceId`] inside `ui` (useful for custom multi-window `winit`
    /// loops that manage their own window list outside `show_viewport_immediate`).
    pub fn show_surface(&mut self, surface: SurfaceId, ui: &mut Ui, viewer: &mut impl PaneViewer) {
        #[cfg(feature = "native-multiview")]
        self.render_surface_internal(surface, ui, viewer, Option::<&NoNativeHandles>::None);
        #[cfg(not(feature = "native-multiview"))]
        self.render_surface_internal(surface, ui, viewer);
    }

    /// Renders a single logical [`SurfaceId`] inside `ui` with native window handle probing enabled.
    #[cfg(feature = "native-multiview")]
    pub fn show_surface_with_native_handles(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        handles: &impl NativeViewportHandles,
    ) {
        self.render_surface_internal(surface, ui, viewer, Some(handles));
    }

    fn resolve_style(&self, visuals: &egui::Visuals) -> EguiDockStyle {
        self.style_override
            .clone()
            .unwrap_or_else(|| EguiDockStyle::from_visuals(visuals))
    }

    fn drain_core_outputs(&mut self) {
        self.drained_events.extend(self.dockspace.drain_events());
        for effect in self.dockspace.drain_effects() {
            match effect {
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    if let Some(t) = title {
                        self.pop_out_titles.insert(surface, t);
                    }
                    if let Some(p) = placement {
                        self.pending_placement_updates.insert(surface, p);
                    }
                }
                DockEffect::CloseSurface { surface } => {
                    self.last_layouts.remove(&surface);
                    self.surface_rects.remove(&surface);
                    self.surface_ppp.remove(&surface);
                    self.surface_focused.remove(&surface);
                    self.pop_out_titles.remove(&surface);
                    self.last_viewport_placements.remove(&surface);
                    self.pending_placement_updates.remove(&surface);
                    if self
                        .provisional
                        .as_ref()
                        .is_some_and(|p| p.surface == surface)
                    {
                        self.provisional = None;
                    }
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    let preview_item =
                        self.dockspace
                            .active_drag_source()
                            .and_then(|source| match source {
                                DragSource::Tab {
                                    key: TabKey::Item(item),
                                    ..
                                } => Some(item),
                                DragSource::Pane(node) | DragSource::Tabs(node) => {
                                    let items = self.dockspace.items_in_node(node);
                                    (items.len() == 1).then(|| items[0])
                                }
                                _ => None,
                            });
                    self.provisional = Some(ProvisionalViewportState {
                        surface,
                        bounds,
                        title: title.unwrap_or_else(|| self.active_drag_title.clone()),
                        preview_item,
                        visible: true,
                        passthrough: false,
                        #[cfg(feature = "native-multiview")]
                        native_configured: false,
                    });
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.bounds = bounds;
                    } else if self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut) {
                        self.pending_placement_updates
                            .insert(surface, ViewportPlacement::physical(bounds));
                    }
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    self.pending_placement_updates.insert(surface, placement);
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.visible = visible;
                    }
                }
                DockEffect::SetSurfacePassthrough {
                    surface,
                    passthrough,
                } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.passthrough = passthrough;
                    }
                }
                DockEffect::ActivateSurface { surface } => {
                    if !self.pending_activate_surfaces.contains(&surface) {
                        self.pending_activate_surfaces.push(surface);
                    }
                }
                DockEffect::FocusItem { surface, item } => {
                    if !self.pending_activate_surfaces.contains(&surface) {
                        self.pending_activate_surfaces.push(surface);
                    }
                    if let Some(loc) = self.dockspace.item_location(item) {
                        self.focused_nodes.insert(surface, loc.node);
                        if let Some(strip) = self.last_tab_strips.get(&(surface, loc.node)) {
                            let revealed = strip.ensure_tab_visible(TabKey::Item(item));
                            self.tab_scroll_offsets.insert(loc.node, revealed);
                        }
                        if let Some(fid) = loc.floating {
                            let _ = self.dockspace.bring_floating_to_front(surface, fid);
                        }
                    }
                }
            }
        }
    }

    fn apply_pending_pop_out_placement(
        &mut self,
        surface: SurfaceId,
        vid: ViewportId,
        ctx: &Context,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let Some(placement) = self.pending_placement_updates.remove(&surface) else {
            return;
        };
        let (pos, size, maximized) =
            placement_to_egui_rect(placement, f64::from(ctx.pixels_per_point()).max(0.25));
        #[cfg(feature = "native-multiview")]
        if let Some(handles) = handles {
            let monitors = dockspace_os::native_monitors();
            if !monitors.is_empty() {
                let desktop_logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
                let (clamped, _) = crate::multiview::convert_and_clamp_placement(
                    placement,
                    desktop_logical,
                    &monitors,
                    320.0,
                    220.0,
                );
                let _ = move_window_native(vid, clamped, handles);
            }
        }
        ctx.send_viewport_cmd_to(vid, ViewportCommand::OuterPosition(pos));
        ctx.send_viewport_cmd_to(vid, ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(maximized));
    }

    fn record_pop_out_placement(
        &mut self,
        surface: SurfaceId,
        vid: ViewportId,
        ctx: &Context,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
            return;
        }
        let ppp = ctx.pixels_per_point();
        #[cfg(feature = "native-multiview")]
        let placement = match handles.map_or(NativePlacementResult::Unavailable, |h| {
            native_viewport_placement(vid, ppp, h)
        }) {
            NativePlacementResult::Ready(p) => Some(p),
            NativePlacementResult::Minimized => None,
            NativePlacementResult::Unavailable => {
                ctx.input(|i| viewport_placement_from_egui(i.viewport(), ppp))
            }
        };
        #[cfg(not(feature = "native-multiview"))]
        let placement = {
            let _ = vid;
            ctx.input(|i| viewport_placement_from_egui(i.viewport(), ppp))
        };
        let Some(mut placement) = placement else {
            // Minimized window: preserve previously recorded normal placement untouched.
            return;
        };
        if placement.state == dockspace::ViewportWindowState::Maximized
            && let Some(prev) = self.last_viewport_placements.get(&surface)
            && prev.state == dockspace::ViewportWindowState::Normal
        {
            placement.bounds = prev.bounds;
        }
        if self.last_viewport_placements.get(&surface) != Some(&placement)
            && self
                .dockspace
                .record_viewport_placement(surface, placement)
                .is_ok()
        {
            self.last_viewport_placements.insert(surface, placement);
        }
    }

    fn handle_pop_out_close_request(
        &mut self,
        surface: SurfaceId,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        match self.request_close_internal(CloseScope::Surface(surface), viewer) {
            Ok(CloseOutcome::Closed { .. }) => {}
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
    }

    fn request_close_internal(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        if !self.can_close_scope(scope, viewer) {
            return Ok(CloseOutcome::Vetoed);
        }
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(mut plan) = outcome {
            let items = plan.pending_items.clone();
            let mut still_pending = Vec::new();
            for approval in items {
                if let Some(decision) = viewer.on_close_request(approval.item, approval.token) {
                    let res = self.dockspace.resolve_close(approval.token, decision);
                    if matches!(
                        res,
                        CloseResolution::Completed { .. } | CloseResolution::Cancelled { .. }
                    ) {
                        self.drain_core_outputs();
                        return Ok(match res {
                            CloseResolution::Completed { closed_items, .. } => {
                                CloseOutcome::Closed {
                                    items: closed_items,
                                }
                            }
                            _ => CloseOutcome::Vetoed,
                        });
                    }
                } else {
                    still_pending.push(approval);
                }
            }
            if !still_pending.is_empty() {
                plan.pending_items = still_pending;
                self.pending_close_plans.push(plan.clone());
            }
            self.drain_core_outputs();
            return Ok(CloseOutcome::Pending(plan));
        }
        self.drain_core_outputs();
        Ok(outcome)
    }

    fn can_close_scope(&self, scope: CloseScope, viewer: &impl PaneViewer) -> bool {
        let policy = self.dockspace.policy();
        if policy.locked {
            return false;
        }
        let items = self.scope_items(scope);
        items.into_iter().all(|item| {
            policy.effective_close(item) != ClosePolicy::Disabled && viewer.closable(item)
        })
    }

    fn scope_items(&self, scope: CloseScope) -> Vec<ItemId> {
        match scope {
            CloseScope::Item(item) => self
                .dockspace
                .item_location(item)
                .map_or_else(Vec::new, |_| vec![item]),
            CloseScope::Node(node) => self.dockspace.items_in_node(node),
            CloseScope::Root(root) => self.dockspace.items_in_root(root),
            CloseScope::Surface(surface) => self
                .dockspace
                .all_items()
                .into_iter()
                .filter(|&item| {
                    self.dockspace
                        .item_location(item)
                        .is_some_and(|loc| loc.surface == surface)
                })
                .collect(),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_surface_internal(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        self.drain_core_outputs();
        let ctx = ui.ctx().clone();
        let style = self.resolve_style(ui.visuals());
        let avail = ui.available_rect_before_wrap();
        if avail.width() < 1.0 || avail.height() < 1.0 {
            return;
        }
        let _bg_resp = ui.allocate_rect(avail, Sense::hover());
        ui.painter()
            .rect_filled(avail, CornerRadius::ZERO, style.workspace_bg);

        let now = Duration::from_secs_f64(ctx.input(|i| i.time.max(0.0)));
        let is_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.surface_rects.insert(surface, avail);
        self.surface_ppp.insert(surface, ctx.pixels_per_point());
        self.surface_focused.insert(surface, is_focused);

        // Gesture guardrails: Escape, window blur, secondary click, or lost mouse capture cancel active gestures.
        let owns_gesture = self.active_gesture_surface == Some(surface)
            || self
                .pending_drag
                .as_ref()
                .is_some_and(|p| p.surface == surface);
        if owns_gesture {
            let (esc, secondary, blurred) = ctx.input(|i| {
                (
                    i.key_pressed(Key::Escape),
                    i.pointer.button_pressed(PointerButton::Secondary),
                    !i.focused
                        || i.viewport().focused == Some(false)
                        || i.events
                            .iter()
                            .any(|e| matches!(e, egui::Event::WindowFocused(false))),
                )
            });
            if esc || secondary || blurred {
                let _ = self.cancel_active_gestures();
            }
        }

        // Poll hover-tab dwell timers.
        if self.dockspace.poll_timers(now) {
            self.drain_core_outputs();
            ctx.request_repaint();
        }
        if let Some(deadline) = self.dockspace.next_timer_deadline() {
            ctx.request_repaint_after(deadline.saturating_sub(now));
        }

        // 1. Solve layout for this exact frame rectangle (0-frame lag).
        let logical_bounds = LogicalRect::new(
            0.0,
            0.0,
            f64::from(avail.width()).max(1.0),
            f64::from(avail.height()).max(1.0),
        )
        .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));

        let solved = {
            let metrics = ViewerMetrics {
                viewer,
                style: &style,
            };
            #[cfg(feature = "motion")]
            let res = self.dockspace.solve_frame(
                surface,
                logical_bounds,
                self.direction,
                &metrics,
                Some(MotionFrame {
                    now,
                    settings: self.motion_settings,
                    preference: self.motion_preference,
                }),
            );
            #[cfg(not(feature = "motion"))]
            let res = self
                .dockspace
                .solve_frame(surface, logical_bounds, self.direction, &metrics);
            match res {
                Ok(layout) => layout,
                Err(_) => return,
            }
        };

        #[cfg(feature = "motion")]
        if solved.motion_active {
            ctx.request_repaint();
        }
        self.last_layouts.insert(surface, solved.clone());

        // 2. Drive active resize or drag gesture from live pointer input before painting overlays.
        self.step_active_gestures(
            surface,
            avail,
            now,
            &ctx,
            &style,
            viewer,
            #[cfg(feature = "native-multiview")]
            handles,
        );

        // Re-solve if the gesture updated topology/overlay this frame so visuals stay 0-frame crisp.
        let solved = {
            let metrics = ViewerMetrics {
                viewer,
                style: &style,
            };
            #[cfg(feature = "motion")]
            let res = self.dockspace.solve_frame(
                surface,
                logical_bounds,
                self.direction,
                &metrics,
                Some(MotionFrame {
                    now,
                    settings: self.motion_settings,
                    preference: self.motion_preference,
                }),
            );
            #[cfg(not(feature = "motion"))]
            let res = self
                .dockspace
                .solve_frame(surface, logical_bounds, self.direction, &metrics);
            match res {
                Ok(layout) => {
                    self.last_layouts.insert(surface, layout.clone());
                    layout
                }
                Err(_) => solved,
            }
        };

        // 3. Determine floating & popup occlusion so lower main/edge interactions never bleed through.
        let pointer_pos = ctx.input(|i| i.pointer.latest_pos());
        let pointer_local = pointer_pos.map(|p| to_local_point(p, avail));
        let top_floating_at_pointer = pointer_local.and_then(|pt| {
            solved
                .contained
                .iter()
                .rev()
                .find(|fl| fl.clip_bounds.contains(pt))
                .map(|fl| fl.id)
        });
        let popup_occludes = pointer_pos.is_some_and(|p| {
            self.last_overflow_menu_rect
                .is_some_and(|(s, r)| s == surface && r.contains(p))
                || self
                    .last_context_menu_rect
                    .is_some_and(|(s, r)| s == surface && r.contains(p))
        });

        // Block scroll & zoom gestures from leaking into underlying pane scroll areas during active
        // gestures or when an open popup menu sits under the pointer (preserving wheel delta for
        // tall overflow menus so they scroll cleanly without scrolling panes underneath).
        let mut popup_wheel_y = 0.0_f32;
        if self.dockspace.is_dragging()
            || self.dockspace.is_resizing()
            || self.external_drag_surface.is_some()
        {
            ctx.input_mut(|i| {
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events.retain(|e| {
                    !matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))
                });
            });
        } else if popup_occludes {
            ctx.input_mut(|i| {
                popup_wheel_y = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta = Vec2::ZERO;
                i.events.retain(|e| {
                    !matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))
                });
            });
        }

        // 4. Paint & interact: Main tree (or empty placeholder).
        if let Some(main_tree) = &solved.main {
            let occluded = popup_occludes || top_floating_at_pointer.is_some();
            self.render_tree(
                surface, avail, main_tree, None, None, occluded, ui, &style, viewer,
            );
        } else {
            let empty_rect = to_egui_rect(solved.main_bounds, avail);
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(("dockspace_empty", surface.get()))
                    .max_rect(empty_rect),
            );
            child.set_clip_rect(empty_rect.intersect(ui.clip_rect()));
            viewer.empty_surface_ui(&mut child, surface);
        }

        // 5. Paint & interact: EdgeDocks (open drawers + collapsed strips).
        for dock in &solved.edge_docks {
            let occluded = popup_occludes || top_floating_at_pointer.is_some();
            self.render_edge_dock(surface, avail, dock, occluded, ui, &style, viewer);
        }

        // 6. Paint & interact: Splitters & 4-way Junctions on main + open edge docks.
        if !popup_occludes && top_floating_at_pointer.is_none() {
            self.render_surface_splitters_and_junctions(
                surface, avail, &solved, ui, &style, viewer,
            );
        }

        // 7. Paint & interact: Contained Floating windows strictly back-to-front!
        for fl in &solved.contained {
            let occluded =
                popup_occludes || top_floating_at_pointer.is_some_and(|top| top != fl.id);
            self.render_floating(surface, avail, fl, occluded, ui, &style, viewer);
        }

        // 8. Paint & interact: Overflow tab-list popup menu (if open on this surface).
        self.render_overflow_menu(surface, avail, &solved, popup_wheel_y, ui, &style, viewer);

        // 9. Paint & interact: Right-click tab context menu (if open on this surface).
        self.render_context_menu(surface, &solved, ui, viewer);

        // 10. Paint Active Drag Overlay (`Order::Foreground`).
        if let Some(overlay) = &solved.overlay {
            self.render_overlay(surface, avail, overlay, ui, &style);
        }

        // Apply active gesture cursor icon if resizing/dragging.
        if self.dockspace.is_dragging() {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        } else if let Some(cursor) = self.active_resize_cursor
            && self.dockspace.is_resizing()
        {
            ctx.set_cursor_icon(cursor);
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn step_active_gestures(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        ctx: &Context,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let owns_gesture = self.active_gesture_surface == Some(surface)
            || self
                .pending_drag
                .as_ref()
                .is_some_and(|p| p.surface == surface);
        if !owns_gesture {
            return;
        }

        let (pointer_pos, primary_down, primary_released, modifiers) = ctx.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.modifiers,
            )
        });

        // Promote pending drag past threshold.
        if let Some(pending) = &self.pending_drag
            && pending.surface == surface
        {
            if !primary_down || primary_released {
                self.pending_drag = None;
                self.active_gesture_surface = None;
                return;
            }
            if let Some(pos) = pointer_pos
                && pos.distance(pending.start_pos) >= DRAG_THRESHOLD_PT
            {
                let pending = self.pending_drag.take().expect("pending");
                let start_local = to_local_point(pending.start_pos, avail);
                let (grab_offset, size) =
                    self.drag_geometry_for_source(pending.surface, pending.source, start_local);
                self.active_drag_title = pending.title;
                if self
                    .dockspace
                    .begin_drag(pending.source, pending.surface, grab_offset, Some(size))
                    .is_ok()
                {
                    self.active_gesture_surface = Some(pending.surface);
                    self.active_floating_move = None;
                    self.active_resize_cursor = None;
                    invalidate_monitor_cache();
                    self.drain_core_outputs();
                }
            }
        }

        // Active resize (with seamless Alt mid-drag transition from floating move to docking drag!).
        if self.dockspace.is_resizing() && self.active_gesture_surface == Some(surface) {
            if modifiers.alt
                && let Some((fl_surf, fid)) = self.active_floating_move
                && fl_surf == surface
                && self.dockspace.policy().allow_docking
                && let Some(pos) = pointer_pos
            {
                let local = to_local_point(pos, avail);
                let (grab_offset, size) =
                    self.drag_geometry_for_source(surface, DragSource::Floating(fid), local);
                let _ = self.dockspace.commit_resize();
                self.active_floating_move = None;
                self.active_resize_cursor = None;
                self.active_drag_title = self.title_for_floating(fid, viewer);
                if self
                    .dockspace
                    .begin_drag(DragSource::Floating(fid), surface, grab_offset, Some(size))
                    .is_ok()
                {
                    self.active_gesture_surface = Some(surface);
                    invalidate_monitor_cache();
                }
                self.drain_core_outputs();
            } else {
                let metrics = ViewerMetrics { viewer, style };
                if let Some(pos) = pointer_pos {
                    let local = to_local_point(pos, avail);
                    let _ = self.dockspace.update_resize(local, &metrics);
                }
                if !primary_down || primary_released {
                    let _ = self.dockspace.commit_resize();
                    self.active_gesture_surface = None;
                    self.active_floating_move = None;
                    self.active_resize_cursor = None;
                }
                self.drain_core_outputs();
                return;
            }
        }

        // Active docking drag.
        if self.dockspace.is_dragging() && self.active_gesture_surface == Some(surface) {
            let drag_modifiers = DragModifiers {
                suppress_docking: if self.docking_with_shift {
                    !modifiers.shift
                } else {
                    modifiers.shift
                },
                preserve_group_as_layout_tab: modifiers.alt,
            };
            self.active_drag_modifiers = drag_modifiers;

            let desktop = self.sample_desktop(
                #[cfg(feature = "native-multiview")]
                handles,
            );
            let desktop_target = desktop.as_ref().and_then(|d| {
                (!d.over_foreign_window)
                    .then_some(d.hovered_surface.zip(d.hovered_local_pos))
                    .flatten()
            });
            let local_bounds = LogicalRect::new(
                0.0,
                0.0,
                f64::from(avail.width()).max(1.0),
                f64::from(avail.height()).max(1.0),
            )
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));
            let local_pos = pointer_pos.map(|p| to_local_point(p, avail));
            let local_target = (desktop.is_none()).then_some(local_pos).flatten();
            let target = desktop_target.or_else(|| local_target.map(|p| (surface, p)));

            self.drag_pointer = target.map(|(s, lp)| {
                let rect = self.surface_rects.get(&s).copied().unwrap_or(avail);
                (s, to_egui_pos(lp, rect))
            });

            let tab_slot = target.and_then(|(s, lp)| self.tab_slot_at(s, lp));
            let update = DragUpdate {
                surface: local_target.map(|_| surface),
                local_pos: local_target,
                surface_bounds: local_target.map(|_| local_bounds),
                direction: self.direction,
                tab_slot,
                modifiers: drag_modifiers,
                now,
                desktop,
            };
            let metrics = ViewerMetrics { viewer, style };
            let updated = self.dockspace.update_drag(&update, &metrics);
            if let Some((target_surf, _)) = desktop_target
                && target_surf != surface
            {
                let primary = self.dockspace.primary_surface();
                ctx.request_repaint_of(surface_viewport_id(target_surf, primary));
            }
            if !primary_down || primary_released {
                if updated.is_ok() {
                    let _ = self.dockspace.commit_drag();
                } else {
                    self.dockspace.cancel_drag();
                }
                self.drag_pointer = None;
                self.active_gesture_surface = None;
                self.active_drag_modifiers = DragModifiers::default();
                self.active_drag_title.clear();
                invalidate_monitor_cache();
                // Repaint all open viewports so cross-window drops settle immediately.
                let primary = self.dockspace.primary_surface();
                for sid in self.dockspace.surfaces() {
                    ctx.request_repaint_of(surface_viewport_id(sid, primary));
                }
            }
            self.drain_core_outputs();
            ctx.request_repaint();
            return;
        }

        // Active external data drag overlay (`begin_external_drag` .. `finish_external_drag`).
        if self.external_drag_surface == Some(surface) {
            let local_bounds = LogicalRect::new(
                0.0,
                0.0,
                f64::from(avail.width()).max(1.0),
                f64::from(avail.height()).max(1.0),
            )
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));
            if let Some(pos) = pointer_pos {
                let local = to_local_point(pos, avail);
                let tab_slot = self.tab_slot_at(surface, local);
                let metrics = ViewerMetrics { viewer, style };
                if let Ok(preview) = self.dockspace.update_external_drag(
                    surface,
                    local,
                    local_bounds,
                    self.direction,
                    tab_slot,
                    &metrics,
                    now,
                ) {
                    self.last_external_target = preview.target;
                    if let Some(deadline) = preview.next_timer {
                        ctx.request_repaint_after(deadline.saturating_sub(now));
                    }
                }
            }
            self.drain_core_outputs();
            ctx.request_repaint();
        }
    }

    fn sample_desktop(
        &mut self,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) -> Option<DesktopDragInput> {
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            return sampler();
        }
        #[cfg(feature = "native-multiview")]
        if let Some(handles) = handles {
            let primary = self.dockspace.primary_surface();
            let mut tracked = BTreeMap::new();
            for (&sid, &rect) in &self.surface_rects {
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::Provisional) {
                    continue;
                }
                tracked.insert(
                    sid,
                    TrackedSurfaceRect {
                        viewport_id: surface_viewport_id(sid, primary),
                        widget_rect: rect,
                        pixels_per_point: self.surface_ppp.get(&sid).copied().unwrap_or(1.0),
                        is_focused: self.surface_focused.get(&sid).copied().unwrap_or(false),
                    },
                );
            }
            let prov_vid = self
                .provisional
                .as_ref()
                .map(|p| surface_viewport_id(p.surface, primary));
            return sample_desktop_drag(&tracked, prov_vid, handles);
        }
        None
    }

    fn tab_slot_at(&self, surface: SurfaceId, local: LogicalPoint) -> Option<TabDropSlot> {
        let layout = self.last_layouts.get(&surface)?;
        let floating = layout
            .contained
            .iter()
            .rev()
            .find(|f| f.clip_bounds.contains(local))
            .map(|f| f.id);
        let tabs_iter: Vec<&SolvedTabs> = if let Some(fid) = floating {
            layout
                .contained
                .iter()
                .find(|f| f.id == fid)
                .map(|f| f.tree.tabs.iter().collect())
                .unwrap_or_default()
        } else {
            layout
                .main
                .iter()
                .flat_map(|t| t.tabs.iter())
                .chain(
                    layout
                        .edge_docks
                        .iter()
                        .filter_map(|d| d.tree.as_ref())
                        .flat_map(|t| t.tabs.iter()),
                )
                .collect()
        };
        for tabs in tabs_iter {
            let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node)) else {
                continue;
            };
            if !strip.header_bounds.contains(local) {
                continue;
            }
            if strip.scroll_backward.is_some_and(|r| r.contains(local))
                || strip.scroll_forward.is_some_and(|r| r.contains(local))
                || strip.overflow_menu.is_some_and(|r| r.contains(local))
            {
                return None;
            }
            let hovered_tab = strip
                .tabs
                .iter()
                .find(|t| t.visible_bounds.contains(local))
                .and_then(|t| (!t.selected).then_some(t.key));
            return Some(TabDropSlot {
                surface,
                tabs_node: tabs.node,
                index: strip.drop_index_at(local),
                hovered_tab,
            });
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tree(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        floating_owner: Option<FloatingId>,
        collapsible_edge: Option<(DockSide, DockSide)>,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        // 1. Render tab container frames & tab bars.
        for tabs in &tree.tabs {
            let outer = to_egui_rect(tabs.bounds, avail);
            let is_empty_central = tabs.is_central && tabs.members.iter().all(|m| !m.visible);
            let is_focused =
                !is_empty_central && self.focused_nodes.get(&surface) == Some(&tabs.node);
            let fill = if is_empty_central {
                style.workspace_bg
            } else {
                style.pane_bg
            };
            let border = if is_focused {
                Stroke::new(style.border_width, style.focused_border_color)
            } else {
                style.border_stroke()
            };
            ui.painter().rect(
                outer,
                style.container_corner_radius,
                fill,
                border,
                StrokeKind::Inside,
            );
            if let Some(header_logical) = tabs.header_bounds {
                self.render_tab_bar(
                    surface,
                    avail,
                    tabs,
                    header_logical,
                    floating_owner,
                    collapsible_edge,
                    occluded,
                    ui,
                    style,
                    viewer,
                );
            }
            if is_empty_central {
                let content_rect = to_egui_rect(tabs.content_bounds, avail);
                let clip_rect = to_egui_rect(tabs.content_clip, avail).intersect(ui.clip_rect());
                if clip_rect.width() >= 1.0 && clip_rect.height() >= 1.0 {
                    let mut empty_ui = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("dockspace_empty_central", surface.get(), tabs.node.get()))
                            .max_rect(content_rect)
                            .layout(Layout::top_down(egui::Align::Min)),
                    );
                    empty_ui.set_clip_rect(clip_rect);
                    viewer.empty_central_ui(&mut empty_ui, surface, tabs.node);
                }
            }
        }

        // 2. Render each active pane inside its exact clipped content bounds.
        for pane in &tree.panes {
            let layout_rect = to_egui_rect(pane.layout_bounds, avail);
            let clip_rect = to_egui_rect(pane.clip_bounds, avail).intersect(ui.clip_rect());
            if clip_rect.width() < 1.0 || clip_rect.height() < 1.0 {
                continue;
            }
            if pane.tabs_node.is_none() {
                ui.painter().rect(
                    layout_rect,
                    style.container_corner_radius,
                    style.pane_bg,
                    style.border_stroke(),
                    StrokeKind::Inside,
                );
            }
            let mut pane_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(viewer.id(pane.item))
                    .max_rect(layout_rect)
                    .layout(Layout::top_down(egui::Align::Min)),
            );
            pane_ui.set_clip_rect(clip_rect);
            viewer.ui(&mut pane_ui, pane.item);

            if !occluded
                && ui.ctx().input(|i| {
                    i.pointer.primary_pressed()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|p| clip_rect.contains(p))
                })
            {
                self.focused_nodes
                    .insert(surface, pane.tabs_node.unwrap_or(pane.node));
                if let Some(fid) = floating_owner {
                    let _ = self.dockspace.bring_floating_to_front(surface, fid);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn render_tab_bar(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        floating_owner: Option<FloatingId>,
        collapsible_edge: Option<(DockSide, DockSide)>,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let header_rect = to_egui_rect(header_logical, avail);
        let painter = ui.painter_at(header_rect.intersect(ui.clip_rect()));
        painter.rect_filled(header_rect, CornerRadius::ZERO, style.tab_bar_bg);
        painter.line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            style.border_stroke(),
        );

        let policy = self.dockspace.policy();
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let visible_tab_count = tabs.members.iter().filter(|m| m.visible).count();
        let can_collapse_edge = collapsible_edge.is_some() && !policy.locked;
        let can_dock_surface_back = is_pop_out_surface
            && floating_owner.is_none()
            && policy.allow_docking
            && !policy.locked;
        let can_zoom = tabs.can_zoom
            && tabs
                .selected
                .and_then(TabKey::item)
                .is_none_or(|id| viewer.zoomable(id));
        let can_pop_out = policy.allow_multiview
            && !policy.locked
            && floating_owner.is_none()
            && tabs.selected.is_some()
            && (!is_pop_out_surface || visible_tab_count > 1);
        let can_float = policy.allow_contained_floating
            && !policy.locked
            && floating_owner.is_none()
            && tabs.selected.is_some();
        let action_count = usize::from(can_collapse_edge)
            + usize::from(can_dock_surface_back)
            + usize::from(can_zoom)
            + usize::from(can_pop_out)
            + usize::from(can_float);
        let action_w = (action_count as f64) * ACTION_BUTTON_WIDTH;

        let strip_logical = if action_w > 0.0 && header_logical.width() > action_w + 40.0 {
            match self.direction {
                LayoutDirection::Ltr => LogicalRect::new(
                    header_logical.x(),
                    header_logical.y(),
                    header_logical.width() - action_w,
                    header_logical.height(),
                )
                .unwrap_or(header_logical),
                LayoutDirection::Rtl => LogicalRect::new(
                    header_logical.x() + action_w,
                    header_logical.y(),
                    header_logical.width() - action_w,
                    header_logical.height(),
                )
                .unwrap_or(header_logical),
            }
        } else {
            header_logical
        };

        let font_id = FontId::proportional(13.0);
        let mut labels: BTreeMap<TabKey, String> = BTreeMap::new();
        for member in &tabs.members {
            let text = match member.key {
                TabKey::Item(id) => viewer.title(id).text().to_owned(),
                TabKey::Layout(_) => member
                    .layout_title
                    .clone()
                    .unwrap_or_else(|| "Layout".to_owned()),
            };
            labels.insert(member.key, text);
        }

        let scroll_offset = self
            .tab_scroll_offsets
            .get(&tabs.node)
            .copied()
            .unwrap_or(0.0);
        let strip = SolvedTabStrip::solve(
            strip_logical,
            &tabs.members,
            scroll_offset,
            self.direction,
            style.tab_strip,
            |m| {
                let scope = match m.key {
                    TabKey::Item(id) => CloseScope::Item(id),
                    TabKey::Layout(node) => CloseScope::Node(node),
                };
                self.can_close_scope(scope, viewer)
            },
            |m| {
                let text = labels.get(&m.key).map_or("", String::as_str);
                let w = ui.fonts_mut(|f| {
                    f.layout_no_wrap(text.to_owned(), font_id.clone(), Color32::WHITE)
                        .size()
                        .x
                });
                f64::from(w)
            },
        );
        self.tab_scroll_offsets
            .insert(tabs.node, strip.scroll_offset);
        self.last_tab_strips
            .insert((surface, tabs.node), strip.clone());

        let pointer_pos = ui.ctx().input(|i| i.pointer.latest_pos());
        let pointer_local = pointer_pos.map(|p| to_local_point(p, avail));
        let hover_hit = if occluded {
            None
        } else {
            pointer_local.and_then(|pt| strip.hit_test(pt))
        };

        // Paint visible tabs using `text_layout_bounds` clipped to `text_bounds` (zero left-edge jump!).
        let viewport_rect = to_egui_rect(strip.viewport, avail).intersect(ui.clip_rect());
        let strip_painter = ui.painter_at(viewport_rect);
        for tab in &strip.tabs {
            let vis = to_egui_rect(tab.visible_bounds, avail);
            let hovered = matches!(
                hover_hit,
                Some(TabStripHit::TabBody(k) | TabStripHit::TabClose(k)) if k == tab.key
            );
            let bg = if tab.selected {
                style.tab_active_bg
            } else if hovered {
                style.tab_hover_bg
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                strip_painter.rect_filled(vis, CornerRadius::same(3), bg);
            }
            if tab.selected {
                let accent_rect = Rect::from_min_max(
                    Pos2::new(vis.min.x, vis.min.y),
                    Pos2::new(vis.max.x, (vis.min.y + 2.0).min(vis.max.y)),
                );
                strip_painter.rect_filled(accent_rect, CornerRadius::ZERO, style.accent);
            }

            let text_clip = to_egui_rect(tab.text_bounds, avail).intersect(viewport_rect);
            let text_origin = to_egui_rect(tab.text_layout_bounds, avail);
            if text_clip.width() > 1.0 {
                let text_painter = ui.painter_at(text_clip);
                let label = labels.get(&tab.key).map_or("", String::as_str);
                let color = if tab.selected {
                    style.text_active
                } else {
                    style.text_inactive
                };
                text_painter.text(
                    Pos2::new(text_origin.min.x, text_origin.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    font_id.clone(),
                    color,
                );
            }

            if let Some(close_logical) = tab.close_bounds {
                let close_rect = to_egui_rect(close_logical, avail);
                let close_hovered =
                    matches!(hover_hit, Some(TabStripHit::TabClose(k)) if k == tab.key);
                if close_hovered {
                    strip_painter.rect_filled(
                        close_rect.shrink(3.0),
                        CornerRadius::same(3),
                        style.tab_hover_bg,
                    );
                }
                let color = if close_hovered {
                    style.text_active
                } else {
                    style.text_inactive
                };
                paint_action_icon(
                    &strip_painter,
                    close_rect.center(),
                    ActionIcon::Close,
                    color,
                );
            }
        }

        // Paint overflow controls (`<`, `>`, `v`) as crisp vector chevrons.
        for (opt_rect, hit_kind, icon) in [
            (
                strip.scroll_backward,
                TabStripHit::ScrollBackward,
                ActionIcon::ChevronLeft,
            ),
            (
                strip.scroll_forward,
                TabStripHit::ScrollForward,
                ActionIcon::ChevronRight,
            ),
            (
                strip.overflow_menu,
                TabStripHit::OverflowMenu,
                ActionIcon::ChevronDown,
            ),
        ] {
            if let Some(btn_logical) = opt_rect {
                let r = to_egui_rect(btn_logical, avail);
                let hovered = hover_hit == Some(hit_kind);
                if hovered {
                    painter.rect_filled(r.shrink(2.0), CornerRadius::same(3), style.tab_hover_bg);
                }
                let color = if hovered {
                    style.text_active
                } else {
                    style.text_inactive
                };
                paint_action_icon(&painter, r.center(), icon, color);
            }
        }

        // Render optional user trailing slot inside trailing space.
        if let Some(trailing_logical) = strip.trailing_space {
            let trailing_rect = to_egui_rect(trailing_logical, avail);
            if trailing_rect.width() >= 20.0 {
                let mut trailing_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("dockspace_tab_trailing", tabs.node.get()))
                        .max_rect(trailing_rect)
                        .layout(Layout::left_to_right(egui::Align::Center)),
                );
                trailing_ui.set_clip_rect(trailing_rect.intersect(ui.clip_rect()));
                viewer.tab_bar_trailing(&mut trailing_ui, surface, tabs.node);
            }
        }

        // Paint & handle container action buttons (Collapse, Dock Back, Float, Pop Out, Zoom).
        if action_count > 0 && header_logical.width() > action_w + 40.0 {
            let mut cursor_x = match self.direction {
                LayoutDirection::Ltr => header_logical.max().x() - action_w,
                LayoutDirection::Rtl => header_logical.x(),
            };
            let mut next_btn = |icon: ActionIcon, tooltip: &str| -> bool {
                let r = to_egui_rect(
                    LogicalRect::new(
                        cursor_x,
                        header_logical.y(),
                        ACTION_BUTTON_WIDTH,
                        header_logical.height(),
                    )
                    .unwrap_or(header_logical),
                    avail,
                );
                cursor_x += ACTION_BUTTON_WIDTH;
                let resp = ui.interact(
                    r,
                    Id::unique(("dockspace_hdr_btn", tabs.node.get(), icon)),
                    Sense::click(),
                );
                if resp.hovered() && !occluded {
                    painter.rect_filled(r.shrink(2.0), CornerRadius::same(3), style.tab_hover_bg);
                }
                let color = if resp.hovered() && !occluded {
                    style.text_active
                } else {
                    style.text_inactive
                };
                paint_action_icon(&painter, r.center(), icon, color);
                let resp = resp.on_hover_text(tooltip);
                !occluded && resp.clicked()
            };

            if can_collapse_edge && let Some((logical_side, physical_side)) = collapsible_edge {
                let collapse_icon = match physical_side {
                    DockSide::Left => ActionIcon::ChevronLeft,
                    DockSide::Right => ActionIcon::ChevronRight,
                    DockSide::Top => ActionIcon::ChevronUp,
                    DockSide::Bottom => ActionIcon::ChevronDown,
                };
                if next_btn(collapse_icon, "Collapse drawer") {
                    let _ = self.dockspace.toggle_edge_dock(surface, logical_side);
                    self.drain_core_outputs();
                }
            }
            if can_dock_surface_back
                && next_btn(ActionIcon::DockBack, "Dock window back into main workspace")
            {
                let _ = self.dockspace.dock_back_to_primary(surface);
                self.drain_core_outputs();
            }
            if can_float
                && next_btn(ActionIcon::Float, "Float active tab in window")
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                let bounds =
                    LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
                let _ = self.dockspace.float_source(
                    DragSource::Tab {
                        tabs: tabs.node,
                        key,
                    },
                    surface,
                    bounds,
                    Some(title),
                );
                self.drain_core_outputs();
            }
            if can_pop_out
                && next_btn(ActionIcon::PopOut, "Pop out active tab to OS window")
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                let _ = self.dockspace.pop_out(
                    DragSource::Tab {
                        tabs: tabs.node,
                        key,
                    },
                    None,
                    Some(title),
                );
                self.drain_core_outputs();
            }
            let is_zoomed = self.dockspace.zoomed(surface) == Some(ZoomTarget::Node(tabs.node));
            let zoom_icon = if is_zoomed {
                ActionIcon::Unzoom
            } else {
                ActionIcon::Zoom
            };
            if can_zoom && next_btn(zoom_icon, "Toggle zoom") {
                if is_zoomed {
                    let _ = self.dockspace.unzoom(surface);
                } else {
                    let _ = self.dockspace.zoom(surface, ZoomTarget::Node(tabs.node));
                }
                self.drain_core_outputs();
            }
        }

        // Tab strip pointer interactions (wheel scroll, click, middle-click close, right-click menu, drag arm).
        if occluded || self.dockspace.is_dragging() || self.dockspace.is_resizing() {
            return;
        }
        let Some(hit) = hover_hit else {
            return;
        };

        // Mouse wheel scrolls overflowing tab strip horizontally.
        if strip.max_scroll_offset > 0.0 {
            let wheel_delta = ui.ctx().input(|i| {
                let d = i.smooth_scroll_delta;
                if d.x.abs() > d.y.abs() { d.x } else { d.y }
            });
            if wheel_delta.abs() > 0.1 {
                let next = (strip.scroll_offset - f64::from(wheel_delta))
                    .clamp(0.0, strip.max_scroll_offset);
                self.tab_scroll_offsets.insert(tabs.node, next);
            }
        }

        let (primary_pressed, middle_clicked, secondary_pressed) = ui.ctx().input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.button_clicked(PointerButton::Middle),
                i.pointer.button_pressed(PointerButton::Secondary),
            )
        });

        if primary_pressed {
            self.context_menu = None;
            match hit {
                TabStripHit::TabClose(key) => {
                    let scope = match key {
                        TabKey::Item(id) => CloseScope::Item(id),
                        TabKey::Layout(node) => CloseScope::Node(node),
                    };
                    let _ = self.request_close_internal(scope, viewer);
                }
                TabStripHit::TabBody(key) => {
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.focused_nodes.insert(surface, tabs.node);
                    let revealed = strip.ensure_tab_visible(key);
                    self.tab_scroll_offsets.insert(tabs.node, revealed);
                    self.drain_core_outputs();
                    if let Some(pos) = pointer_pos {
                        let title = labels.get(&key).cloned().unwrap_or_default();
                        self.arm_drag(
                            surface,
                            DragSource::Tab {
                                tabs: tabs.node,
                                key,
                            },
                            pos,
                            title,
                        );
                    }
                }
                TabStripHit::ScrollBackward => {
                    let next = (strip.scroll_offset - 96.0).clamp(0.0, strip.max_scroll_offset);
                    self.tab_scroll_offsets.insert(tabs.node, next);
                }
                TabStripHit::ScrollForward => {
                    let next = (strip.scroll_offset + 96.0).clamp(0.0, strip.max_scroll_offset);
                    self.tab_scroll_offsets.insert(tabs.node, next);
                }
                TabStripHit::OverflowMenu => {
                    let already = self
                        .overflow_menu
                        .as_ref()
                        .is_some_and(|m| m.surface == surface && m.tabs_node == tabs.node);
                    if already {
                        self.overflow_menu = None;
                    } else if let Some(anchor) = strip.overflow_menu {
                        self.overflow_menu = Some(OverflowMenuState {
                            surface,
                            tabs_node: tabs.node,
                            anchor,
                            scroll_offset: 0.0,
                            just_opened: true,
                        });
                    }
                }
                TabStripHit::EmptySpace => {
                    if let Some(pos) = pointer_pos {
                        let title = tabs
                            .selected
                            .and_then(|k| labels.get(&k).cloned())
                            .unwrap_or_else(|| "Tab Group".to_owned());
                        self.arm_drag(surface, DragSource::Tabs(tabs.node), pos, title);
                    }
                }
            }
        } else if middle_clicked && let TabStripHit::TabBody(key) | TabStripHit::TabClose(key) = hit
        {
            let scope = match key {
                TabKey::Item(id) => CloseScope::Item(id),
                TabKey::Layout(node) => CloseScope::Node(node),
            };
            let _ = self.request_close_internal(scope, viewer);
        } else if secondary_pressed
            && let TabStripHit::TabBody(key) | TabStripHit::TabClose(key) = hit
            && let Some(pos) = pointer_pos
        {
            self.context_menu = Some(TabContextMenuState {
                surface,
                tabs_node: tabs.node,
                key,
                pos,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_edge_dock(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        dock: &SolvedEdgeDock,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        if dock.open {
            if let Some(tree) = &dock.tree {
                let collapsible = dock.collapsible.then_some((dock.side, dock.physical_side));
                self.render_tree(
                    surface,
                    avail,
                    tree,
                    None,
                    collapsible,
                    occluded,
                    ui,
                    style,
                    viewer,
                );
            }
            if let Some(handle_logical) = dock.resize_handle
                && !occluded
            {
                let r = to_egui_rect(handle_logical, avail);
                let resp = ui.interact(
                    r,
                    Id::unique(("dockspace_edge_resize", surface.get(), dock.side)),
                    Sense::click_and_drag(),
                );
                let cursor = match dock.side.physical(self.direction) {
                    DockSide::Left | DockSide::Right => CursorIcon::ResizeHorizontal,
                    DockSide::Top | DockSide::Bottom => CursorIcon::ResizeVertical,
                };
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(cursor);
                    ui.painter()
                        .rect_filled(r, CornerRadius::ZERO, style.splitter_hover);
                }
                if resp.drag_started_by(PointerButton::Primary)
                    && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
                {
                    let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    let start_local = to_local_point(origin, avail);
                    let cur_local = to_local_point(pos, avail);
                    let logical_bounds = LogicalRect::new(
                        0.0,
                        0.0,
                        f64::from(avail.width()).max(1.0),
                        f64::from(avail.height()).max(1.0),
                    )
                    .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));
                    let metrics = ViewerMetrics { viewer, style };
                    if self
                        .dockspace
                        .begin_edge_dock_resize(
                            surface,
                            dock.side,
                            start_local,
                            logical_bounds,
                            self.direction,
                            &metrics,
                        )
                        .is_ok()
                    {
                        let _ = self.dockspace.update_resize(cur_local, &metrics);
                        self.active_gesture_surface = Some(surface);
                        self.active_floating_move = None;
                        self.active_resize_cursor = Some(cursor);
                        self.drain_core_outputs();
                    }
                }
            }
        } else if let Some(strip_logical) = dock.collapsed_strip_bounds {
            let r = to_egui_rect(strip_logical, avail);
            let resp = ui.interact(
                r,
                Id::unique(("dockspace_edge_strip", surface.get(), dock.side)),
                Sense::click(),
            );
            let bg = if resp.hovered() && !occluded {
                style.tab_hover_bg
            } else {
                style.collapsed_strip_bg
            };
            ui.painter().rect(
                r,
                CornerRadius::same(2),
                bg,
                style.border_stroke(),
                StrokeKind::Inside,
            );
            let icon = match dock.side.physical(self.direction) {
                DockSide::Left => ActionIcon::ChevronRight,
                DockSide::Right => ActionIcon::ChevronLeft,
                DockSide::Top => ActionIcon::ChevronDown,
                DockSide::Bottom => ActionIcon::ChevronUp,
            };
            paint_action_icon(ui.painter(), r.center(), icon, style.text_active);
            if !occluded && !dock.auto_collapsed && resp.clicked() {
                let _ = self.dockspace.toggle_edge_dock(surface, dock.side);
                self.drain_core_outputs();
            }
        }
    }

    fn render_surface_splitters_and_junctions(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        solved: &SurfaceLayout,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) {
        let splitters: Vec<SolvedSplitter> = solved
            .main
            .iter()
            .flat_map(|t| t.splitters.iter().copied())
            .chain(
                solved
                    .edge_docks
                    .iter()
                    .filter_map(|d| d.tree.as_ref())
                    .flat_map(|t| t.splitters.iter().copied()),
            )
            .collect();
        let junctions: Vec<SolvedJunction> = solved
            .main
            .iter()
            .flat_map(|t| t.junctions.iter().cloned())
            .chain(
                solved
                    .edge_docks
                    .iter()
                    .filter_map(|d| d.tree.as_ref())
                    .flat_map(|t| t.junctions.iter().cloned()),
            )
            .collect();
        self.render_splitters_and_junctions_slice(
            surface, avail, None, &splitters, &junctions, ui, style, viewer,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_splitters_and_junctions_slice(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        floating_owner: Option<FloatingId>,
        splitters: &[SolvedSplitter],
        junctions: &[SolvedJunction],
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) {
        let logical_bounds = LogicalRect::new(
            0.0,
            0.0,
            f64::from(avail.width()).max(1.0),
            f64::from(avail.height()).max(1.0),
        )
        .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));

        // 1. Standard horizontal / vertical Splitters register BEFORE 4-way Junctions because
        // `egui` hit-testing prefers the last-registered widget on the same layer, giving
        // 4-way Junctions automatic top priority wherever splitter arms intersect.
        let pointer_over_junction = ui.ctx().input(|i| i.pointer.latest_pos()).is_some_and(|p| {
            junctions
                .iter()
                .any(|j| j.operable && to_egui_rect(j.hit_bounds, avail).contains(p))
        });
        let scope_tag = floating_owner.map_or(0, FloatingId::get);
        for splitter in splitters {
            if !splitter.operable {
                continue;
            }
            let r = to_egui_rect(splitter.hit_bounds, avail);
            let resp = ui.interact(
                r,
                Id::unique(("dockspace_splitter", surface.get(), scope_tag, splitter.id)),
                Sense::click_and_drag(),
            );
            let cursor = match splitter.axis {
                Axis::Horizontal => CursorIcon::ResizeHorizontal,
                Axis::Vertical => CursorIcon::ResizeVertical,
            };
            if !pointer_over_junction && (resp.hovered() || resp.dragged()) {
                ui.ctx().set_cursor_icon(cursor);
                ui.painter()
                    .rect_filled(r, CornerRadius::ZERO, style.splitter_hover);
            }
            if resp.double_clicked() {
                let metrics = ViewerMetrics { viewer, style };
                let _ = self.dockspace.adjust_splitter(
                    surface,
                    splitter.id,
                    SplitterAdjustment::Equalize { all: false },
                    logical_bounds,
                    self.direction,
                    &metrics,
                );
                self.drain_core_outputs();
            } else if resp.drag_started_by(PointerButton::Primary)
                && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            {
                let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let start_local = to_local_point(origin, avail);
                let cur_local = to_local_point(pos, avail);
                if let Some(fid) = floating_owner {
                    let _ = self.dockspace.bring_floating_to_front(surface, fid);
                }
                let metrics = ViewerMetrics { viewer, style };
                if self
                    .dockspace
                    .begin_splitter_resize(
                        surface,
                        splitter.id,
                        start_local,
                        logical_bounds,
                        self.direction,
                        &metrics,
                    )
                    .is_ok()
                {
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.active_gesture_surface = Some(surface);
                    self.active_floating_move = None;
                    self.active_resize_cursor = Some(cursor);
                    self.drain_core_outputs();
                }
            }
        }

        // 2. Atomic 4-way Junctions register AFTER splitters so they take top hit priority.
        for (idx, junction) in junctions.iter().enumerate() {
            if !junction.operable {
                continue;
            }
            let r = to_egui_rect(junction.hit_bounds, avail);
            let resp = ui.interact(
                r,
                Id::unique(("dockspace_junction", surface.get(), scope_tag, idx)),
                Sense::click_and_drag(),
            );
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::AllScroll);
                ui.painter()
                    .circle_filled(r.center(), 4.5, style.splitter_hover);
            }
            if resp.drag_started_by(PointerButton::Primary)
                && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            {
                let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let start_local = to_local_point(origin, avail);
                let cur_local = to_local_point(pos, avail);
                if let Some(fid) = floating_owner {
                    let _ = self.dockspace.bring_floating_to_front(surface, fid);
                }
                let metrics = ViewerMetrics { viewer, style };
                if self
                    .dockspace
                    .begin_junction_resize(
                        surface,
                        junction.id.clone(),
                        start_local,
                        logical_bounds,
                        self.direction,
                        &metrics,
                    )
                    .is_ok()
                {
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.active_gesture_surface = Some(surface);
                    self.active_floating_move = None;
                    self.active_resize_cursor = Some(CursorIcon::AllScroll);
                    self.drain_core_outputs();
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn render_floating(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        fl: &SolvedFloating,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let outer = to_egui_rect(fl.outer_bounds, avail);
        let clip = to_egui_rect(fl.clip_bounds, avail).intersect(ui.clip_rect());
        let layer_id = LayerId::new(
            Order::Middle,
            Id::unique(("dockspace_float_layer", fl.id.get())),
        );
        let mut fl_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(("dockspace_float", fl.id.get()))
                .layer_id(layer_id)
                .max_rect(outer),
        );
        fl_ui.set_clip_rect(clip.expand(10.0));

        // Elevation shadow + rounded floating frame.
        let shadow_rect = outer.translate(Vec2::new(0.0, 4.0)).expand(3.0);
        fl_ui.painter().rect_filled(
            shadow_rect,
            style.floating_corner_radius,
            style.floating_shadow,
        );
        fl_ui.painter().rect(
            outer,
            style.floating_corner_radius,
            style.pane_bg,
            Stroke::new(style.border_width, style.focused_border_color),
            StrokeKind::Inside,
        );

        // Title bar.
        let title_rect = to_egui_rect(fl.title_bounds, avail);
        fl_ui.painter().rect_filled(
            title_rect,
            style.floating_corner_radius,
            style.floating_title_bg,
        );
        fl_ui.painter().line_segment(
            [title_rect.left_bottom(), title_rect.right_bottom()],
            style.border_stroke(),
        );

        let title = fl
            .title
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                fl.tree
                    .panes
                    .first()
                    .map(|p| viewer.title(p.item).text().to_owned())
            })
            .unwrap_or_else(|| format!("Floating #{}", fl.id.get()));

        let (can_dock_back, can_pop_out, allow_docking) = {
            let policy = self.dockspace.policy();
            (
                policy.allow_docking && !policy.locked,
                policy.allow_multiview && !policy.locked,
                policy.allow_docking,
            )
        };
        let can_close = self.can_close_scope(CloseScope::Root(fl.root), viewer);
        let btn_count =
            usize::from(can_dock_back) + usize::from(can_pop_out) + usize::from(can_close);
        let buttons_w = (btn_count as f32) * (ACTION_BUTTON_WIDTH as f32);

        let drag_rect = Rect::from_min_max(
            title_rect.min,
            Pos2::new(
                (title_rect.max.x - buttons_w).max(title_rect.min.x),
                title_rect.max.y,
            ),
        );
        fl_ui.painter().text(
            Pos2::new(drag_rect.min.x + 10.0, drag_rect.center().y),
            Align2::LEFT_CENTER,
            &title,
            FontId::proportional(13.0),
            style.text_active,
        );

        if !occluded {
            let drag_resp = fl_ui.interact(
                drag_rect,
                Id::unique(("dockspace_float_title", fl.id.get())),
                Sense::click_and_drag(),
            );
            if drag_resp.clicked() || drag_resp.drag_started() {
                let _ = self.dockspace.bring_floating_to_front(surface, fl.id);
            }
            if drag_resp.drag_started_by(PointerButton::Primary)
                && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            {
                let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let start_local = to_local_point(origin, avail);
                let cur_local = to_local_point(pos, avail);
                let alt = ui.ctx().input(|i| i.modifiers.alt);
                if alt && allow_docking {
                    let (grab_offset, size) = self.drag_geometry_for_source(
                        surface,
                        DragSource::Floating(fl.id),
                        start_local,
                    );
                    self.active_drag_title.clone_from(&title);
                    if self
                        .dockspace
                        .begin_drag(
                            DragSource::Floating(fl.id),
                            surface,
                            grab_offset,
                            Some(size),
                        )
                        .is_ok()
                    {
                        self.active_gesture_surface = Some(surface);
                        self.active_floating_move = None;
                        self.active_resize_cursor = None;
                        invalidate_monitor_cache();
                    }
                } else if self
                    .dockspace
                    .begin_floating_move(surface, fl.id, start_local)
                    .is_ok()
                {
                    let metrics = ViewerMetrics { viewer, style };
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.active_gesture_surface = Some(surface);
                    self.active_floating_move = Some((surface, fl.id));
                    self.active_resize_cursor = Some(CursorIcon::Grabbing);
                }
                self.drain_core_outputs();
            }

            // Title bar action buttons: Dock Back, Pop Out, Close (crisp vector icons).
            let mut bx = drag_rect.max.x;
            let mut fl_btn = |icon: ActionIcon, tip: &str| -> bool {
                let r = Rect::from_min_max(
                    Pos2::new(bx, title_rect.min.y),
                    Pos2::new(bx + ACTION_BUTTON_WIDTH as f32, title_rect.max.y),
                );
                bx += ACTION_BUTTON_WIDTH as f32;
                let resp = fl_ui.interact(
                    r,
                    Id::unique(("dockspace_float_btn", fl.id.get(), icon)),
                    Sense::click(),
                );
                if resp.hovered() {
                    fl_ui.painter().rect_filled(
                        r.shrink(2.0),
                        CornerRadius::same(3),
                        style.tab_hover_bg,
                    );
                }
                let color = if resp.hovered() && !occluded {
                    style.text_active
                } else {
                    style.text_inactive
                };
                paint_action_icon(fl_ui.painter(), r.center(), icon, color);
                resp.on_hover_text(tip).clicked()
            };

            if can_dock_back && fl_btn(ActionIcon::DockBack, "Dock back into main workspace") {
                let _ = self.dockspace.dock_floating_back(surface, fl.id, None);
                self.drain_core_outputs();
            }
            if can_pop_out && fl_btn(ActionIcon::PopOut, "Pop out to OS window") {
                let _ =
                    self.dockspace
                        .pop_out(DragSource::Floating(fl.id), None, Some(title.clone()));
                self.drain_core_outputs();
            }
            if can_close && fl_btn(ActionIcon::Close, "Close floating window") {
                let _ = self.request_close_internal(CloseScope::Root(fl.root), viewer);
            }
        }

        // Render floating body tree + its internal splitters & 4-way junctions.
        fl_ui.set_clip_rect(clip);
        self.render_tree(
            surface,
            avail,
            &fl.tree,
            Some(fl.id),
            None,
            occluded,
            &mut fl_ui,
            style,
            viewer,
        );
        if !occluded && !self.dockspace.is_dragging() && !self.dockspace.is_resizing() {
            self.render_splitters_and_junctions_slice(
                surface,
                avail,
                Some(fl.id),
                &fl.tree.splitters,
                &fl.tree.junctions,
                &mut fl_ui,
                style,
                viewer,
            );
        }

        // 8-way edge/corner resize slots.
        if !occluded && !self.dockspace.is_dragging() && !self.dockspace.is_resizing() {
            for slot in &fl.resize_edges {
                if !slot.operable {
                    continue;
                }
                let r = to_egui_rect(slot.hit_bounds, avail);
                let resp = fl_ui.interact(
                    r,
                    Id::unique(("dockspace_float_edge", fl.id.get(), slot.edge)),
                    Sense::click_and_drag(),
                );
                let cursor = match slot.edge {
                    ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::ResizeVertical,
                    ResizeEdge::Left | ResizeEdge::Right => CursorIcon::ResizeHorizontal,
                    ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::ResizeNwSe,
                    ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::ResizeNeSw,
                };
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(cursor);
                }
                if resp.drag_started_by(PointerButton::Primary)
                    && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
                {
                    let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    let start_local = to_local_point(origin, avail);
                    let cur_local = to_local_point(pos, avail);
                    let _ = self.dockspace.bring_floating_to_front(surface, fl.id);
                    if self
                        .dockspace
                        .begin_floating_resize(surface, fl.id, slot.edge, start_local)
                        .is_ok()
                    {
                        let metrics = ViewerMetrics { viewer, style };
                        let _ = self.dockspace.update_resize(cur_local, &metrics);
                        self.active_gesture_surface = Some(surface);
                        self.active_floating_move = None;
                        self.active_resize_cursor = Some(cursor);
                        self.drain_core_outputs();
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_overflow_menu(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        solved: &SurfaceLayout,
        popup_wheel_y: f32,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let Some(menu_state) = self.overflow_menu.clone() else {
            if self
                .last_overflow_menu_rect
                .is_some_and(|(s, _)| s == surface)
            {
                self.last_overflow_menu_rect = None;
            }
            return;
        };
        if menu_state.surface != surface {
            return;
        }
        let Some(tabs) = solved.all_tabs().find(|t| t.node == menu_state.tabs_node) else {
            self.overflow_menu = None;
            self.last_overflow_menu_rect = None;
            return;
        };
        let popup_plane = LogicalRect::new(
            0.0,
            0.0,
            f64::from(avail.width()).max(1.0),
            f64::from(avail.height()).max(1.0),
        )
        .unwrap_or(solved.bounds);
        let mut menu = SolvedPopupMenu::solve_in_direction(
            menu_state.anchor,
            popup_plane,
            &tabs.members,
            26.0,
            220.0,
            260.0,
            4.0,
            menu_state.scroll_offset,
            self.direction,
        );
        let bounds = to_egui_rect(menu.bounds, avail);
        self.last_overflow_menu_rect = Some((surface, bounds));
        // Support mouse-wheel scrolling inside tall overflow menus without leaking scroll to panes below.
        if menu.max_scroll_offset > 0.0 {
            let (in_bounds, raw_wheel_y) = ui.ctx().input(|i| {
                let over = i.pointer.latest_pos().is_some_and(|p| bounds.contains(p));
                (over, i.smooth_scroll_delta.y)
            });
            let wheel_y = if popup_wheel_y.abs() > 0.1 {
                popup_wheel_y
            } else {
                raw_wheel_y
            };
            if in_bounds
                && wheel_y.abs() > 0.1
                && let Some(state) = &mut self.overflow_menu
            {
                let next_offset =
                    (state.scroll_offset - f64::from(wheel_y)).clamp(0.0, menu.max_scroll_offset);
                if (next_offset - state.scroll_offset).abs() > 0.01 {
                    state.scroll_offset = next_offset;
                    menu = SolvedPopupMenu::solve_in_direction(
                        menu_state.anchor,
                        popup_plane,
                        &tabs.members,
                        26.0,
                        220.0,
                        260.0,
                        4.0,
                        next_offset,
                        self.direction,
                    );
                }
            }
        }
        let mut clicked_row: Option<TabKey> = None;
        egui::Area::new(Id::unique("dockspace_overflow_menu"))
            .order(Order::Foreground)
            .fixed_pos(bounds.min)
            .constrain(false)
            .show(ui.ctx(), |popup_ui| {
                popup_ui.set_clip_rect(bounds);
                let _ = popup_ui.allocate_exact_size(bounds.size(), Sense::hover());
                popup_ui.painter().rect(
                    bounds,
                    CornerRadius::same(6),
                    style.tab_active_bg,
                    Stroke::new(1.0, style.focused_border_color),
                    StrokeKind::Inside,
                );
                for row in &menu.rows {
                    let Some(vis) = row.visible_bounds else {
                        continue;
                    };
                    let r = to_egui_rect(vis, avail);
                    let resp = popup_ui.interact(
                        r,
                        Id::unique(("dockspace_ov_row", row.ordinal)),
                        Sense::click(),
                    );
                    if resp.hovered() || row.selected {
                        popup_ui.painter().rect_filled(
                            r.shrink(2.0),
                            CornerRadius::same(3),
                            style.tab_hover_bg,
                        );
                    }
                    let title = match row.key {
                        TabKey::Item(id) => viewer.title(id).text().to_owned(),
                        TabKey::Layout(_) => tabs
                            .members
                            .iter()
                            .find(|m| m.key == row.key)
                            .and_then(|m| m.layout_title.clone())
                            .unwrap_or_else(|| "Layout".to_owned()),
                    };
                    popup_ui.painter().text(
                        Pos2::new(r.min.x + 8.0, r.center().y),
                        Align2::LEFT_CENTER,
                        title,
                        FontId::proportional(13.0),
                        if row.selected {
                            style.accent
                        } else {
                            style.text_active
                        },
                    );
                    if resp.clicked() {
                        clicked_row = Some(row.key);
                    }
                }
            });
        if let Some(key) = clicked_row {
            let _ = self.dockspace.select_tab(tabs.node, key);
            if let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node)) {
                let revealed = strip.ensure_tab_visible(key);
                self.tab_scroll_offsets.insert(tabs.node, revealed);
            }
            self.overflow_menu = None;
            self.last_overflow_menu_rect = None;
            self.drain_core_outputs();
            return;
        }
        // Close popup if clicked outside (skip the opening press frame itself).
        if menu_state.just_opened {
            if let Some(state) = &mut self.overflow_menu {
                state.just_opened = false;
            }
        } else if ui.ctx().input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !bounds.contains(p))
        }) {
            self.overflow_menu = None;
            self.last_overflow_menu_rect = None;
        }
    }

    fn render_context_menu(
        &mut self,
        surface: SurfaceId,
        solved: &SurfaceLayout,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) {
        let Some(menu) = self.context_menu.clone() else {
            if self
                .last_context_menu_rect
                .is_some_and(|(s, _)| s == surface)
            {
                self.last_context_menu_rect = None;
            }
            return;
        };
        if menu.surface != surface {
            return;
        }
        let visible_keys: Vec<TabKey> = solved
            .all_tabs()
            .find(|t| t.node == menu.tabs_node)
            .map(|t| {
                t.members
                    .iter()
                    .filter(|m| m.visible)
                    .map(|m| m.key)
                    .collect()
            })
            .unwrap_or_default();
        let menu_idx = visible_keys.iter().position(|&k| k == menu.key);
        let other_keys: Vec<TabKey> = visible_keys
            .iter()
            .copied()
            .filter(|&k| {
                k != menu.key
                    && self.can_close_scope(
                        match k {
                            TabKey::Item(id) => CloseScope::Item(id),
                            TabKey::Layout(node) => CloseScope::Node(node),
                        },
                        viewer,
                    )
            })
            .collect();
        let right_keys: Vec<TabKey> = menu_idx
            .map(|idx| {
                visible_keys[idx + 1..]
                    .iter()
                    .copied()
                    .filter(|&k| {
                        self.can_close_scope(
                            match k {
                                TabKey::Item(id) => CloseScope::Item(id),
                                TabKey::Layout(node) => CloseScope::Node(node),
                            },
                            viewer,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let is_floating_tabs = solved
            .all_tabs()
            .find(|t| t.node == menu.tabs_node)
            .is_some_and(|t| t.is_floating);
        let is_zoomed = self.dockspace.zoomed(surface) == Some(ZoomTarget::Node(menu.tabs_node));

        let area_resp = egui::Area::new(Id::unique("dockspace_tab_ctx_menu"))
            .order(Order::Foreground)
            .fixed_pos(menu.pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(165.0);
                    let (allow_float, allow_multiview, allow_docking) = {
                        let policy = self.dockspace.policy();
                        (
                            policy.allow_contained_floating && !policy.locked && !is_floating_tabs,
                            policy.allow_multiview && !policy.locked,
                            policy.allow_docking && !policy.locked,
                        )
                    };
                    if is_pop_out_surface
                        && allow_docking
                        && ui.button("Dock Back to Main Window").clicked()
                    {
                        let _ = self.dockspace.dock_back_to_primary(surface);
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if is_zoomed && ui.button("Unzoom Container").clicked() {
                        let _ = self.dockspace.unzoom(surface);
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if allow_float && ui.button("Float in Window").clicked() {
                        let title = Self::title_for_tab_key(menu.key, viewer);
                        let bounds =
                            LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
                        let _ = self.dockspace.float_source(
                            DragSource::Tab {
                                tabs: menu.tabs_node,
                                key: menu.key,
                            },
                            surface,
                            bounds,
                            Some(title),
                        );
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if allow_multiview
                        && (!is_pop_out_surface || visible_keys.len() > 1)
                        && ui.button("Pop Out to OS Window").clicked()
                    {
                        let title = Self::title_for_tab_key(menu.key, viewer);
                        let _ = self.dockspace.pop_out(
                            DragSource::Tab {
                                tabs: menu.tabs_node,
                                key: menu.key,
                            },
                            None,
                            Some(title),
                        );
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    let scope = match menu.key {
                        TabKey::Item(id) => CloseScope::Item(id),
                        TabKey::Layout(node) => CloseScope::Node(node),
                    };
                    let can_close_self = self.can_close_scope(scope, viewer);
                    if can_close_self || !other_keys.is_empty() || !right_keys.is_empty() {
                        ui.separator();
                    }
                    if can_close_self && ui.button("Close").clicked() {
                        let _ = self.request_close_internal(scope, viewer);
                        self.context_menu = None;
                    }
                    if !other_keys.is_empty() && ui.button("Close Other Tabs").clicked() {
                        for k in other_keys {
                            let s = match k {
                                TabKey::Item(id) => CloseScope::Item(id),
                                TabKey::Layout(node) => CloseScope::Node(node),
                            };
                            let _ = self.request_close_internal(s, viewer);
                        }
                        self.context_menu = None;
                    }
                    if !right_keys.is_empty() && ui.button("Close Tabs to the Right").clicked() {
                        for k in right_keys {
                            let s = match k {
                                TabKey::Item(id) => CloseScope::Item(id),
                                TabKey::Layout(node) => CloseScope::Node(node),
                            };
                            let _ = self.request_close_internal(s, viewer);
                        }
                        self.context_menu = None;
                    }
                });
            });
        let menu_rect = area_resp.response.rect;
        if self.context_menu.is_some() {
            self.last_context_menu_rect = Some((surface, menu_rect));
        } else {
            self.last_context_menu_rect = None;
        }
        if ui.ctx().input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !menu_rect.contains(p))
        }) {
            self.context_menu = None;
            self.last_context_menu_rect = None;
        }
    }

    fn render_overlay(
        &self,
        surface: SurfaceId,
        avail: Rect,
        overlay: &SolvedOverlay,
        ui: &Ui,
        style: &EguiDockStyle,
    ) {
        let painter = ui.ctx().layer_painter(LayerId::new(
            Order::Foreground,
            Id::unique(("dockspace_overlay", surface.get())),
        ));

        if let Some(preview) = overlay.drop_preview {
            let r = to_egui_rect(preview, avail);
            painter.rect(
                r.shrink(1.0),
                CornerRadius::same(4),
                style.drop_preview_fill,
                Stroke::new(2.0, style.accent),
                StrokeKind::Inside,
            );
        }

        if let Some(gap) = overlay.tab_gap {
            let gap_x = self
                .last_tab_strips
                .get(&(surface, gap.tabs_node))
                .and_then(|strip| {
                    if strip.tabs.is_empty() {
                        return Some(strip.viewport.x());
                    }
                    match self.direction {
                        LayoutDirection::Ltr => {
                            if gap.index < strip.tabs.len() {
                                Some(strip.tabs[gap.index].full_bounds.x())
                            } else {
                                strip.tabs.last().map(|t| t.full_bounds.max().x())
                            }
                        }
                        LayoutDirection::Rtl => {
                            if gap.index < strip.tabs.len() {
                                Some(strip.tabs[gap.index].full_bounds.max().x())
                            } else {
                                strip.tabs.last().map(|t| t.full_bounds.x())
                            }
                        }
                    }
                })
                .unwrap_or_else(|| gap.header_bounds.x() + (gap.index as f64) * 110.0);
            let clamped_x = gap_x.clamp(
                gap.header_bounds.x(),
                (gap.header_bounds.max().x() - 3.0).max(gap.header_bounds.x()),
            );
            let bar_h = (gap.header_bounds.height() - 6.0).max(10.0);
            let bar_rect = LogicalRect::new(
                clamped_x,
                gap.header_bounds.y() + (gap.header_bounds.height() - bar_h) * 0.5,
                3.0,
                bar_h,
            )
            .unwrap_or(gap.header_bounds);
            let r = to_egui_rect(bar_rect, avail);
            painter.rect_filled(r, CornerRadius::same(1), style.accent);
        }

        if let Some(float_bounds) = overlay.floating_preview {
            let r = to_egui_rect(float_bounds, avail);
            painter.rect(
                r,
                style.floating_corner_radius,
                style.float_preview_fill,
                Stroke::new(2.0, style.float_preview_stroke),
                StrokeKind::Inside,
            );
            let title = if self.active_drag_title.is_empty() {
                "Floating Panel"
            } else {
                &self.active_drag_title
            };
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(14.0),
                style.text_active,
            );
        }

        for cluster in &overlay.guide_clusters {
            if matches!(cluster.scope, GuideClusterScope::LocalNode(_))
                && !cluster.buttons.is_empty()
            {
                let mut hull = to_egui_rect(cluster.buttons[0].bounds, avail);
                for b in &cluster.buttons[1..] {
                    hull = hull.union(to_egui_rect(b.bounds, avail));
                }
                painter.rect(
                    hull.expand(6.0),
                    CornerRadius::same(8),
                    Color32::from_rgba_unmultiplied(
                        style.tab_bar_bg.r(),
                        style.tab_bar_bg.g(),
                        style.tab_bar_bg.b(),
                        200,
                    ),
                    style.border_stroke(),
                    StrokeKind::Inside,
                );
            }
            for btn in &cluster.buttons {
                paint_guide_button(&painter, avail, btn, style);
            }
        }
    }

    fn arm_drag(&mut self, surface: SurfaceId, source: DragSource, start_pos: Pos2, title: String) {
        let items = match source {
            DragSource::Tab { key, .. } => self.scope_items(match key {
                TabKey::Item(id) => CloseScope::Item(id),
                TabKey::Layout(node) => CloseScope::Node(node),
            }),
            DragSource::Tabs(node) | DragSource::Pane(node) => self.dockspace.items_in_node(node),
            DragSource::Root(_) | DragSource::Floating(_) => return,
        };
        if items.is_empty()
            || !items
                .iter()
                .all(|&id| self.dockspace.policy().can_drag_item(id))
        {
            return;
        }
        self.pending_drag = Some(PendingDrag {
            surface,
            source,
            start_pos,
            title,
        });
        self.active_gesture_surface = Some(surface);
    }

    fn drag_geometry_for_source(
        &self,
        surface: SurfaceId,
        source: DragSource,
        local_pos: LogicalPoint,
    ) -> (LogicalPoint, (f64, f64)) {
        let bounds = self
            .last_layouts
            .get(&surface)
            .and_then(|layout| match source {
                DragSource::Floating(id) => layout
                    .contained
                    .iter()
                    .find(|f| f.id == id)
                    .map(|f| f.outer_bounds),
                DragSource::Tab { tabs, .. } | DragSource::Tabs(tabs) => {
                    layout.all_tabs().find(|t| t.node == tabs).map(|t| t.bounds)
                }
                DragSource::Pane(node) => layout.node_bounds(node),
                DragSource::Root(_) => None,
            });
        let (w, h) = bounds.map_or((440.0, 320.0), |r| {
            (
                r.width().clamp(280.0, 640.0),
                r.height().clamp(200.0, 480.0),
            )
        });
        let grab = bounds.map_or_else(
            || LogicalPoint::new(24.0, 14.0).unwrap_or(LogicalPoint::ZERO),
            |r| {
                let gx = (local_pos.x() - r.x()).clamp(16.0, (w - 16.0).max(16.0));
                let gy = (local_pos.y() - r.y()).clamp(8.0, 28.0);
                LogicalPoint::new(gx, gy).unwrap_or(LogicalPoint::ZERO)
            },
        );
        (grab, (w, h))
    }

    fn title_for_tab_key(key: TabKey, viewer: &mut impl PaneViewer) -> String {
        match key {
            TabKey::Item(id) => viewer.title(id).text().to_owned(),
            TabKey::Layout(node) => format!("Group {}", node.get()),
        }
    }

    fn title_for_floating(&self, fid: FloatingId, viewer: &mut impl PaneViewer) -> String {
        for layout in self.last_layouts.values() {
            if let Some(fl) = layout.contained.iter().find(|f| f.id == fid) {
                if let Some(t) = fl.title.as_deref().filter(|t| !t.is_empty()) {
                    return t.to_owned();
                }
                if let Some(pane) = fl.tree.panes.first() {
                    return viewer.title(pane.item).text().to_owned();
                }
            }
        }
        format!("Floating #{}", fid.get())
    }
}

fn paint_guide_button(
    painter: &Painter,
    avail: Rect,
    btn: &DropGuideButton,
    style: &EguiDockStyle,
) {
    let r = to_egui_rect(btn.bounds, avail);
    let bg = if btn.active {
        style.guide_hover_bg
    } else {
        style.guide_bg
    };
    let stroke = if btn.active {
        Stroke::new(1.5, Color32::WHITE)
    } else {
        Stroke::new(1.0, style.border_color)
    };
    painter.rect(r, CornerRadius::same(5), bg, stroke, StrokeKind::Inside);

    // Draw crisp geometric directional preview glyph inside each compass button.
    let inner = r.shrink((r.width().min(r.height()) * 0.24).clamp(4.0, 7.0));
    let fg = if btn.active {
        Color32::WHITE
    } else {
        style.accent
    };
    painter.rect_stroke(
        inner,
        CornerRadius::same(2),
        Stroke::new(1.0, fg),
        StrokeKind::Inside,
    );
    let fill = match btn.zone {
        DropZone::Center => inner.shrink(2.0),
        DropZone::Left => Rect::from_min_max(inner.min, Pos2::new(inner.center().x, inner.max.y)),
        DropZone::Right => Rect::from_min_max(Pos2::new(inner.center().x, inner.min.y), inner.max),
        DropZone::Top => Rect::from_min_max(inner.min, Pos2::new(inner.max.x, inner.center().y)),
        DropZone::Bottom => Rect::from_min_max(Pos2::new(inner.min.x, inner.center().y), inner.max),
    };
    painter.rect_filled(fill, CornerRadius::same(1), fg);
}

#[must_use]
fn to_egui_rect(r: LogicalRect, origin: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(origin.min.x + r.x() as f32, origin.min.y + r.y() as f32),
        Vec2::new(r.width() as f32, r.height() as f32),
    )
}

#[must_use]
fn to_egui_pos(p: LogicalPoint, origin: Rect) -> Pos2 {
    Pos2::new(origin.min.x + p.x() as f32, origin.min.y + p.y() as f32)
}

#[must_use]
fn to_local_point(pos: Pos2, origin: Rect) -> LogicalPoint {
    LogicalPoint::new(
        f64::from(pos.x - origin.min.x),
        f64::from(pos.y - origin.min.y),
    )
    .unwrap_or(LogicalPoint::ZERO)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ActionIcon {
    Float,
    PopOut,
    Zoom,
    Unzoom,
    DockBack,
    Close,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    ChevronUp,
}

/// Paints crisp font-independent geometric chrome icons (zero tofu boxes on any OS/font/DPI).
fn paint_action_icon(painter: &Painter, c: Pos2, icon: ActionIcon, color: Color32) {
    let s = Stroke::new(1.3, color);
    match icon {
        ActionIcon::Close => {
            let d = 3.5;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                s,
            );
        }
        ActionIcon::Float => {
            // Two overlapping rounded frames representing contained floating window.
            let back = Rect::from_min_max(
                Pos2::new(c.x - 1.5, c.y - 4.5),
                Pos2::new(c.x + 4.5, c.y + 1.5),
            );
            let front = Rect::from_min_max(
                Pos2::new(c.x - 4.5, c.y - 1.5),
                Pos2::new(c.x + 1.5, c.y + 4.5),
            );
            painter.rect_stroke(back, CornerRadius::same(1), s, StrokeKind::Inside);
            painter.rect_stroke(front, CornerRadius::same(1), s, StrokeKind::Inside);
        }
        ActionIcon::PopOut => {
            // Open frame with diagonal arrow pointing out top-right.
            let x0 = c.x - 4.0;
            let y0 = c.y - 4.0;
            let x1 = c.x + 4.0;
            let y1 = c.y + 4.0;
            painter.line_segment([Pos2::new(c.x - 0.5, y0), Pos2::new(x0, y0)], s);
            painter.line_segment([Pos2::new(x0, y0), Pos2::new(x0, y1)], s);
            painter.line_segment([Pos2::new(x0, y1), Pos2::new(x1, y1)], s);
            painter.line_segment([Pos2::new(x1, y1), Pos2::new(x1, c.y + 0.5)], s);
            painter.line_segment([Pos2::new(c.x - 0.5, c.y + 0.5), Pos2::new(x1, y0)], s);
            painter.line_segment([Pos2::new(x1 - 3.2, y0), Pos2::new(x1, y0)], s);
            painter.line_segment([Pos2::new(x1, y0), Pos2::new(x1, y0 + 3.2)], s);
        }
        ActionIcon::Zoom => {
            // Two outward corner brackets (top-right and bottom-left).
            let d = 4.0;
            let arm = 3.2;
            painter.line_segment(
                [
                    Pos2::new(c.x + d - arm, c.y - d),
                    Pos2::new(c.x + d, c.y - d),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + d, c.y - d),
                    Pos2::new(c.x + d, c.y - d + arm),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - d, c.y + d - arm),
                    Pos2::new(c.x - d, c.y + d),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - d, c.y + d),
                    Pos2::new(c.x - d + arm, c.y + d),
                ],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)],
                s,
            );
        }
        ActionIcon::Unzoom => {
            // Compact inner square indicating restore from zoom.
            let r = Rect::from_center_size(c, Vec2::splat(6.5));
            painter.rect_stroke(r, CornerRadius::same(1), s, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.min.x, r.min.y + 2.0),
                    Pos2::new(r.max.x, r.min.y + 2.0),
                ],
                s,
            );
        }
        ActionIcon::DockBack => {
            // Return-to-dock arrow pointing left into a sidebar frame.
            let x0 = c.x - 4.0;
            let x1 = c.x + 4.0;
            painter.line_segment([Pos2::new(x0, c.y - 4.0), Pos2::new(x0, c.y + 4.0)], s);
            painter.line_segment([Pos2::new(x1, c.y), Pos2::new(x0 + 2.0, c.y)], s);
            painter.line_segment(
                [Pos2::new(x0 + 4.5, c.y - 2.5), Pos2::new(x0 + 2.0, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(x0 + 4.5, c.y + 2.5), Pos2::new(x0 + 2.0, c.y)],
                s,
            );
        }
        ActionIcon::ChevronLeft => {
            painter.line_segment(
                [Pos2::new(c.x + 1.8, c.y - 3.2), Pos2::new(c.x - 1.8, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - 1.8, c.y), Pos2::new(c.x + 1.8, c.y + 3.2)],
                s,
            );
        }
        ActionIcon::ChevronRight => {
            painter.line_segment(
                [Pos2::new(c.x - 1.8, c.y - 3.2), Pos2::new(c.x + 1.8, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + 1.8, c.y), Pos2::new(c.x - 1.8, c.y + 3.2)],
                s,
            );
        }
        ActionIcon::ChevronDown => {
            painter.line_segment(
                [Pos2::new(c.x - 3.2, c.y - 1.5), Pos2::new(c.x, c.y + 1.8)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y + 1.8), Pos2::new(c.x + 3.2, c.y - 1.5)],
                s,
            );
        }
        ActionIcon::ChevronUp => {
            painter.line_segment(
                [Pos2::new(c.x - 3.2, c.y + 1.5), Pos2::new(c.x, c.y - 1.8)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y - 1.8), Pos2::new(c.x + 3.2, c.y + 1.5)],
                s,
            );
        }
    }
}

/// Convenience helper returning the primary surface ID ([`MAIN_SURFACE`]).
#[must_use]
pub const fn main_surface() -> SurfaceId {
    MAIN_SURFACE
}
