//! Central [`EguiDockWorkspace`] controller bridging `dockspace` core, `dockspace_chrome`,
//! `egui` immediate-mode rendering, and optional `dockspace_os` native multiview.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dockspace::{
    Axis, ChromeInsets, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseResolution,
    CloseScope, CloseToken, ContainerChromeKind, ContainerChromeQuery, DesktopDragInput,
    DockEffect, DockError, DockEvent, DockLayout, DockPolicy, DockSide, Dockspace, DragModifiers,
    DragSource, DragUpdate, DropGuideButton, ExternalDropTarget, FloatingChromeQuery, FloatingId,
    GuideClusterScope, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics, LogicalPoint,
    LogicalRect, MAIN_SURFACE, NodeId, PaneSizing, PhysicalRect, ResizeEdge, SolvedEdgeDock,
    SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs, SolvedTree,
    SplitterAdjustment, SurfaceId, SurfaceKind, SurfaceLayout, TabDropSlot, TabKey,
    ViewportPlacement, ViewportWindowState, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionPreference, MotionSettings};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripHit};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, Event, FontId, Id, Key, LayerId, Layout,
    Modifiers, Order, Painter, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, ViewportCommand, ViewportId,
};

use crate::multiview::{
    InitialPopOutPlacement, PopOutCloseBehavior, invalidate_monitor_cache, placement_to_egui_rect,
    pop_out_viewport_builder, provisional_viewport_builder, surface_viewport_id_for,
    viewport_placement_from_egui,
};
#[cfg(feature = "native-multiview")]
use crate::multiview::{
    NativePlacementResult, NativeViewportHandles, NoNativeHandles, TrackedSurfaceRect,
    configure_provisional_native, move_window_native, native_viewport_placement,
    sample_desktop_drag, set_window_visible_native,
};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;

const DRAG_THRESHOLD_PT: f32 = 5.0;
const ACTION_BUTTON_WIDTH: f64 = 20.0;
static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
enum Gesture {
    #[default]
    Idle,
    Armed(PendingDrag),
    Drag {
        surface: SurfaceId,
        title: String,
    },
    Resize {
        surface: SurfaceId,
        cursor: CursorIcon,
        moving: Option<FloatingId>,
    },
    External {
        surface: SurfaceId,
        target: Option<ExternalDropTarget>,
    },
}

impl Gesture {
    fn surface(&self) -> Option<SurfaceId> {
        match *self {
            Self::Idle => None,
            Self::Armed(ref pending) => Some(pending.surface),
            Self::Drag { surface, .. }
            | Self::Resize { surface, .. }
            | Self::External { surface, .. } => Some(surface),
        }
    }

    const fn blocks_widgets(&self) -> bool {
        matches!(
            self,
            Self::Drag { .. } | Self::Resize { .. } | Self::External { .. }
        )
    }
}

#[derive(Clone, Copy)]
struct SurfaceMount {
    viewport: Option<ViewportId>,
    rect: Rect,
    clip: Rect,
    layer: LayerId,
    #[cfg(feature = "native-multiview")]
    pixels_per_point: f32,
    #[cfg(feature = "native-multiview")]
    focused: bool,
}

struct PointerSample {
    pos: Option<Pos2>,
    released: bool,
    down: bool,
    gone: bool,
    modifiers: Modifiers,
}

impl PointerSample {
    fn read(ctx: &Context) -> Self {
        ctx.input(|input| {
            let release = input.events.iter().rev().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } => Some((*pos, *modifiers)),
                _ => None,
            });
            Self {
                pos: release
                    .map(|(pos, _)| pos)
                    .or_else(|| input.pointer.latest_pos()),
                released: release.is_some(),
                down: input.pointer.primary_down(),
                gone: input.pointer.latest_pos().is_none()
                    && input
                        .events
                        .iter()
                        .any(|event| matches!(event, Event::PointerGone)),
                modifiers: release.map_or(input.modifiers, |(_, mods)| mods),
            }
        })
    }
}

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
    #[cfg(feature = "native-multiview")]
    native_configured: bool,
}

struct TabBar {
    strip: SolvedTabStrip,
    labels: BTreeMap<TabKey, String>,
    actions: TabBarActions,
}

#[derive(Clone, Copy)]
struct TabBarActions {
    collapse: Option<(DockSide, DockSide)>,
    dock_back: bool,
    float: bool,
    pop_out: bool,
    zoom: Option<ActionIcon>,
}

impl TabBarActions {
    fn width(self, header: LogicalRect) -> f64 {
        let count = usize::from(self.collapse.is_some())
            + usize::from(self.dock_back)
            + usize::from(self.float)
            + usize::from(self.pop_out)
            + usize::from(self.zoom.is_some());
        let width = count as f64 * ACTION_BUTTON_WIDTH;
        if header.width() > width + 40.0 {
            width
        } else {
            0.0
        }
    }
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
    instance_id: u64,
    id_salt: Option<Id>,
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
    surface_mounts: BTreeMap<SurfaceId, SurfaceMount>,
    floating_layers: BTreeMap<SurfaceId, Vec<LayerId>>,
    last_tab_strips: BTreeMap<(SurfaceId, NodeId), SolvedTabStrip>,
    initial_pop_out_placements: BTreeMap<SurfaceId, InitialPopOutPlacement>,
    pending_placement_updates: BTreeMap<SurfaceId, ViewportPlacement>,
    pop_out_titles: BTreeMap<SurfaceId, String>,
    provisional: Option<ProvisionalViewportState>,
    gesture: Gesture,
    overflow_menu: Option<OverflowMenuState>,
    last_overflow_menu_rect: Option<(SurfaceId, Rect)>,
    context_menu: Option<TabContextMenuState>,
    last_context_menu_rect: Option<(SurfaceId, Rect)>,
    pending_activate_surfaces: Vec<SurfaceId>,
    host_effects: Option<Vec<DockEffect>>,
    native_tear_off_available: bool,
    render_pass: Option<(Context, ViewportId, u64)>,
    rendered_items: BTreeSet<ItemId>,
    drained_events: Vec<DockEvent>,
    desktop_drag_sampler: Option<DesktopDragSampler>,
}

impl EguiDockWorkspace {
    /// Creates a new [`EguiDockWorkspace`] initialized with `layout` and `policy`.
    pub fn new(layout: DockLayout, policy: DockPolicy) -> Result<Self, DockError> {
        let mut dockspace = Dockspace::from_layout(layout, policy)?;
        dockspace.emit_open_pop_out_effects();
        Ok(Self {
            dockspace,
            instance_id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            id_salt: None,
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
            surface_mounts: BTreeMap::new(),
            floating_layers: BTreeMap::new(),
            last_tab_strips: BTreeMap::new(),
            initial_pop_out_placements: BTreeMap::new(),
            pending_placement_updates: BTreeMap::new(),
            pop_out_titles: BTreeMap::new(),
            provisional: None,
            gesture: Gesture::Idle,
            overflow_menu: None,
            last_overflow_menu_rect: None,
            context_menu: None,
            last_context_menu_rect: None,
            pending_activate_surfaces: Vec::new(),
            host_effects: Some(Vec::new()),
            native_tear_off_available: false,
            render_pass: None,
            rendered_items: BTreeSet::new(),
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
        if let Some(viewport) = self
            .surface_mounts
            .get(&surface)
            .and_then(|mount| mount.viewport)
        {
            return viewport;
        }
        let primary = self.dockspace.primary_surface();
        let id = surface_viewport_id_for(self.instance_id, surface, primary);
        match self.id_salt {
            Some(salt) if surface != primary => ViewportId::from_hash_of((id, salt)),
            _ => id,
        }
    }

    fn widget_id(&self, salt: impl Hash + std::fmt::Debug) -> Id {
        Id::unique(("dockspace_workspace", self.instance_id, self.id_salt, salt))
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

    /// Returns pending deferred close approval plans awaiting user confirmation.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        self.dockspace.pending_close_plans()
    }

    /// Resolves a pending [`CloseToken`], rechecking the live scope against `viewer` before approval.
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> CloseResolution {
        let approve = decision == CloseDecision::Approve
            && self.dockspace.is_close_token_valid(token)
            && self.pending_close_plans().iter().any(|plan| {
                plan.pending_items.iter().any(|item| item.token == token)
                    && self.can_close_scope(plan.scope, viewer)
            });
        let decision = if approve {
            CloseDecision::Approve
        } else {
            CloseDecision::Veto
        };
        let res = self.dockspace.resolve_close(token, decision);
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

    /// Returns whether the most recently rendered host and platform support native tear-off.
    #[must_use]
    pub const fn supports_live_tear_off(&self) -> bool {
        self.native_tear_off_available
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
        self.reset_interaction();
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
        self.reset_interaction();
        Ok(report)
    }

    /// Resets the workspace layout atomically.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        self.dockspace.reset_layout(layout)?;
        self.reset_interaction();
        Ok(())
    }

    fn reset_interaction(&mut self) {
        self.gesture = Gesture::Idle;
        self.overflow_menu = None;
        self.last_overflow_menu_rect = None;
        self.context_menu = None;
        self.last_context_menu_rect = None;
        self.last_layouts.clear();
        self.last_tab_strips.clear();
        self.tab_scroll_offsets.clear();
        self.focused_nodes.clear();
        invalidate_monitor_cache();
        self.drain_core_outputs();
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
        if loc.surface != surface || !loc.visible {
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
        self.arm_drag(surface, source, pointer_pos, title.into())
    }

    /// Starts an external data drag overlay (for example, dragging a file from a project tree onto
    /// `dockspace` 5-way drop guides without mutating workspace topology).
    pub fn begin_external_drag(
        &mut self,
        surface: SurfaceId,
        _title: impl Into<String>,
    ) -> Result<(), DockError> {
        if self.dockspace.surface_kind(surface).is_none() {
            return Err(DockError::UnknownSurface(surface));
        }
        let _ = self.cancel_active_gestures();
        self.gesture = Gesture::External {
            surface,
            target: None,
        };
        Ok(())
    }

    /// Returns whether an external data drag overlay is currently active.
    #[must_use]
    pub const fn is_external_dragging(&self) -> bool {
        matches!(self.gesture, Gesture::External { .. })
    }

    /// Returns the most recently resolved [`ExternalDropTarget`] during an external drag.
    #[must_use]
    pub const fn last_external_drop_target(&self) -> Option<ExternalDropTarget> {
        match self.gesture {
            Gesture::External { target, .. } => target,
            _ => None,
        }
    }

    /// Ends an active external data drag overlay and returns the final resolved drop target.
    pub fn finish_external_drag(&mut self) -> Option<ExternalDropTarget> {
        if !self.is_external_dragging() {
            return None;
        }
        self.gesture = Gesture::Idle;
        let target = self.dockspace.clear_external_drag();
        self.drain_core_outputs();
        target
    }

    /// Cancels any active drag, resize, or external drag gesture cleanly.
    pub fn cancel_active_gestures(&mut self) -> bool {
        let cancelled = !matches!(self.gesture, Gesture::Idle)
            || self.dockspace.is_dragging()
            || self.dockspace.is_resizing();
        self.gesture = Gesture::Idle;
        self.dockspace.cancel_all_gestures();
        invalidate_monitor_cache();
        if cancelled {
            self.drain_core_outputs();
        }
        cancelled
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
        self.begin_render_pass(&ctx);
        self.drain_core_outputs();
        #[cfg(feature = "native-multiview")]
        self.set_native_tear_off_available(handles.filter(|_| !ctx.embed_viewports()), &ctx);
        self.render_surface_internal(
            self.dockspace.primary_surface(),
            Some(ctx.viewport_id()),
            ui,
            viewer,
            #[cfg(feature = "native-multiview")]
            handles,
        );
        for sid in self.dockspace.surfaces() {
            if self.dockspace.surface_kind(sid) != Some(SurfaceKind::PopOut) {
                continue;
            }
            let vid = self.viewport_id(sid);
            let title = self
                .pop_out_titles
                .get(&sid)
                .cloned()
                .unwrap_or_else(|| format!("Window {}", sid.get()));
            let initial_placement = self.initial_pop_out_placements.remove(&sid);
            let builder =
                pop_out_viewport_builder(&title, initial_placement, ctx.pixels_per_point());
            ctx.show_viewport_immediate(vid, builder, |pop_ui, class| {
                let embedded = class == egui::ViewportClass::EmbeddedWindow;
                if embedded {
                    self.pending_placement_updates.remove(&sid);
                    self.render_embedded_header(sid, pop_ui, viewer);
                } else {
                    self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                    if !self.apply_pending_pop_out_placement(sid, vid, pop_ui.ctx()) {
                        self.record_pop_out_placement(
                            sid,
                            vid,
                            pop_ui.ctx(),
                            #[cfg(feature = "native-multiview")]
                            handles,
                        );
                    }
                }
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        (!embedded).then_some(vid),
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                }
            });
        }

        if let Some(prov) = self.provisional.clone() {
            let prov_vid = self.viewport_id(prov.surface);
            if ctx.embed_viewports() {
                if prov.visible {
                    ctx.show_viewport_immediate(
                        prov_vid,
                        provisional_viewport_builder(
                            prov.bounds,
                            &prov.title,
                            true,
                            ctx.pixels_per_point(),
                        ),
                        |ghost_ui, _| self.render_provisional(&prov, ghost_ui, viewer),
                    );
                }
            } else {
                let builder = provisional_viewport_builder(
                    prov.bounds,
                    &prov.title,
                    prov.visible,
                    ctx.pixels_per_point(),
                );
                ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, class| {
                    #[cfg(feature = "native-multiview")]
                    if class != egui::ViewportClass::EmbeddedWindow
                        && let Some(handles) = handles
                        && let Some(state) = &mut self.provisional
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
                    let _ = class;
                    self.render_provisional(&prov, ghost_ui, viewer);
                });
            }
        }

        for sid in std::mem::take(&mut self.pending_activate_surfaces) {
            ctx.send_viewport_cmd_to(self.viewport_id(sid), ViewportCommand::Focus);
        }
    }

    fn begin_render_pass(&mut self, ctx: &Context) {
        let viewport = ctx.viewport_id();
        let pass = ctx.cumulative_pass_nr();
        if !self.render_pass.as_ref().is_some_and(
            |(previous_ctx, previous_viewport, previous_pass)| {
                previous_ctx == ctx && *previous_viewport == viewport && *previous_pass == pass
            },
        ) {
            self.rendered_items.clear();
            self.render_pass = Some((ctx.clone(), viewport, pass));
        }
    }

    #[cfg(feature = "native-multiview")]
    fn set_native_tear_off_available(
        &mut self,
        handles: Option<&impl NativeViewportHandles>,
        ctx: &Context,
    ) {
        let available =
            handles.is_some_and(|handles| native_tear_off_available(handles, ctx.viewport_id()));
        if self.native_tear_off_available != available {
            self.native_tear_off_available = available;
            ctx.request_repaint();
        }
    }

    fn render_provisional(
        &mut self,
        prov: &ProvisionalViewportState,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) {
        if !prov.visible
            || prov
                .preview_item
                .is_some_and(|item| !self.rendered_items.insert(item))
        {
            return;
        }
        let style = self.resolve_style(ui.visuals());
        let rect = ui.available_rect_before_wrap();
        let fill = if prov.preview_item.is_some() {
            style.pane_bg
        } else {
            style.float_preview_fill
        };
        ui.painter().rect(
            rect.shrink(1.0),
            style.floating_corner_radius,
            fill,
            Stroke::new(2.0, style.float_preview_stroke),
            StrokeKind::Inside,
        );
        let inner = rect.shrink(2.0);
        let mut content = ui.new_child(
            UiBuilder::new()
                .id_salt(self.widget_id(("provisional", prov.surface)))
                .max_rect(inner)
                .layout(Layout::top_down(egui::Align::Min)),
        );
        content.set_clip_rect(inner.intersect(ui.clip_rect()));
        viewer.provisional_preview_ui(&mut content, &prov.title, prov.preview_item);
    }

    fn render_embedded_header(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) {
        let scope = CloseScope::Surface(surface);
        ui.scope_builder(
            UiBuilder::new().id_salt(self.widget_id(("embedded_header", surface))),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    let policy = self.dockspace.policy();
                    if ui
                        .add_enabled(
                            policy.allow_docking && !policy.locked,
                            egui::Button::new("Dock Back"),
                        )
                        .clicked()
                    {
                        let _ = self.dock_surface_back(surface);
                    } else if ui
                        .add_enabled(
                            self.can_close_scope(scope, viewer),
                            egui::Button::new("Close"),
                        )
                        .clicked()
                    {
                        let _ = self.request_close(scope, viewer);
                    }
                });
                ui.separator();
            },
        );
    }

    /// Cascades close commands after the host has decided not to cancel the primary close.
    ///
    /// Call this only for an accepted shutdown. Standard `eframe` stops all viewports when its
    /// root exits, even without this hook.
    pub fn on_primary_viewport_closing(&mut self, ctx: &Context) {
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.close_all_pop_out_viewports(ctx);
        }
    }

    /// Sends `ViewportCommand::Close` to every open pop-out and provisional OS viewport.
    pub fn close_all_pop_out_viewports(&mut self, ctx: &Context) {
        let provisional = self
            .provisional
            .as_ref()
            .map(|prov| self.viewport_id(prov.surface));
        let _ = self.cancel_active_gestures();
        for sid in self.dockspace.surfaces() {
            if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                ctx.send_viewport_cmd_to(self.viewport_id(sid), ViewportCommand::Close);
            }
        }
        if let Some(viewport) = provisional {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Close);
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
        self.begin_render_pass(ui.ctx());
        self.drain_core_outputs();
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
        self.host_effects
            .as_mut()
            .map_or_else(Vec::new, std::mem::take)
    }

    fn resolve_style(&self, visuals: &egui::Visuals) -> EguiDockStyle {
        self.style_override
            .clone()
            .unwrap_or_else(|| EguiDockStyle::from_visuals(visuals))
    }

    fn drain_core_outputs(&mut self) {
        self.drained_events.extend(self.dockspace.drain_events());
        for effect in self.dockspace.drain_effects() {
            if let Some(effects) = &mut self.host_effects {
                effects.push(effect.clone());
            }
            match effect {
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    self.initial_pop_out_placements.insert(
                        surface,
                        placement.map_or(
                            InitialPopOutPlacement::DefaultSize,
                            InitialPopOutPlacement::Saved,
                        ),
                    );
                    self.set_pop_out_title(surface, title);
                }
                DockEffect::CloseSurface { surface } => {
                    self.last_layouts.remove(&surface);
                    self.surface_mounts.remove(&surface);
                    self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
                    self.pending_activate_surfaces.retain(|sid| *sid != surface);
                    self.pop_out_titles.remove(&surface);
                    self.initial_pop_out_placements.remove(&surface);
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
                    self.provisional = Some(ProvisionalViewportState {
                        surface,
                        bounds,
                        title: title.unwrap_or_else(|| match &self.gesture {
                            Gesture::Drag { title, .. } => title.clone(),
                            _ => String::new(),
                        }),
                        preview_item: self.provisional_preview_item(),
                        visible: true,
                        #[cfg(feature = "native-multiview")]
                        native_configured: false,
                    });
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.bounds = bounds;
                    }
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    if let Some(initial) = self.initial_pop_out_placements.get_mut(&surface) {
                        *initial = InitialPopOutPlacement::Saved(placement);
                    } else {
                        self.pending_placement_updates.insert(surface, placement);
                    }
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    self.set_pop_out_title(surface, title);
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    if let Some(prov) = &mut self.provisional
                        && prov.surface == surface
                    {
                        prov.visible = visible;
                    }
                }
                DockEffect::SetSurfacePassthrough { .. } => {}
                DockEffect::ActivateSurface { surface } => {
                    self.queue_managed_focus(surface);
                }
                DockEffect::FocusItem { surface, item } => {
                    self.queue_managed_focus(surface);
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
        if (matches!(self.gesture, Gesture::Drag { .. }) && !self.dockspace.is_dragging())
            || (matches!(self.gesture, Gesture::Resize { .. }) && !self.dockspace.is_resizing())
            || self
                .gesture
                .surface()
                .is_some_and(|sid| self.dockspace.surface_kind(sid).is_none())
        {
            self.gesture = Gesture::Idle;
        }
    }

    fn provisional_preview_item(&self) -> Option<ItemId> {
        let items = match self.dockspace.active_drag_source()? {
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => return self.dockspace.is_item_open(item).then_some(item),
            DragSource::Pane(node)
            | DragSource::Tabs(node)
            | DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            } => self.dockspace.items_in_node(node),
            DragSource::Root(root) => self.dockspace.items_in_root(root),
            DragSource::Floating(floating) => {
                let surface = self.gesture.surface()?;
                let root = self.dockspace.floating_root(surface, floating)?;
                self.dockspace.items_in_root(root)
            }
        };
        let mut visible = items
            .into_iter()
            .filter(|item| self.dockspace.is_item_open(*item));
        let first = visible.next()?;
        visible.next().is_none().then_some(first)
    }

    fn set_pop_out_title(&mut self, surface: SurfaceId, title: Option<String>) {
        if let Some(title) = title {
            self.pop_out_titles.insert(surface, title);
        } else {
            self.pop_out_titles.remove(&surface);
        }
    }

    fn queue_managed_focus(&mut self, surface: SurfaceId) {
        if self.host_effects.is_none() && !self.pending_activate_surfaces.contains(&surface) {
            self.pending_activate_surfaces.push(surface);
        }
    }

    fn apply_pending_pop_out_placement(
        &mut self,
        surface: SurfaceId,
        vid: ViewportId,
        ctx: &Context,
    ) -> bool {
        let Some(placement) = self.pending_placement_updates.remove(&surface) else {
            return false;
        };
        let (pos, size, maximized) =
            placement_to_egui_rect(placement, f64::from(ctx.pixels_per_point()).max(0.25));
        let frame_size = ctx.input(|input| {
            let info = input.viewport();
            info.outer_rect
                .zip(info.inner_rect)
                .map_or(Vec2::ZERO, |(outer, inner)| {
                    (outer.size() - inner.size()).max(Vec2::ZERO)
                })
        });
        ctx.send_viewport_cmd_to(vid, ViewportCommand::OuterPosition(pos));
        ctx.send_viewport_cmd_to(
            vid,
            ViewportCommand::InnerSize((size - frame_size).max(Vec2::splat(1.0))),
        );
        ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(maximized));
        true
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
        if placement.state == ViewportWindowState::Maximized
            && let Some(previous) = self.dockspace.surface_viewport_placement(surface)
        {
            placement = ViewportPlacement {
                state: ViewportWindowState::Maximized,
                ..previous
            };
        }
        let _ = self.dockspace.record_viewport_placement(surface, placement);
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
        match self.request_close(CloseScope::Surface(surface), viewer) {
            Ok(CloseOutcome::Closed { .. }) => {}
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
    }

    /// Requests a close using both core policy and the viewer's live close permissions.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        if !self.can_close_scope(scope, viewer) {
            return Ok(CloseOutcome::Vetoed);
        }
        let existing = self
            .pending_close_plans()
            .into_iter()
            .find(|plan| plan.scope == scope);
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(plan) = &outcome
            && existing.is_none_or(|existing| existing.request_id != plan.request_id)
        {
            for approval in &plan.pending_items {
                if let Some(decision) = viewer.on_close_request(approval.item, approval.token) {
                    match self.resolve_close(approval.token, decision, viewer) {
                        CloseResolution::Completed { closed_items, .. } => {
                            return Ok(CloseOutcome::Closed {
                                items: closed_items,
                            });
                        }
                        CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                            return Ok(CloseOutcome::Vetoed);
                        }
                        CloseResolution::Waiting { .. } => {}
                    }
                }
            }
            self.drain_core_outputs();
            return Ok(self
                .pending_close_plans()
                .into_iter()
                .find(|pending| pending.request_id == plan.request_id)
                .map_or(CloseOutcome::Vetoed, CloseOutcome::Pending));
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

    fn render_surface_internal(
        &mut self,
        surface: SurfaceId,
        viewport: Option<ViewportId>,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let ctx = ui.ctx().clone();
        let style = self.resolve_style(ui.visuals());
        let avail = ui.available_rect_before_wrap();
        if avail.width() < 1.0 || avail.height() < 1.0 {
            return;
        }
        self.remember_surface_mount(surface, viewport, ui);
        ui.allocate_rect(avail, Sense::hover());
        ui.painter()
            .rect_filled(avail, CornerRadius::ZERO, style.workspace_bg);

        let now = Duration::from_secs_f64(ctx.input(|i| i.time.max(0.0)));
        let Some(mut solved) = self.solve_layout(surface, avail, now, &style, viewer) else {
            return;
        };
        let mut tab_bars = self.prepare_surface(&solved, ui, &style, viewer);

        let press = pointer_press(&ctx, PointerButton::Primary);
        let lifted = matches!(self.gesture, Gesture::Idle)
            && press
                .and_then(|pos| self.dock_point(surface, pos, &ctx))
                .and_then(|point| {
                    solved
                        .contained
                        .iter()
                        .rev()
                        .find(|fl| fl.clip_bounds.contains(point))
                })
                .is_some_and(|fl| {
                    self.dockspace.bring_floating_to_front(surface, fl.id) == Ok(true)
                });
        let observing_gesture = self.gesture.surface() == Some(surface);
        if observing_gesture {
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
            if self.dockspace.poll_timers(now) {
                self.drain_core_outputs();
                ctx.request_repaint();
            }
            if let Some(deadline) = self.dockspace.next_timer_deadline() {
                ctx.request_repaint_after(deadline.saturating_sub(now));
            }
        }
        if lifted || observing_gesture {
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                return;
            };
            if solved.all_tabs().eq(current.all_tabs()) {
                self.sync_floating_layers(&current, ui);
                self.last_layouts.insert(surface, current.clone());
            } else {
                tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            }
            solved = current;
        }

        let pointer_pos = PointerSample::read(&ctx).pos;
        let interaction_pos = press.or(pointer_pos);
        let top_floating_at_pointer = interaction_pos.and_then(|pos| {
            let point = to_local_point(pos, avail);
            solved
                .contained
                .iter()
                .rev()
                .find(|fl| fl.clip_bounds.contains(point))
                .map(|fl| fl.id)
        });
        let occluded =
            interaction_pos.is_some_and(|pos| self.dock_point(surface, pos, &ctx).is_none());
        let popup_occludes = pointer_pos.is_some_and(|pos| self.popup_covers(surface, pos));

        // Block scroll & zoom gestures from leaking into underlying pane scroll areas during active
        // gestures or when an open popup menu sits under the pointer (preserving wheel delta for
        // tall overflow menus so they scroll cleanly without scrolling panes underneath).
        let mut popup_wheel_y = 0.0_f32;
        if self.gesture.blocks_widgets() {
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

        let version = self.dockspace.version();
        let was_resizing = self.dockspace.is_resizing();
        if let Some(main_tree) = &solved.main {
            self.render_tree_chrome(
                surface,
                avail,
                main_tree,
                occluded || top_floating_at_pointer.is_some(),
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        for dock in &solved.edge_docks {
            self.render_edge_dock(
                surface,
                avail,
                dock,
                occluded || top_floating_at_pointer.is_some(),
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        if !occluded && top_floating_at_pointer.is_none() && !self.gesture.blocks_widgets() {
            self.render_surface_splitters_and_junctions(
                surface, avail, &solved, ui, &style, viewer,
            );
        }

        for (rank, fl) in solved.contained.iter().enumerate() {
            let blocked = occluded || top_floating_at_pointer.is_some_and(|top| top != fl.id);
            self.render_floating(
                surface, avail, fl, rank, blocked, ui, &style, viewer, &tab_bars,
            );
        }

        self.render_overflow_menu(surface, avail, &solved, popup_wheel_y, ui, &style, viewer);
        self.render_context_menu(surface, &solved, ui, viewer);
        self.drain_core_outputs();
        if self.dockspace.version() != version || self.dockspace.is_resizing() != was_resizing {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_floating_layers(surface, &ctx);
                return;
            };
            self.prepare_surface(&current, ui, &style, viewer);
            solved = current;
        }
        self.render_surface_contents(&solved, avail, press, ui, &style, viewer);
        if let Some(overlay) = &solved.overlay {
            self.render_overlay(surface, avail, overlay, ui, &style);
        }

        match self.gesture {
            Gesture::Drag { .. } => ctx.set_cursor_icon(CursorIcon::Grabbing),
            Gesture::Resize { cursor, .. } => ctx.set_cursor_icon(cursor),
            _ => {}
        }
    }

    fn remember_surface_mount(
        &mut self,
        surface: SurfaceId,
        viewport: Option<ViewportId>,
        ui: &Ui,
    ) {
        let rect = ui.available_rect_before_wrap();
        self.surface_mounts.insert(
            surface,
            SurfaceMount {
                viewport,
                rect,
                clip: rect.intersect(ui.clip_rect()),
                layer: ui.layer_id(),
                #[cfg(feature = "native-multiview")]
                pixels_per_point: ui.ctx().pixels_per_point(),
                #[cfg(feature = "native-multiview")]
                focused: ui
                    .ctx()
                    .input(|input| input.viewport().focused.unwrap_or(true)),
            },
        );
    }

    fn solve_layout(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) -> Option<SurfaceLayout> {
        let metrics = ViewerMetrics { viewer, style };
        let bounds = logical_bounds(avail);
        #[cfg(feature = "motion")]
        let solved = self.dockspace.solve_frame(
            surface,
            bounds,
            self.direction,
            &metrics,
            Some(MotionFrame {
                now,
                settings: self.motion_settings,
                preference: self.motion_preference,
            }),
        );
        #[cfg(not(feature = "motion"))]
        let solved = {
            let _ = now;
            self.dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
        };
        solved.ok()
    }

    fn prepare_surface(
        &mut self,
        solved: &SurfaceLayout,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> BTreeMap<NodeId, TabBar> {
        #[cfg(feature = "motion")]
        if solved.motion_active {
            ui.ctx().request_repaint();
        }
        let surface = solved.surface;
        self.sync_floating_layers(solved, ui);
        self.last_layouts.insert(surface, solved.clone());
        self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
        let mut bars = BTreeMap::new();
        for tabs in solved.all_tabs() {
            let Some(header) = tabs.header_bounds else {
                continue;
            };
            let collapsible = solved.edge_docks.iter().find_map(|dock| {
                (dock.collapsible
                    && dock.tree.as_ref().is_some_and(|tree| {
                        tree.tabs
                            .iter()
                            .any(|edge_tabs| edge_tabs.node == tabs.node)
                    }))
                .then_some((dock.side, dock.physical_side))
            });
            let bar = self.prepare_tab_bar(surface, tabs, header, collapsible, ui, style, viewer);
            self.tab_scroll_offsets
                .insert(tabs.node, bar.strip.scroll_offset);
            self.last_tab_strips
                .insert((surface, tabs.node), bar.strip.clone());
            bars.insert(tabs.node, bar);
        }
        if let Some(menu) = &mut self.overflow_menu
            && menu.surface == surface
        {
            if let Some(anchor) = bars
                .get(&menu.tabs_node)
                .and_then(|bar| bar.strip.overflow_menu)
            {
                menu.anchor = anchor;
            } else {
                self.overflow_menu = None;
                self.last_overflow_menu_rect = None;
                Self::clear_area(ui.ctx(), self.popup_layer(surface, "overflow"));
            }
        }
        bars
    }

    fn popup_covers(&self, surface: SurfaceId, pos: Pos2) -> bool {
        [self.last_overflow_menu_rect, self.last_context_menu_rect]
            .into_iter()
            .flatten()
            .any(|(sid, rect)| sid == surface && rect.contains(pos))
    }

    fn dock_point(&self, surface: SurfaceId, pos: Pos2, ctx: &Context) -> Option<LogicalPoint> {
        let mount = self.surface_mounts.get(&surface)?;
        if !mount.clip.contains(pos) || self.popup_covers(surface, pos) {
            return None;
        }
        if mount
            .viewport
            .is_none_or(|viewport| viewport == ctx.viewport_id())
            && ctx.layer_id_at(pos).is_some_and(|layer| {
                layer != mount.layer
                    && !self
                        .floating_layers
                        .get(&surface)
                        .is_some_and(|layers| layers.contains(&layer))
            })
        {
            return None;
        }
        Some(to_local_point(pos, mount.rect))
    }

    fn floating_layer(&self, surface: SurfaceId, rank: usize, parent: LayerId) -> LayerId {
        // Layers stay in stack order while widget IDs follow the float when its rank changes.
        LayerId::new(
            parent.order.max(Order::Middle),
            self.widget_id(("float_layer", surface, rank)),
        )
    }

    fn popup_layer(&self, surface: SurfaceId, popup: &'static str) -> LayerId {
        LayerId::new(Order::Foreground, self.widget_id((popup, surface)))
    }

    fn clear_area(ctx: &Context, layer: LayerId) {
        ctx.memory_mut(|mem| {
            mem.areas_mut().set_state(
                layer,
                egui::AreaState {
                    interactable: false,
                    ..Default::default()
                },
            );
        });
    }

    fn clear_floating_layers(&mut self, surface: SurfaceId, ctx: &Context) {
        for layer in self.floating_layers.remove(&surface).into_iter().flatten() {
            Self::clear_area(ctx, layer);
        }
    }

    fn sync_floating_layers(&mut self, solved: &SurfaceLayout, ui: &Ui) {
        let surface = solved.surface;
        let mount = self.surface_mounts[&surface];
        let mut layers = Vec::with_capacity(solved.contained.len());
        for (rank, floating) in solved.contained.iter().enumerate() {
            let layer = self.floating_layer(surface, rank, mount.layer);
            let rect = to_egui_rect(floating.clip_bounds, mount.rect).intersect(mount.clip);
            ui.ctx().memory_mut(|mem| {
                mem.areas_mut().set_state(
                    layer,
                    egui::AreaState {
                        pivot_pos: Some(rect.min),
                        size: Some(rect.size().max(Vec2::ZERO)),
                        interactable: rect.is_positive(),
                        ..Default::default()
                    },
                );
            });
            if mount.layer.order == layer.order {
                ui.ctx().set_sublayer(mount.layer, layer);
            }
            layers.push(layer);
        }
        if let Some(previous) = self.floating_layers.insert(surface, layers) {
            for layer in previous.into_iter().skip(solved.contained.len()) {
                Self::clear_area(ui.ctx(), layer);
            }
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
        let cancel = ctx.input(|input| {
            input.key_pressed(Key::Escape)
                || input.pointer.button_pressed(PointerButton::Secondary)
                || !input.focused
                || input.viewport().focused == Some(false)
                || input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::WindowFocused(false)))
        });
        if cancel {
            self.cancel_active_gestures();
            return;
        }

        let pointer = PointerSample::read(ctx);
        if pointer.gone && !pointer.released && self.is_external_dragging() {
            self.cancel_active_gestures();
            ctx.request_repaint();
            return;
        }
        if let Gesture::External { target, .. } = &mut self.gesture {
            *target = None;
            let metrics = ViewerMetrics {
                viewer: &*viewer,
                style,
            };
            let preview = pointer
                .pos
                .and_then(|pos| self.dock_point(surface, pos, ctx))
                .and_then(|local| {
                    let slot = self.tab_slot_at(surface, local);
                    self.dockspace
                        .update_external_drag(
                            surface,
                            local,
                            logical_bounds(avail),
                            self.direction,
                            slot,
                            &metrics,
                            now,
                        )
                        .ok()
                });
            if let Some(preview) = preview {
                self.gesture = Gesture::External {
                    surface,
                    target: preview.target,
                };
            } else {
                self.dockspace.clear_external_drag();
            }
            self.drain_core_outputs();
            ctx.request_repaint();
            return;
        }

        if !pointer.released
            && (!pointer.down || (pointer.gone && !matches!(self.gesture, Gesture::Drag { .. })))
        {
            self.cancel_active_gestures();
            return;
        }
        if let Gesture::Armed(pending) = &self.gesture {
            if !pointer
                .pos
                .is_some_and(|pos| pos.distance(pending.start_pos) >= DRAG_THRESHOLD_PT)
            {
                if pointer.released {
                    self.gesture = Gesture::Idle;
                }
                return;
            }
            let (grab, size) = self.drag_geometry_for_source(
                pending.surface,
                pending.source,
                to_local_point(pending.start_pos, avail),
            );
            let Gesture::Armed(pending) = std::mem::take(&mut self.gesture) else {
                return;
            };
            if let Ok(surface) = self.dockspace.begin_drag(pending.source, grab, Some(size)) {
                self.gesture = Gesture::Drag {
                    surface,
                    title: pending.title,
                };
                invalidate_monitor_cache();
            }
        }

        if let Gesture::Resize { moving, .. } = self.gesture {
            let local = pointer.pos.map(|pos| to_local_point(pos, avail));
            if pointer.modifiers.alt
                && let Some(fid) = moving
                && let Some(local) = local
            {
                let (grab, size) =
                    self.drag_geometry_for_source(surface, DragSource::Floating(fid), local);
                if let Ok(surface) = self
                    .dockspace
                    .transition_floating_move_to_drag(grab, Some(size))
                {
                    self.gesture = Gesture::Drag {
                        surface,
                        title: self.title_for_floating(fid, viewer),
                    };
                    invalidate_monitor_cache();
                }
            }
            if matches!(self.gesture, Gesture::Resize { .. }) {
                let metrics = ViewerMetrics {
                    viewer: &*viewer,
                    style,
                };
                if let Some(local) = local {
                    let _ = self.dockspace.update_resize(local, &metrics);
                }
                if pointer.released {
                    if self.dockspace.commit_resize().is_err() {
                        self.dockspace.cancel_resize();
                    }
                    self.gesture = Gesture::Idle;
                }
                self.drain_core_outputs();
                return;
            }
        }

        if matches!(self.gesture, Gesture::Drag { .. }) {
            let drag_modifiers = DragModifiers {
                suppress_docking: self.docking_with_shift != pointer.modifiers.shift,
                preserve_group_as_layout_tab: pointer.modifiers.alt,
            };

            let mut desktop = self.sample_desktop(
                #[cfg(feature = "native-multiview")]
                handles,
            );
            if pointer.released && pointer.gone {
                desktop = None;
            }
            if pointer.pos.is_none() && desktop.is_none() {
                self.cancel_active_gestures();
                return;
            }
            let desktop_target = desktop
                .as_mut()
                .and_then(|sample| self.desktop_drop_target(sample, ctx));
            let local_target = if desktop.is_none() {
                pointer
                    .pos
                    .and_then(|pos| self.dock_point(surface, pos, ctx))
            } else {
                None
            };
            let target = desktop_target.or_else(|| local_target.map(|point| (surface, point)));

            let tab_slot = target.and_then(|(s, lp)| self.tab_slot_at(s, lp));
            let update = DragUpdate {
                surface: local_target.map(|_| surface),
                local_pos: local_target,
                surface_bounds: local_target.map(|_| logical_bounds(avail)),
                direction: self.direction,
                tab_slot,
                modifiers: drag_modifiers,
                now,
                desktop,
            };
            let updated = self.dockspace.update_drag(
                &update,
                &ViewerMetrics {
                    viewer: &*viewer,
                    style,
                },
            );
            if let Some((target_surf, _)) = desktop_target
                && target_surf != surface
            {
                ctx.request_repaint_of(self.viewport_id(target_surf));
            }
            if pointer.released {
                if updated.is_err() || self.dockspace.commit_drag().is_err() {
                    self.dockspace.cancel_drag();
                }
                self.gesture = Gesture::Idle;
                invalidate_monitor_cache();
                for sid in self.dockspace.surfaces() {
                    ctx.request_repaint_of(self.viewport_id(sid));
                }
            }
            self.drain_core_outputs();
            ctx.request_repaint();
        }
    }

    fn desktop_drop_target(
        &self,
        sample: &mut DesktopDragInput,
        ctx: &Context,
    ) -> Option<(SurfaceId, LogicalPoint)> {
        if !sample.over_foreign_window
            && !sample.over_own_chrome
            && let Some((sid, point)) = sample.hovered_surface.zip(sample.hovered_local_pos)
            && let Some(mount) = self.surface_mounts.get(&sid)
            && self
                .dock_point(sid, to_egui_pos(point, mount.rect), ctx)
                .is_some()
        {
            return Some((sid, point));
        }
        if sample.hovered_surface.is_some()
            || (sample.over_foreign_window
                && sample
                    .viewports
                    .iter()
                    .any(|vp| vp.outer_bounds.contains(sample.cursor)))
        {
            sample.over_own_chrome = true;
        }
        sample.hovered_surface = None;
        sample.hovered_local_pos = None;
        None
    }

    fn sample_desktop(
        &mut self,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) -> Option<DesktopDragInput> {
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            return sampler();
        }
        #[cfg(feature = "native-multiview")]
        if self.native_tear_off_available
            && let Some(handles) = handles
        {
            let mut tracked = BTreeMap::new();
            for (&sid, mount) in &self.surface_mounts {
                if !matches!(
                    self.dockspace.surface_kind(sid),
                    Some(SurfaceKind::Main | SurfaceKind::PopOut)
                ) {
                    continue;
                }
                let Some(viewport_id) = mount.viewport else {
                    continue;
                };
                tracked.insert(
                    sid,
                    TrackedSurfaceRect {
                        viewport_id,
                        widget_rect: mount.rect,
                        pixels_per_point: mount.pixels_per_point,
                        is_focused: mount.focused,
                    },
                );
            }
            let prov_vid = self
                .provisional
                .as_ref()
                .map(|p| self.viewport_id(p.surface));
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
    fn render_tree_chrome(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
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
            if let Some(header) = tabs.header_bounds
                && let Some(bar) = bars.get(&tabs.node)
            {
                self.render_tab_bar(
                    surface, avail, tabs, header, bar, occluded, ui, style, viewer,
                );
            }
        }
    }

    fn render_surface_contents(
        &mut self,
        solved: &SurfaceLayout,
        avail: Rect,
        press: Option<Pos2>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let surface = solved.surface;
        if let Some(tree) = &solved.main {
            self.render_tree_contents(surface, avail, tree, press, ui, style, viewer);
        } else {
            let empty_rect = to_egui_rect(solved.main_bounds, avail);
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.widget_id(("empty", surface)))
                    .max_rect(empty_rect),
            );
            child.set_clip_rect(empty_rect.intersect(ui.clip_rect()));
            viewer.empty_surface_ui(&mut child, surface);
        }
        for dock in &solved.edge_docks {
            if let Some(tree) = &dock.tree {
                self.render_tree_contents(surface, avail, tree, press, ui, style, viewer);
            }
        }
        for (rank, floating) in solved.contained.iter().enumerate() {
            let outer = to_egui_rect(floating.outer_bounds, avail);
            let clip = to_egui_rect(floating.clip_bounds, avail).intersect(ui.clip_rect());
            let mut content = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.widget_id(("float_content", surface, floating.id)))
                    .layer_id(self.floating_layer(surface, rank, ui.layer_id()))
                    .max_rect(outer),
            );
            content.set_clip_rect(clip);
            self.render_tree_contents(
                surface,
                avail,
                &floating.tree,
                press,
                &mut content,
                style,
                viewer,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tree_contents(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        press: Option<Pos2>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        for tabs in &tree.tabs {
            if tabs.is_central && tabs.members.iter().all(|m| !m.visible) {
                let content_rect = to_egui_rect(tabs.content_bounds, avail);
                let clip_rect = to_egui_rect(tabs.content_clip, avail).intersect(ui.clip_rect());
                if clip_rect.width() >= 1.0 && clip_rect.height() >= 1.0 {
                    let mut empty_ui = ui.new_child(
                        UiBuilder::new()
                            .id_salt(self.widget_id(("empty_central", surface, tabs.node)))
                            .max_rect(content_rect)
                            .layout(Layout::top_down(egui::Align::Min)),
                    );
                    empty_ui.set_clip_rect(clip_rect);
                    viewer.empty_central_ui(&mut empty_ui, surface, tabs.node);
                }
            }
        }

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
            if self
                .provisional
                .as_ref()
                .is_some_and(|prov| prov.visible && prov.preview_item == Some(pane.item))
            {
                ui.painter_at(clip_rect).text(
                    clip_rect.center(),
                    Align2::CENTER_CENTER,
                    "Dragging out...",
                    FontId::proportional(14.0),
                    style.text_inactive,
                );
                continue;
            }
            if !self.rendered_items.insert(pane.item) {
                continue;
            }
            let mut pane_ui = ui.new_child(
                UiBuilder::new()
                    .scope_id(self.widget_id(("pane", viewer.id(pane.item))))
                    .max_rect(layout_rect)
                    .layout(Layout::top_down(egui::Align::Min)),
            );
            pane_ui.set_clip_rect(clip_rect);
            viewer.ui(&mut pane_ui, pane.item);

            if press.is_some_and(|pos| {
                clip_rect.contains(pos)
                    && !self.popup_covers(surface, pos)
                    && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
            }) {
                self.focused_nodes
                    .insert(surface, pane.tabs_node.unwrap_or(pane.node));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_tab_bar(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        collapsible_edge: Option<(DockSide, DockSide)>,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> TabBar {
        let policy = self.dockspace.policy();
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let source = tabs.selected.map(|key| tab_source(tabs.node, key));
        let zoom = if self.dockspace.can_unzoom(surface) {
            Some(ActionIcon::Unzoom)
        } else {
            (tabs
                .selected
                .and_then(TabKey::item)
                .is_none_or(|id| viewer.zoomable(id))
                && self
                    .dockspace
                    .can_zoom(surface, ZoomTarget::Node(tabs.node))
                    .is_ok())
            .then_some(ActionIcon::Zoom)
        };
        let actions = TabBarActions {
            collapse: collapsible_edge.filter(|_| !policy.locked),
            dock_back: is_pop_out_surface
                && !tabs.is_floating
                && policy.allow_docking
                && !policy.locked,
            float: !tabs.is_floating
                && source.is_some_and(|source| self.dockspace.can_float(source).is_ok()),
            pop_out: !tabs.is_floating
                && (!is_pop_out_surface || tabs.members.iter().filter(|m| m.visible).count() > 1)
                && source.is_some_and(|source| self.dockspace.can_pop_out(source).is_ok()),
            zoom,
        };
        let action_w = actions.width(header_logical);
        let strip_logical = if action_w > 0.0 {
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
        for member in tabs.members.iter().filter(|member| member.visible) {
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
            |m| self.can_close_scope(tab_close_scope(m.key), viewer),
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
        TabBar {
            strip,
            labels,
            actions,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tab_bar(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tabs: &SolvedTabs,
        header_logical: LogicalRect,
        bar: &TabBar,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let TabBar {
            strip,
            labels,
            actions,
        } = bar;
        let header_rect = to_egui_rect(header_logical, avail);
        let painter = ui.painter_at(header_rect.intersect(ui.clip_rect()));
        painter.rect_filled(header_rect, CornerRadius::ZERO, style.tab_bar_bg);
        painter.line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            style.border_stroke(),
        );
        let font_id = FontId::proportional(13.0);
        let pointer_pos = ui.ctx().input(|input| input.pointer.hover_pos());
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
        let mut used_suffix = Rect::NOTHING;
        if let Some(trailing_logical) = strip.trailing_space {
            let trailing_rect = to_egui_rect(trailing_logical, avail);
            if trailing_rect.width() >= 20.0 {
                let mut trailing_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(self.widget_id(("tab_trailing", tabs.node)))
                        .max_rect(trailing_rect)
                        .layout(match self.direction {
                            LayoutDirection::Ltr => Layout::left_to_right(egui::Align::Center),
                            LayoutDirection::Rtl => Layout::right_to_left(egui::Align::Center),
                        }),
                );
                trailing_ui.set_clip_rect(trailing_rect.intersect(ui.clip_rect()));
                viewer.tab_bar_trailing(&mut trailing_ui, surface, tabs.node);
                used_suffix = trailing_ui.min_rect().intersect(trailing_ui.clip_rect());
            }
        }

        // Paint & handle container action buttons (Collapse, Dock Back, Float, Pop Out, Zoom).
        let action_w = actions.width(header_logical);
        if action_w > 0.0 {
            let actions_id = self.widget_id(("tab_actions", tabs.node));
            let blocked = occluded || self.gesture.blocks_widgets();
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
                let resp = ui.interact(r, actions_id.with(icon), Sense::click());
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
                !blocked && resp.clicked()
            };

            if let Some((logical_side, physical_side)) = actions.collapse {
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
            if actions.dock_back
                && next_btn(ActionIcon::DockBack, "Dock window back into main workspace")
            {
                let _ = self.dockspace.dock_back_to_primary(surface);
                self.drain_core_outputs();
            }
            if actions.float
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
            if actions.pop_out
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
            if let Some(icon) = actions.zoom
                && next_btn(icon, "Toggle zoom")
            {
                if icon == ActionIcon::Unzoom {
                    let _ = self.dockspace.unzoom(surface);
                } else {
                    let _ = self.dockspace.zoom(surface, ZoomTarget::Node(tabs.node));
                }
                self.drain_core_outputs();
            }
        }

        // Tab strip pointer interactions (wheel scroll, click, middle-click close, right-click menu, drag arm).
        if occluded || self.gesture.blocks_widgets() {
            return;
        }

        if hover_hit.is_some() && strip.max_scroll_offset > 0.0 {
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

        let hit_at = |pos: Pos2| {
            (ui.is_enabled()
                && ui.clip_rect().contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
                && !(used_suffix.is_positive() && used_suffix.contains(pos)))
            .then(|| strip.hit_test(to_local_point(pos, avail)))
            .flatten()
        };
        if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Primary)
            && let Some(hit) = hit_at(pos)
        {
            self.context_menu = None;
            match hit {
                TabStripHit::TabClose(key) => {
                    let _ = self.request_close(tab_close_scope(key), viewer);
                }
                TabStripHit::TabBody(key) => {
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.focused_nodes.insert(surface, tabs.node);
                    let revealed = strip.ensure_tab_visible(key);
                    self.tab_scroll_offsets.insert(tabs.node, revealed);
                    self.drain_core_outputs();
                    let title = labels.get(&key).cloned().unwrap_or_default();
                    self.arm_drag(surface, tab_source(tabs.node, key), pos, title);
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
                    let title = tabs
                        .selected
                        .and_then(|key| labels.get(&key).cloned())
                        .unwrap_or_else(|| "Tab Group".to_owned());
                    self.arm_drag(surface, DragSource::Tabs(tabs.node), pos, title);
                }
            }
        } else if let Some(pos) = pointer_click(ui.ctx(), PointerButton::Middle)
            && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) = hit_at(pos)
        {
            let _ = self.request_close(tab_close_scope(key), viewer);
        } else if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Secondary)
            && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) = hit_at(pos)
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
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        if dock.open {
            if let Some(tree) = &dock.tree {
                self.render_tree_chrome(surface, avail, tree, occluded, ui, style, viewer, bars);
            }
            if let Some(handle_logical) = dock.resize_handle
                && !occluded
                && !self.gesture.blocks_widgets()
            {
                let r = to_egui_rect(handle_logical, avail);
                let resp = ui.interact(
                    r,
                    self.widget_id(("edge_resize", surface, dock.side)),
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
                    let metrics = ViewerMetrics { viewer, style };
                    if self
                        .dockspace
                        .begin_edge_dock_resize(
                            surface,
                            dock.side,
                            start_local,
                            logical_bounds(avail),
                            self.direction,
                            &metrics,
                        )
                        .is_ok()
                    {
                        let _ = self.dockspace.update_resize(cur_local, &metrics);
                        self.gesture = Gesture::Resize {
                            surface,
                            moving: None,
                            cursor,
                        };
                        self.drain_core_outputs();
                    }
                }
            }
        } else if let Some(strip_logical) = dock.collapsed_strip_bounds {
            let r = to_egui_rect(strip_logical, avail);
            let resp = ui.interact(
                r,
                self.widget_id(("edge_strip", surface, dock.side)),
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
            if !occluded && !self.gesture.blocks_widgets() && !dock.auto_collapsed && resp.clicked()
            {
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
        let logical_bounds = logical_bounds(avail);

        // 1. Standard horizontal / vertical Splitters register BEFORE 4-way Junctions because
        // `egui` hit-testing prefers the last-registered widget on the same layer, giving
        // 4-way Junctions automatic top priority wherever splitter arms intersect.
        let pointer_over_junction = ui.ctx().input(|i| i.pointer.latest_pos()).is_some_and(|p| {
            junctions
                .iter()
                .any(|j| j.operable && to_egui_rect(j.hit_bounds, avail).contains(p))
        });
        for splitter in splitters {
            if !splitter.operable {
                continue;
            }
            let r = to_egui_rect(splitter.hit_bounds, avail);
            let resp = ui.interact(
                r,
                self.widget_id(("splitter", surface, floating_owner, splitter.id)),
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
            if !self.gesture.blocks_widgets() && resp.double_clicked() {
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
            } else if !self.gesture.blocks_widgets()
                && resp.drag_started_by(PointerButton::Primary)
                && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            {
                let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let start_local = to_local_point(origin, avail);
                let cur_local = to_local_point(pos, avail);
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
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: None,
                        cursor,
                    };
                    self.drain_core_outputs();
                }
            }
        }

        // 2. Atomic 4-way Junctions register AFTER splitters so they take top hit priority.
        for junction in junctions {
            if !junction.operable {
                continue;
            }
            let r = to_egui_rect(junction.hit_bounds, avail);
            let resp = ui.interact(
                r,
                self.widget_id(("junction", surface, floating_owner, &junction.id)),
                Sense::click_and_drag(),
            );
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::AllScroll);
                ui.painter()
                    .circle_filled(r.center(), 4.5, style.splitter_hover);
            }
            if !self.gesture.blocks_widgets()
                && resp.drag_started_by(PointerButton::Primary)
                && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            {
                let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let start_local = to_local_point(origin, avail);
                let cur_local = to_local_point(pos, avail);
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
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: None,
                        cursor: CursorIcon::AllScroll,
                    };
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
        rank: usize,
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        let outer = to_egui_rect(fl.outer_bounds, avail);
        let clip = to_egui_rect(fl.clip_bounds, avail).intersect(ui.clip_rect());
        let layer_id = self.floating_layer(surface, rank, ui.layer_id());
        let mut fl_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(self.widget_id(("float_chrome", surface, fl.id)))
                .layer_id(layer_id)
                .max_rect(outer),
        );
        fl_ui.set_clip_rect(clip.expand(10.0).intersect(ui.clip_rect()));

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
                self.dockspace
                    .can_pop_out(DragSource::Floating(fl.id))
                    .is_ok(),
                self.dockspace.can_drag(DragSource::Floating(fl.id)).is_ok(),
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
        fl_ui.painter_at(drag_rect.intersect(clip)).text(
            Pos2::new(drag_rect.min.x + 10.0, drag_rect.center().y),
            Align2::LEFT_CENTER,
            &title,
            FontId::proportional(13.0),
            style.text_active,
        );

        let floating_id = self.widget_id(("float", surface, fl.id));
        if !occluded && !self.gesture.blocks_widgets() {
            let drag_resp = fl_ui.interact(
                drag_rect,
                floating_id.with("title"),
                Sense::click_and_drag(),
            );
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
                    if let Ok(source_surface) = self.dockspace.begin_drag(
                        DragSource::Floating(fl.id),
                        grab_offset,
                        Some(size),
                    ) {
                        self.gesture = Gesture::Drag {
                            surface: source_surface,
                            title: title.clone(),
                        };
                        invalidate_monitor_cache();
                    }
                } else if self
                    .dockspace
                    .begin_floating_move(surface, fl.id, start_local)
                    .is_ok()
                {
                    let metrics = ViewerMetrics { viewer, style };
                    let _ = self.dockspace.update_resize(cur_local, &metrics);
                    self.gesture = Gesture::Resize {
                        surface,
                        moving: Some(fl.id),
                        cursor: CursorIcon::Grabbing,
                    };
                }
                self.drain_core_outputs();
            }
        }

        let interactive = !occluded && !self.gesture.blocks_widgets();
        let mut bx = drag_rect.max.x;
        let mut fl_btn = |icon: ActionIcon, tip: &str| -> bool {
            let r = Rect::from_min_max(
                Pos2::new(bx, title_rect.min.y),
                Pos2::new(bx + ACTION_BUTTON_WIDTH as f32, title_rect.max.y),
            );
            bx += ACTION_BUTTON_WIDTH as f32;
            let response =
                interactive.then(|| fl_ui.interact(r, floating_id.with(icon), Sense::click()));
            let color = if response.as_ref().is_some_and(egui::Response::hovered) {
                fl_ui.painter().rect_filled(
                    r.shrink(2.0),
                    CornerRadius::same(3),
                    style.tab_hover_bg,
                );
                style.text_active
            } else {
                style.text_inactive
            };
            paint_action_icon(fl_ui.painter(), r.center(), icon, color);
            response.is_some_and(|resp| resp.on_hover_text(tip).clicked())
        };

        if can_dock_back && fl_btn(ActionIcon::DockBack, "Dock back into main workspace") {
            let _ = self.dockspace.dock_floating_back(surface, fl.id, None);
            self.drain_core_outputs();
        }
        if can_pop_out && fl_btn(ActionIcon::PopOut, "Pop out to OS window") {
            let _ = self
                .dockspace
                .pop_out(DragSource::Floating(fl.id), None, Some(title));
            self.drain_core_outputs();
        }
        if can_close && fl_btn(ActionIcon::Close, "Close floating window") {
            let _ = self.request_close(CloseScope::Root(fl.root), viewer);
        }

        // Render floating body tree + its internal splitters & 4-way junctions.
        fl_ui.set_clip_rect(clip);
        self.render_tree_chrome(
            surface, avail, &fl.tree, occluded, &mut fl_ui, style, viewer, bars,
        );
        if !occluded && !self.gesture.blocks_widgets() {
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
        if !occluded && !self.gesture.blocks_widgets() {
            for slot in &fl.resize_edges {
                if !slot.operable {
                    continue;
                }
                let r = to_egui_rect(slot.hit_bounds, avail);
                let resp = fl_ui.interact(
                    r,
                    self.widget_id(("float_edge", surface, fl.id, slot.edge)),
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
                if !self.gesture.blocks_widgets()
                    && resp.drag_started_by(PointerButton::Primary)
                    && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
                {
                    let origin = ui.ctx().input(|i| i.pointer.press_origin()).unwrap_or(pos);
                    let start_local = to_local_point(origin, avail);
                    let cur_local = to_local_point(pos, avail);
                    if self
                        .dockspace
                        .begin_floating_resize(surface, fl.id, slot.edge, start_local)
                        .is_ok()
                    {
                        let metrics = ViewerMetrics { viewer, style };
                        let _ = self.dockspace.update_resize(cur_local, &metrics);
                        self.gesture = Gesture::Resize {
                            surface,
                            moving: None,
                            cursor,
                        };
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
        egui::Area::new(self.popup_layer(surface, "overflow").id)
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
                        self.widget_id(("overflow_row", surface, tabs.node, row.key)),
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
        } else if pointer_press(ui.ctx(), PointerButton::Primary)
            .is_some_and(|pos| !bounds.contains(pos))
        {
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
        let tabs = solved.all_tabs().find(|tabs| tabs.node == menu.tabs_node);
        let members = self.dockspace.tabs_members(menu.tabs_node);
        let Some((tabs, members)) = tabs.zip(members).filter(|(_, members)| {
            members
                .iter()
                .any(|member| member.key == menu.key && member.visible)
        }) else {
            self.context_menu = None;
            self.last_context_menu_rect = None;
            Self::clear_area(ui.ctx(), self.popup_layer(surface, "context_menu"));
            return;
        };

        let has_others = !self.sibling_close_keys(&menu, false, viewer).is_empty();
        let has_right = !self.sibling_close_keys(&menu, true, viewer).is_empty();
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let source = tab_source(menu.tabs_node, menu.key);

        let area_resp = egui::Area::new(self.popup_layer(surface, "context_menu").id)
            .order(Order::Foreground)
            .fixed_pos(menu.pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(165.0);
                    let policy = self.dockspace.policy();
                    if is_pop_out_surface
                        && policy.allow_docking
                        && !policy.locked
                        && ui.button("Dock Back to Main Window").clicked()
                    {
                        let _ = self.dockspace.dock_back_to_primary(surface);
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if self.dockspace.can_unzoom(surface) && ui.button("Unzoom Container").clicked()
                    {
                        let _ = self.dockspace.unzoom(surface);
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if !tabs.is_floating
                        && self.dockspace.can_float(source).is_ok()
                        && ui.button("Float in Window").clicked()
                    {
                        let title = Self::title_for_tab_key(menu.key, viewer);
                        let bounds =
                            LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
                        let _ = self
                            .dockspace
                            .float_source(source, surface, bounds, Some(title));
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    if self.dockspace.can_pop_out(source).is_ok()
                        && (!is_pop_out_surface
                            || members.iter().filter(|member| member.visible).count() > 1)
                        && ui.button("Pop Out to OS Window").clicked()
                    {
                        let title = Self::title_for_tab_key(menu.key, viewer);
                        let _ = self.dockspace.pop_out(source, None, Some(title));
                        self.drain_core_outputs();
                        self.context_menu = None;
                    }
                    let scope = tab_close_scope(menu.key);
                    let can_close_self = self.can_close_scope(scope, viewer);
                    if can_close_self || has_others || has_right {
                        ui.separator();
                    }
                    if can_close_self && ui.button("Close").clicked() {
                        let _ = self.request_close(scope, viewer);
                        self.context_menu = None;
                    }
                    if has_others && ui.button("Close Other Tabs").clicked() {
                        self.close_sibling_tabs(&menu, false, viewer);
                        self.context_menu = None;
                    }
                    if has_right && ui.button("Close Tabs to the Right").clicked() {
                        self.close_sibling_tabs(&menu, true, viewer);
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
        if pointer_press(ui.ctx(), PointerButton::Primary)
            .is_some_and(|pos| !menu_rect.contains(pos))
        {
            self.context_menu = None;
            self.last_context_menu_rect = None;
        }
    }

    fn sibling_close_keys(
        &self,
        menu: &TabContextMenuState,
        right_only: bool,
        viewer: &impl PaneViewer,
    ) -> Vec<TabKey> {
        let Some(members) = self.dockspace.tabs_members(menu.tabs_node) else {
            return Vec::new();
        };
        let Some(anchor) = members
            .iter()
            .position(|member| member.visible && member.key == menu.key)
        else {
            return Vec::new();
        };
        members
            .iter()
            .enumerate()
            .filter_map(|(index, member)| {
                let on_right = match self.direction {
                    LayoutDirection::Ltr => index > anchor,
                    LayoutDirection::Rtl => index < anchor,
                };
                (member.visible
                    && index != anchor
                    && (!right_only || on_right)
                    && self.can_close_scope(tab_close_scope(member.key), viewer))
                .then_some(member.key)
            })
            .collect()
    }

    fn close_sibling_tabs(
        &mut self,
        menu: &TabContextMenuState,
        right_only: bool,
        viewer: &mut impl PaneViewer,
    ) {
        for key in self.sibling_close_keys(menu, right_only, viewer) {
            if self
                .sibling_close_keys(menu, right_only, viewer)
                .contains(&key)
            {
                let _ = self.request_close(tab_close_scope(key), viewer);
            }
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
            self.widget_id(("overlay", surface)),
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

        if let Some(gap) = overlay.tab_gap
            && let Some(strip) = self.last_tab_strips.get(&(surface, gap.tabs_node))
        {
            let next = strip.tabs.iter().find(|tab| tab.ordinal >= gap.index);
            let last = strip.tabs.last();
            let gap_x = match strip.direction {
                LayoutDirection::Ltr => next
                    .map(|tab| tab.full_bounds.x())
                    .or_else(|| last.map(|tab| tab.full_bounds.max().x()))
                    .unwrap_or(strip.viewport.x()),
                LayoutDirection::Rtl => next
                    .map(|tab| tab.full_bounds.max().x())
                    .or_else(|| last.map(|tab| tab.full_bounds.x()))
                    .unwrap_or(strip.viewport.max().x()),
            };
            let clamped_x = gap_x.clamp(
                strip.viewport.x(),
                (strip.viewport.max().x() - 3.0).max(strip.viewport.x()),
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
            let title = match &self.gesture {
                Gesture::Drag { title, .. } if !title.is_empty() => title,
                _ => "Floating Panel",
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

    fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        start_pos: Pos2,
        title: String,
    ) -> bool {
        if !matches!(self.gesture, Gesture::Idle) || self.dockspace.can_drag(source).is_err() {
            return false;
        }
        self.gesture = Gesture::Armed(PendingDrag {
            surface,
            source,
            start_pos,
            title,
        });
        true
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

#[cfg(feature = "native-multiview")]
fn native_tear_off_available(handles: &impl NativeViewportHandles, viewport: ViewportId) -> bool {
    handles.supports_live_tear_off()
        && dockspace_os::capabilities().supports_live_tear_off()
        && handles.with_window_handle(viewport, |_| ()).is_some()
}

fn pointer_press(ctx: &Context, button: PointerButton) -> Option<Pos2> {
    ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: actual,
                pressed: true,
                ..
            } if actual == button => Some(pos),
            _ => None,
        })
    })
}

fn pointer_click(ctx: &Context, button: PointerButton) -> Option<Pos2> {
    ctx.input(|input| {
        if !input.pointer.button_clicked(button) {
            return None;
        }
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: actual,
                pressed: false,
                ..
            } if actual == button => Some(pos),
            _ => None,
        })
    })
}

fn logical_bounds(rect: Rect) -> LogicalRect {
    LogicalRect::new(
        0.0,
        0.0,
        f64::from(rect.width()).max(1.0),
        f64::from(rect.height()).max(1.0),
    )
    .expect("valid surface bounds")
}

fn tab_source(tabs: NodeId, key: TabKey) -> DragSource {
    DragSource::Tab { tabs, key }
}

fn tab_close_scope(key: TabKey) -> CloseScope {
    match key {
        TabKey::Item(item) => CloseScope::Item(item),
        TabKey::Layout(node) => CloseScope::Node(node),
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
    let fill = match btn.physical_side {
        None => inner.shrink(2.0),
        Some(DockSide::Left) => {
            Rect::from_min_max(inner.min, Pos2::new(inner.center().x, inner.max.y))
        }
        Some(DockSide::Right) => {
            Rect::from_min_max(Pos2::new(inner.center().x, inner.min.y), inner.max)
        }
        Some(DockSide::Top) => {
            Rect::from_min_max(inner.min, Pos2::new(inner.max.x, inner.center().y))
        }
        Some(DockSide::Bottom) => {
            Rect::from_min_max(Pos2::new(inner.min.x, inner.center().y), inner.max)
        }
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
