//! Central [`EguiDockWorkspace`] controller bridging `dockspace` core, `dockspace_chrome`,
//! `egui` immediate-mode rendering, and optional `dockspace_os` native multiview.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, ChromeInsets, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy,
    CloseResolution, CloseScope, CloseToken, ContainerChromeKind, ContainerChromeQuery,
    DesktopDragInput, DockEffect, DockError, DockEvent, DockLayout, DockPolicy, DockSide,
    DockSurface, Dockspace, DragModifiers, DragSource, DragUpdate, DropGuideButton, DropZone,
    ExternalDropTarget, FloatingChromeQuery, FloatingId, GuideClusterScope, ItemId, LayoutConfig,
    LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect, MAIN_SURFACE, NodeId, PaneSizing,
    PhysicalRect, ResizeEdge, SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SolvedTree, SplitterAdjustment, SurfaceId, SurfaceKind,
    SurfaceLayout, TabDropSlot, TabKey, ViewportPlacement, ViewportWindowState, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionPreference, MotionSettings};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripHit};
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, Event, FontId, Id, Key, LayerId, Layout,
    Modifiers, Order, Painter, PointerButton, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind,
    Ui, UiBuilder, Vec2, ViewportCommand, ViewportId, WidgetInfo,
};

use crate::multiview::{
    InitialPopOutPlacement, PopOutCloseBehavior, fallback_monitor_bounds, invalidate_monitor_cache,
    placement_to_egui_rect, pop_out_viewport_builder, provisional_viewport_builder,
    surface_viewport_id_for, viewport_placement_from_egui,
};
#[cfg(feature = "native-multiview")]
use crate::multiview::{
    NativePlacementResult, NativePlacementUpdate, NativeViewportHandles, NoNativeHandles,
    TrackedSurfaceRect, apply_native_viewport_placement, native_viewport_placement,
    sample_desktop_drag,
};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;

const DRAG_THRESHOLD_PT: f32 = 5.0;
const ACTION_BUTTON_WIDTH: f32 = 20.0;
const LAYOUT_ICON_WIDTH: f32 = 16.0;
const DIVIDER_HOVER_DELAY: Duration = Duration::from_millis(130);
const DRAG_SCROLL_EDGE_PT: f64 = 24.0;
const DRAG_SCROLL_SPEED_PT: f64 = 1000.0;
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
        divider: Option<Id>,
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
    allows_interaction: bool,
    #[cfg(feature = "native-multiview")]
    pixels_per_point: f32,
    #[cfg(feature = "native-multiview")]
    native_pixels_per_point: Option<f32>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct TabClickTarget {
    surface: SurfaceId,
    node: NodeId,
    key: Option<TabKey>,
}

struct TabPress {
    target: TabClickTarget,
    reveal_offset: Option<f64>,
}

#[derive(Clone, Copy, Default)]
struct PresentedPress {
    accessible: bool,
    floating: Option<FloatingId>,
    focus: Option<NodeId>,
    tab_hit: Option<(NodeId, TabStripHit)>,
    panel_menu: Option<NodeId>,
}

struct TabClick {
    press: TabPress,
    pos: Pos2,
    time: f64,
}

struct PrimaryClose {
    ctx: Context,
    viewport: ViewportId,
    surfaces: Vec<SurfaceId>,
    plans: Vec<ClosePlan>,
    approved: BTreeSet<CloseToken>,
}

impl PrimaryClose {
    fn remaining(&self) -> usize {
        self.plans
            .iter()
            .flat_map(|plan| &plan.pending_items)
            .filter(|item| !self.approved.contains(&item.token))
            .count()
    }
}

struct CrossViewportDrop {
    surface: SurfaceId,
    point: LogicalPoint,
    first_target_pass: Option<u64>,
}

#[derive(Clone, Debug)]
struct OverflowMenuState {
    surface: SurfaceId,
    tabs_node: NodeId,
    anchor: LogicalRect,
    scroll_offset: f64,
    highlighted: Option<TabKey>,
    previous_focus: Option<Id>,
    just_opened: bool,
}

#[derive(Clone, Debug)]
struct TabContextMenuState {
    surface: SurfaceId,
    tabs_node: NodeId,
    key: TabKey,
    floating_root: Option<FloatingId>,
    pos: Pos2,
    pivot: Align2,
    highlighted: Option<PanelAction>,
    previous_focus: Option<Id>,
    just_opened: bool,
}

impl TabContextMenuState {
    fn new(surface: SurfaceId, tabs_node: NodeId, key: TabKey, pos: Pos2, pivot: Align2) -> Self {
        Self {
            surface,
            tabs_node,
            key,
            floating_root: None,
            pos,
            pivot,
            highlighted: None,
            previous_focus: None,
            just_opened: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CloseTabs {
    Others,
    Right,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PanelAction {
    SplitRight,
    SplitDown,
    Zoom(ActionIcon),
    Float,
    PopOut,
    DockBack(Option<FloatingId>),
    CollapseDrawer(DockSide, DockSide),
    Close,
    CloseTabs(CloseTabs),
}

impl PanelAction {
    const fn presentation(self) -> (&'static str, Option<ActionIcon>) {
        match self {
            Self::SplitRight => ("Split Right", Some(ActionIcon::SplitRight)),
            Self::SplitDown => ("Split Down", Some(ActionIcon::SplitDown)),
            Self::Zoom(ActionIcon::Unzoom) => ("Restore", Some(ActionIcon::Unzoom)),
            Self::Zoom(_) => ("Zoom", Some(ActionIcon::Zoom)),
            Self::Float => ("Float in Window", Some(ActionIcon::Float)),
            Self::PopOut => ("Pop Out to OS Window", Some(ActionIcon::PopOut)),
            Self::DockBack(_) => ("Dock Back", Some(ActionIcon::DockBack)),
            Self::CollapseDrawer(_, physical) => {
                ("Collapse drawer", Some(ActionIcon::panel(physical, false)))
            }
            Self::Close => ("Close", Some(ActionIcon::Close)),
            Self::CloseTabs(CloseTabs::Others) => ("Close Other Tabs", None),
            Self::CloseTabs(CloseTabs::Right) => ("Close Tabs to the Right", None),
            Self::CloseTabs(CloseTabs::All) => ("Close All Tabs", None),
        }
    }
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

#[derive(Clone, Copy)]
struct PendingPopOutPlacement {
    placement: ViewportPlacement,
    restore_requested: bool,
}

impl PendingPopOutPlacement {
    fn new(placement: ViewportPlacement) -> Self {
        Self {
            placement,
            restore_requested: false,
        }
    }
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
    menu: bool,
}

impl TabBarActions {
    fn width(self) -> f64 {
        let count = usize::from(self.collapse.is_some())
            + usize::from(self.dock_back)
            + usize::from(self.float)
            + usize::from(self.pop_out)
            + usize::from(self.zoom.is_some())
            + usize::from(self.menu);
        count as f64 * f64::from(ACTION_BUTTON_WIDTH)
    }

    fn fit(mut self, header: LogicalRect) -> Self {
        let room = (header.width() - 40.0).max(f64::from(ACTION_BUTTON_WIDTH));
        if self.width() > room {
            self.pop_out = false;
        }
        if self.width() > room {
            self.float = false;
        }
        if self.width() > room {
            self.zoom = None;
        }
        if self.width() > room {
            self.dock_back = false;
        }
        if self.width() > room {
            self.collapse = None;
        }
        self.menu &= header.width() >= f64::from(ACTION_BUTTON_WIDTH);
        self
    }
}

#[derive(Clone, Copy)]
struct DividerHover {
    id: Id,
    start: Duration,
    pass: u64,
}

#[derive(Clone, Copy)]
struct KeyboardOwner {
    instance: u64,
    surface: SurfaceId,
    pass: u64,
}

#[derive(Clone, Default)]
struct KeyboardAccents(Vec<(LayerId, egui::layers::ShapeIdx)>);

#[derive(Default)]
struct ViewportPass {
    number: u64,
    rendered_items: BTreeSet<ItemId>,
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
    tab_press: Option<TabPress>,
    middle_tab_press: Option<TabClickTarget>,
    last_tab_click: Option<TabClick>,
    divider_hovers: BTreeMap<SurfaceId, DividerHover>,
    last_layouts: BTreeMap<SurfaceId, SurfaceLayout>,
    surface_mounts: BTreeMap<SurfaceId, SurfaceMount>,
    floating_layers: BTreeMap<SurfaceId, Vec<LayerId>>,
    last_tab_strips: BTreeMap<(SurfaceId, NodeId), SolvedTabStrip>,
    initial_pop_out_placements: BTreeMap<SurfaceId, InitialPopOutPlacement>,
    pending_placement_updates: BTreeMap<SurfaceId, PendingPopOutPlacement>,
    pop_out_titles: BTreeMap<SurfaceId, String>,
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
            dockspace,
            instance_id: NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            id_salt: None,
            style_override: None,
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
            tab_press: None,
            middle_tab_press: None,
            last_tab_click: None,
            divider_hovers: BTreeMap::new(),
            last_layouts: BTreeMap::new(),
            surface_mounts: BTreeMap::new(),
            floating_layers: BTreeMap::new(),
            last_tab_strips: BTreeMap::new(),
            initial_pop_out_placements: BTreeMap::new(),
            pending_placement_updates: BTreeMap::new(),
            pop_out_titles: BTreeMap::new(),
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

    /// Returns whether a workspace gesture is armed or in progress, including external drags.
    #[must_use]
    pub const fn has_active_gesture(&self) -> bool {
        !matches!(self.gesture, Gesture::Idle) || self.dockspace.has_active_gesture()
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
        let mut plans = self.dockspace.pending_close_plans();
        if let Some(close) = &self.primary_close {
            for plan in &mut plans {
                plan.pending_items
                    .retain(|item| !close.approved.contains(&item.token));
            }
            plans.retain(|plan| !plan.pending_items.is_empty());
        }
        plans
    }

    /// Resolves a pending [`CloseToken`], rechecking the live scope against `viewer` before approval.
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> CloseResolution {
        if let Some(resolution) = self.resolve_primary_close(token, decision, viewer) {
            return resolution;
        }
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
        self.primary_close = None;
        self.pending_cross_viewport_drop = None;
        self.overflow_menu = None;
        self.last_overflow_menu_rect = None;
        self.context_menu = None;
        self.last_context_menu_rect = None;
        self.last_layouts.clear();
        self.last_tab_strips.clear();
        self.tab_scroll_offsets.clear();
        self.pending_tab_reveals.clear();
        self.revealed_closes.clear();
        self.used_tab_suffixes.clear();
        self.focused_nodes.clear();
        self.pending_focus_items.clear();
        self.tab_press = None;
        self.middle_tab_press = None;
        self.last_tab_click = None;
        self.divider_hovers.clear();
        invalidate_monitor_cache();
        self.drain_core_outputs();
        self.initial_pop_out_placements.retain(|&surface, initial| {
            if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
                return false;
            }
            *initial = self.dockspace.surface_viewport_placement(surface).map_or(
                InitialPopOutPlacement::DefaultSize,
                InitialPopOutPlacement::Saved,
            );
            true
        });
        self.pending_placement_updates.retain(|&surface, pending| {
            self.dockspace.surface_viewport_placement(surface) == Some(pending.placement)
        });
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
        self.tab_press = None;
        self.middle_tab_press = None;
        self.pending_cross_viewport_drop = None;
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
                            false,
                        ),
                        |ghost_ui, _| self.render_provisional(&prov, ghost_ui, viewer),
                    );
                }
            } else {
                #[cfg(feature = "native-multiview")]
                let native_managed = handles.is_some() && prov.native_configured;
                #[cfg(not(feature = "native-multiview"))]
                let native_managed = false;
                let builder = provisional_viewport_builder(
                    prov.bounds,
                    &prov.title,
                    prov.visible,
                    ctx.pixels_per_point(),
                    native_managed,
                );
                ctx.show_viewport_immediate(prov_vid, builder, |ghost_ui, class| {
                    #[cfg(feature = "native-multiview")]
                    if class != egui::ViewportClass::EmbeddedWindow
                        && let Some(handles) = handles
                        && let Some(state) = &mut self.provisional
                    {
                        state.native_configured = handles.update_provisional_window(
                            prov_vid,
                            state.bounds,
                            state.visible,
                            state.native_configured,
                        );
                    }
                    let _ = class;
                    self.render_provisional(&prov, ghost_ui, viewer);
                });
            }
        }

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

    fn pop_out_surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.dockspace
            .surfaces()
            .into_iter()
            .filter(|&sid| self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut))
    }

    fn show_pop_out(
        &mut self,
        sid: SurfaceId,
        index: usize,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        // An earlier viewport can retire a window in the current pass.
        if self.dockspace.surface_kind(sid) != Some(SurfaceKind::PopOut) {
            return;
        }
        let ctx = ui.ctx();
        let vid = self.viewport_id(sid);
        let title = self
            .pop_out_titles
            .get(&sid)
            .cloned()
            .or_else(|| {
                self.dockspace
                    .active_items(sid)
                    .into_iter()
                    .next()
                    .map(|item| viewer.title(item).text().to_owned())
            })
            .unwrap_or_else(|| format!("Window {}", sid.get()));
        let initial_placement = self.initial_pop_out_placements.remove(&sid);
        let content = ctx.content_rect();
        let offset = 56.0 + (index % 8) as f32 * 28.0;
        let position = content.min + Vec2::splat(offset);
        let embed = ctx.embed_viewports();
        let host_scale = ctx.pixels_per_point();
        let host_reports_frames = ctx.input(|input| {
            input.viewport().outer_rect.is_some() || input.viewport().inner_rect.is_some()
        });
        let fallback_bounds = if embed {
            Some(content)
        } else {
            ctx.input(|input| fallback_monitor_bounds(input.viewport()))
        };
        let mut builder =
            pop_out_viewport_builder(&title, initial_placement, host_scale, fallback_bounds);
        if let Some(InitialPopOutPlacement::Saved(placement)) = initial_placement {
            self.pending_placement_updates
                .insert(sid, PendingPopOutPlacement::new(placement));
        }
        if !embed
            && initial_placement.is_some()
            && egui::AreaState::load(ctx, Id::unique(vid)).is_none()
        {
            ctx.memory_mut(|memory| {
                memory.areas_mut().set_state(
                    LayerId::new(Order::Middle, Id::unique(vid)),
                    egui::AreaState {
                        pivot_pos: Some(position),
                        interactable: false,
                        ..Default::default()
                    },
                );
            });
        }
        if embed {
            let limit = (content.size() - Vec2::splat(82.0)).max(Vec2::splat(1.0));
            builder
                .inner_size
                .get_or_insert(Vec2::new(560.0, 420.0).min(limit));
            let position = builder.position.unwrap_or(position);
            let mut window = egui::Window::from_viewport(vid, builder)
                .title_bar(false)
                .drag_area(egui::WindowDrag::Off)
                .collapsible(false)
                .enabled(ui.is_enabled())
                .default_pos(position);
            if let Some(pending) = self.pending_placement_updates.remove(&sid) {
                let (pos, size, maximized) = placement_to_egui_rect(
                    pending.placement,
                    f64::from(host_scale),
                    fallback_bounds,
                );
                let (pos, size) = if maximized {
                    (content.min, content.size())
                } else {
                    (pos, size.min(content.size()))
                };
                window = window.current_pos(pos).min_size(size).max_size(size);
            }
            if let Some(response) = window.show(ctx, |pop_ui| {
                let drag_delta = self.render_embedded_header(sid, &title, pop_ui, viewer);
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        None,
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                }
                drag_delta
            }) && let Some(delta) = response.inner.filter(|delta| *delta != Vec2::ZERO)
            {
                let layer = embedded_window_layer(vid);
                if let Some(mut area) = egui::AreaState::load(ctx, layer.id) {
                    let bounds = area.rect();
                    let upper = (content.max - bounds.size()).max(content.min);
                    area.set_left_top_pos((bounds.min + delta).clamp(content.min, upper));
                    ctx.memory_mut(|memory| memory.areas_mut().set_state(layer, area));
                    ctx.move_to_top(layer);
                    ctx.request_repaint();
                }
            }
        } else {
            ctx.show_viewport_immediate(vid, builder, |pop_ui, _| {
                self.handle_pop_out_close_request(sid, pop_ui.ctx(), viewer);
                let monitor = fallback_bounds
                    .map(|rect| rect / (pop_ui.ctx().pixels_per_point() / host_scale));
                if !self.apply_pending_pop_out_placement(
                    sid,
                    vid,
                    pop_ui.ctx(),
                    monitor,
                    host_reports_frames,
                    #[cfg(feature = "native-multiview")]
                    handles,
                ) {
                    self.record_pop_out_placement(
                        sid,
                        vid,
                        pop_ui.ctx(),
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                }
                if self.dockspace.surface_kind(sid) == Some(SurfaceKind::PopOut) {
                    self.render_surface_internal(
                        sid,
                        Some(vid),
                        pop_ui,
                        viewer,
                        #[cfg(feature = "native-multiview")]
                        handles,
                    );
                }
            });
        }
    }

    fn mark_item_rendered(&mut self, ctx: &Context, item: ItemId) -> bool {
        if self.render_context.as_ref() != Some(ctx) {
            self.render_context = Some(ctx.clone());
            self.render_passes.clear();
        }
        let pass = self.render_passes.entry(ctx.viewport_id()).or_default();
        let number = ctx.cumulative_pass_nr();
        if pass.number != number {
            pass.number = number;
            pass.rendered_items.clear();
        }
        pass.rendered_items.insert(item)
    }

    #[cfg(feature = "native-multiview")]
    fn set_native_tear_off_available(
        &mut self,
        handles: Option<&impl NativeViewportHandles>,
        ctx: &Context,
    ) {
        let available =
            handles.is_some_and(|handles| handles.can_sample_desktop(ctx.viewport_id()));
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
                .is_some_and(|item| !self.mark_item_rendered(ui.ctx(), item))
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
        title: &str,
        ui: &mut Ui,
        viewer: &mut impl PaneViewer,
    ) -> Vec2 {
        let scope = CloseScope::Surface(surface);
        let style = self.resolve_style(ui.visuals());
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), style.floating_title_height),
            Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            top_corners(style.floating_corner_radius),
            style.floating_title_bg,
        );
        painter.line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            style.border_stroke(),
        );
        let close = Rect::from_min_size(
            rect.right_top() - Vec2::X * ACTION_BUTTON_WIDTH,
            Vec2::new(ACTION_BUTTON_WIDTH, rect.height()),
        );
        let dock_back = close.translate(-Vec2::X * ACTION_BUTTON_WIDTH);
        let label_rect = Rect::from_min_max(rect.min, Pos2::new(dock_back.min.x, rect.max.y));
        painter.with_clip_rect(label_rect).text(
            Pos2::new(rect.min.x + 10.0, rect.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(13.0),
            style.text_active,
        );
        let id = self.widget_id(("embedded_header", surface));
        let drag = ui
            .interact(label_rect, id.with("drag"), Sense::DRAG)
            .on_hover_cursor(CursorIcon::Grab);
        let interactive = allows_workspace_interaction(ui) && !self.gesture.blocks_widgets();
        if interactive
            && pointer_press(ui.ctx(), PointerButton::Primary).is_some_and(|pos| {
                label_rect.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
            })
        {
            self.claim_keyboard(surface, ui.ctx());
        }
        if action_button(
            ui,
            dock_back,
            id,
            ActionIcon::DockBack,
            "Dock Back",
            interactive && self.dockspace.can_dock_back(surface).is_ok(),
            &style,
        ) {
            let _ = self.dock_surface_back(surface);
        } else if action_button(
            ui,
            close,
            id,
            ActionIcon::Close,
            "Close window",
            interactive && self.can_close_scope(scope, viewer),
            &style,
        ) {
            let _ = self.request_close(scope, viewer);
        }
        if interactive && drag.dragged_by(PointerButton::Primary) {
            drag.drag_delta()
        } else {
            Vec2::ZERO
        }
    }

    /// Handles a close request from the primary viewport, including pane close confirmations.
    ///
    /// Call this from the primary viewport on every update. With `eframe`, use `App::logic` so
    /// that close requests are also handled while the window is hidden. Use [`Self::resolve_close`]
    /// for deferred decisions. A veto keeps every surface open and a fresh close request can retry.
    /// Returns `true` when the current request is accepted. After asynchronous approval the
    /// workspace sends a new primary `Close` command to resume shutdown.
    pub fn handle_primary_viewport_close_request(
        &mut self,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        let requested = ctx.input(|input| input.viewport().close_requested());
        if let Some(close) = self.primary_close.take() {
            if self.primary_close_is_valid(&close, viewer) {
                self.primary_close = Some(close);
            } else {
                self.cancel_primary_close(&close);
            }
        } else if requested && let Some(close) = self.begin_primary_close(ctx, viewer) {
            if close.remaining() != 0 {
                self.primary_close = Some(close);
            } else if self.complete_primary_close(&close, viewer).is_ok() {
                return true;
            } else {
                self.cancel_primary_close(&close);
            }
        }
        if requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.request_repaint();
        }
        false
    }

    fn primary_close_surfaces(&self) -> Vec<SurfaceId> {
        let mut surfaces = vec![self.dockspace.primary_surface()];
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            surfaces.extend(self.pop_out_surfaces());
        }
        surfaces
    }

    fn begin_primary_close(
        &mut self,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) -> Option<PrimaryClose> {
        let surfaces = self.primary_close_surfaces();
        let mut needs_confirmation = Vec::new();
        let existing = self.dockspace.pending_close_plans();
        for &surface in &surfaces {
            let scope = CloseScope::Surface(surface);
            if !self.can_close_scope(scope, viewer) {
                return None;
            }
            let plan = existing.iter().find(|plan| plan.scope == scope);
            if plan.is_some()
                || self.scope_items(scope).into_iter().any(|item| {
                    self.dockspace.policy().effective_close(item) == ClosePolicy::Confirm
                })
            {
                needs_confirmation.push((scope, plan.cloned()));
            }
        }
        // A root shutdown takes ownership of all affected panes. Existing whole-surface
        // plans can join it directly. Replace overlapping tab/group plans so a pane cannot
        // be closed independently by an older confirmation while the cascade is pending.
        let superseded = existing
            .iter()
            .filter(|plan| {
                !matches!(plan.scope, CloseScope::Surface(_))
                    && self.scope_in_surfaces(plan.scope, &surfaces)
            })
            .filter_map(|plan| plan.pending_items.first().map(|item| item.token))
            .collect::<Vec<_>>();

        let (plans, new_approvals) = self
            .dockspace
            .try_transaction(|dockspace| {
                for token in superseded {
                    dockspace.resolve_close(token, CloseDecision::Veto);
                }
                let mut plans = Vec::new();
                let mut new_approvals = Vec::new();
                for (scope, existing) in needs_confirmation {
                    if let Some(plan) = existing {
                        plans.push(plan);
                    } else if let Ok(CloseOutcome::Pending(plan)) = dockspace.request_close(scope) {
                        new_approvals.extend(plan.pending_items.iter().copied());
                        plans.push(plan);
                    } else {
                        return Err(DockError::InvalidLayout("expected a pending close plan"));
                    }
                }
                Ok((plans, new_approvals))
            })
            .ok()?;
        let mut close = PrimaryClose {
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
            surfaces,
            plans,
            approved: BTreeSet::new(),
        };
        for approval in new_approvals {
            match viewer.on_close_request(approval.item, approval.token) {
                Some(CloseDecision::Approve) => {
                    close.approved.insert(approval.token);
                }
                Some(CloseDecision::Veto) => {
                    self.cancel_primary_close(&close);
                    return None;
                }
                None => {}
            }
        }
        self.drain_core_outputs();
        Some(close)
    }

    fn primary_close_is_valid(&self, close: &PrimaryClose, viewer: &impl PaneViewer) -> bool {
        close.surfaces == self.primary_close_surfaces()
            && close
                .surfaces
                .iter()
                .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer))
            && {
                let live = self.dockspace.pending_close_plans();
                close.plans.iter().all(|plan| live.contains(plan))
            }
    }

    fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> Option<CloseResolution> {
        let plan = self
            .primary_close
            .as_ref()?
            .plans
            .iter()
            .find(|plan| plan.pending_items.iter().any(|item| item.token == token))?;
        let (request_id, scope) = (plan.request_id, plan.scope);
        let mut close = self.primary_close.take()?;
        if close.approved.contains(&token) {
            self.primary_close = Some(close);
            return Some(CloseResolution::Stale);
        }
        if decision == CloseDecision::Approve && self.primary_close_is_valid(&close, viewer) {
            close.approved.insert(token);
            let remaining = close.remaining();
            if remaining != 0 {
                self.primary_close = Some(close);
                return Some(CloseResolution::Waiting {
                    request_id,
                    remaining,
                });
            }
            if let Ok(closed_items) = self.complete_primary_close(&close, viewer) {
                close
                    .ctx
                    .send_viewport_cmd_to(close.viewport, ViewportCommand::Close);
                // egui-winit delivers the close event on the next pass.
                close.ctx.request_repaint_of(close.viewport);
                let closed_surface = match scope {
                    CloseScope::Surface(surface)
                        if self.dockspace.surface_kind(surface).is_none() =>
                    {
                        Some(surface)
                    }
                    _ => None,
                };
                return Some(CloseResolution::Completed {
                    request_id,
                    closed_items,
                    closed_surface,
                });
            }
        }
        let result = self.dockspace.resolve_close(token, CloseDecision::Veto);
        self.cancel_primary_close(&close);
        Some(result)
    }

    fn complete_primary_close(
        &mut self,
        close: &PrimaryClose,
        viewer: &impl PaneViewer,
    ) -> Result<Vec<ItemId>, DockError> {
        let invalidated = || DockError::PolicyRejected("primary close is no longer valid");
        if !self.primary_close_is_valid(close, viewer) {
            return Err(invalidated());
        }
        let viewports = if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.pop_out_viewports()
        } else {
            Vec::new()
        };
        // Core close plans commit per surface. Hold their approvals until they can all commit
        // together, including surfaces that would otherwise close synchronously.
        let closed = self.dockspace.try_transaction(|dockspace| {
            let mut closed = Vec::new();
            for &surface in &close.surfaces {
                let scope = CloseScope::Surface(surface);
                if let Some(plan) = close.plans.iter().find(|plan| plan.scope == scope) {
                    let (last, earlier) =
                        plan.pending_items.split_last().ok_or_else(invalidated)?;
                    for item in earlier {
                        if !matches!(
                            dockspace.resolve_close(item.token, CloseDecision::Approve),
                            CloseResolution::Waiting { .. }
                        ) {
                            return Err(invalidated());
                        }
                    }
                    let CloseResolution::Completed { closed_items, .. } =
                        dockspace.resolve_close(last.token, CloseDecision::Approve)
                    else {
                        return Err(invalidated());
                    };
                    closed.extend(closed_items);
                } else if let Ok(CloseOutcome::Closed { items }) = dockspace.request_close(scope) {
                    closed.extend(items);
                } else {
                    return Err(invalidated());
                }
            }
            Ok(closed)
        })?;
        self.cancel_active_gestures();
        self.drain_core_outputs();
        for viewport in viewports {
            close
                .ctx
                .send_viewport_cmd_to(viewport, ViewportCommand::Close);
            close.ctx.request_repaint_of(viewport);
        }
        Ok(closed)
    }

    fn cancel_primary_close(&mut self, close: &PrimaryClose) {
        for plan in &close.plans {
            for item in &plan.pending_items {
                if self
                    .dockspace
                    .resolve_close(item.token, CloseDecision::Veto)
                    != CloseResolution::Stale
                {
                    break;
                }
            }
        }
        self.drain_core_outputs();
    }

    /// Cascades close commands for an already accepted shutdown.
    ///
    /// Use [`Self::handle_primary_viewport_close_request`] to consult pane close policies.
    /// Standard `eframe` stops all viewports when its root exits, even without this hook.
    pub fn on_primary_viewport_closing(&mut self, ctx: &Context) {
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.close_all_pop_out_viewports(ctx);
        }
    }

    /// Sends `ViewportCommand::Close` to every open pop-out and provisional OS viewport.
    pub fn close_all_pop_out_viewports(&mut self, ctx: &Context) {
        let viewports = self.pop_out_viewports();
        let _ = self.cancel_active_gestures();
        for viewport in viewports {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Close);
            ctx.request_repaint_of(viewport);
        }
    }

    fn pop_out_viewports(&self) -> Vec<ViewportId> {
        self.pop_out_surfaces()
            .chain(self.provisional.iter().map(|prov| prov.surface))
            .map(|surface| self.viewport_id(surface))
            .collect()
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
                    if self
                        .pending_cross_viewport_drop
                        .as_ref()
                        .is_some_and(|drop| drop.surface == surface)
                    {
                        self.pending_cross_viewport_drop = None;
                        self.dockspace.cancel_drag();
                    }
                    self.middle_tab_press
                        .take_if(|press| press.surface == surface);
                    self.last_layouts.remove(&surface);
                    if let Some(viewport) = self
                        .surface_mounts
                        .remove(&surface)
                        .and_then(|m| m.viewport)
                        && !self
                            .surface_mounts
                            .values()
                            .any(|m| m.viewport == Some(viewport))
                    {
                        self.render_passes.remove(&viewport);
                    }
                    self.focused_nodes.remove(&surface);
                    self.divider_hovers.remove(&surface);
                    self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
                    self.pending_tab_reveals
                        .retain(|(sid, _), _| *sid != surface);
                    self.revealed_closes.retain(|(sid, _), _| *sid != surface);
                    self.used_tab_suffixes.retain(|(sid, _), _| *sid != surface);
                    self.pending_activate_surfaces.retain(|sid| *sid != surface);
                    self.pending_focus_items.remove(&surface);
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
                        self.pending_placement_updates
                            .insert(surface, PendingPopOutPlacement::new(placement));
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
                    if let Some(loc) = self.dockspace.item_location(item)
                        && loc.visible
                        && loc.surface == surface
                    {
                        self.queue_managed_focus(surface);
                        self.pending_focus_items.insert(surface, item);
                        if loc.tab_index.is_some() {
                            self.focus_tab(surface, loc.node, TabKey::Item(item));
                        } else {
                            let focus_node = self
                                .dockspace
                                .focusable_tabs_nodes(surface)
                                .into_iter()
                                .rev()
                                .find(|&tabs| self.dockspace.items_in_node(tabs).contains(&item))
                                .unwrap_or(loc.node);
                            self.focused_nodes.insert(surface, focus_node);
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
        let mut visible = self
            .drag_source_items()
            .into_iter()
            .filter(|item| self.dockspace.is_item_open(*item));
        let first = visible.next()?;
        visible.next().is_none().then_some(first)
    }

    fn drag_source_items(&self) -> Vec<ItemId> {
        let Some(source) = self.dockspace.active_drag_source() else {
            return Vec::new();
        };
        match source {
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => vec![item],
            DragSource::Pane(node)
            | DragSource::Tabs(node)
            | DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            } => self.dockspace.items_in_node(node),
            DragSource::Root(root) => self.dockspace.items_in_root(root),
            DragSource::Floating(floating) => self
                .gesture
                .surface()
                .and_then(|surface| self.dockspace.floating_root(surface, floating))
                .map_or_else(Vec::new, |root| self.dockspace.items_in_root(root)),
        }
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
        fallback_bounds: Option<Rect>,
        host_reports_frames: bool,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) -> bool {
        let Some(pending) = self.pending_placement_updates.get_mut(&surface) else {
            return false;
        };
        let placement = pending.placement;
        #[cfg(feature = "native-multiview")]
        if let Some(handles) = handles {
            match apply_native_viewport_placement(vid, placement, handles) {
                NativePlacementUpdate::Applied(placement) => {
                    self.pending_placement_updates.remove(&surface);
                    let _ = self.dockspace.record_viewport_placement(surface, placement);
                    return true;
                }
                NativePlacementUpdate::Retry => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return true;
                }
                NativePlacementUpdate::Unavailable => {}
            }
        }
        let (minimized, maximized, frame_size) = ctx.input(|input| {
            let info = input.viewport();
            (
                info.minimized == Some(true),
                info.maximized == Some(true),
                info.outer_rect
                    .zip(info.inner_rect)
                    .filter(|(outer, inner)| {
                        outer.is_positive()
                            && outer.is_finite()
                            && inner.is_positive()
                            && inner.is_finite()
                    })
                    .map(|(outer, inner)| (outer.size() - inner.size()).max(Vec2::ZERO)),
            )
        });
        if !pending.restore_requested && (minimized || maximized) {
            ctx.send_viewport_cmd_to(vid, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(false));
            pending.restore_requested = true;
            ctx.request_repaint();
            return true;
        }
        // Wait until the decorated frame has been realized. While a correction is pending,
        // keep the saved outer bounds instead of recording the temporary inner-size hint.
        let frame_size = match frame_size {
            Some(frame_size) => frame_size,
            // Some integrations (e.g. Wayland) cannot report desktop window rectangles.
            // Preserve their size and presentation-state restore using the available geometry.
            None if !host_reports_frames && !minimized => Vec2::ZERO,
            None => return true,
        };
        let (pos, size, maximized) = placement_to_egui_rect(
            placement,
            f64::from(ctx.pixels_per_point()),
            fallback_bounds,
        );
        ctx.send_viewport_cmd_to(vid, ViewportCommand::OuterPosition(pos));
        ctx.send_viewport_cmd_to(
            vid,
            ViewportCommand::InnerSize((size - frame_size).max(Vec2::splat(1.0))),
        );
        ctx.send_viewport_cmd_to(vid, ViewportCommand::Maximized(maximized));
        self.pending_placement_updates.remove(&surface);
        if let Ok(bounds) = PhysicalRect::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(size.x),
            f64::from(size.y),
        ) {
            let ppp = ctx.pixels_per_point();
            let scale_factor =
                ctx.input(|input| input.viewport().native_pixels_per_point.unwrap_or(ppp));
            let _ = self.dockspace.record_viewport_placement(
                surface,
                ViewportPlacement {
                    bounds,
                    coordinate_space: dockspace::ViewportCoordinateSpace::Logical,
                    scale_factor: f64::from(scale_factor).max(0.25),
                    state: placement.state,
                },
            );
        }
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
        let previous = self.dockspace.surface_viewport_placement(surface);
        let egui_placement = || ctx.input(|i| viewport_placement_from_egui(i.viewport(), ppp));
        let fallback = || {
            egui_placement().map(|placement| {
                if placement.state == ViewportWindowState::Maximized {
                    previous
                        .unwrap_or(placement)
                        .with_state(ViewportWindowState::Maximized)
                } else {
                    placement
                }
            })
        };
        #[cfg(feature = "native-multiview")]
        let placement = match handles.map_or(NativePlacementResult::Unavailable, |h| {
            native_viewport_placement(
                vid,
                ctx.input(|i| i.viewport().native_pixels_per_point.unwrap_or(ppp)),
                h,
            )
        }) {
            NativePlacementResult::Ready(p) => Some(p),
            NativePlacementResult::StateOnly(state) => previous
                .or_else(egui_placement)
                .map(|placement| placement.with_state(state)),
            NativePlacementResult::Minimized => None,
            NativePlacementResult::Unavailable => fallback(),
        };
        #[cfg(not(feature = "native-multiview"))]
        let placement = {
            let _ = vid;
            fallback()
        };
        let Some(placement) = placement else {
            // Minimized window: preserve previously recorded normal placement untouched.
            return;
        };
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
    /// Returns `Vetoed` for scopes already participating in a pending primary close cascade.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        if self
            .primary_close
            .as_ref()
            .is_some_and(|close| self.scope_in_surfaces(scope, &close.surfaces))
            || !self.can_close_scope(scope, viewer)
        {
            return Ok(CloseOutcome::Vetoed);
        }
        let existing = self
            .dockspace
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
                .to_layout()
                .surfaces
                .iter()
                .find(|candidate| candidate.id == surface)
                .into_iter()
                .flat_map(surface_roots)
                .flat_map(|root| self.dockspace.items_in_root(root))
                .collect(),
        }
    }

    fn scope_in_surfaces(&self, scope: CloseScope, surfaces: &[SurfaceId]) -> bool {
        if let CloseScope::Surface(surface) = scope {
            return surfaces.contains(&surface);
        }
        self.scope_items(scope).into_iter().any(|item| {
            self.dockspace
                .item_location(item)
                .is_some_and(|location| surfaces.contains(&location.surface))
        })
    }

    fn can_pop_out_from(&self, surface: SurfaceId, source: DragSource) -> bool {
        if self.dockspace.can_pop_out(source).is_err() {
            return false;
        }
        if self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
            return true;
        }
        let layout = self.dockspace.to_layout();
        let visible = |item: &ItemId| !layout.hidden_items.contains(item);
        let moved = match source {
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => usize::from(visible(&item)),
            DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            }
            | DragSource::Pane(node)
            | DragSource::Tabs(node) => self
                .dockspace
                .items_in_node(node)
                .iter()
                .filter(|item| visible(item))
                .count(),
            DragSource::Floating(id) => {
                self.dockspace.floating_root(surface, id).map_or(0, |root| {
                    self.dockspace
                        .items_in_root(root)
                        .iter()
                        .filter(|item| visible(item))
                        .count()
                })
            }
            DragSource::Root(root) => self
                .dockspace
                .items_in_root(root)
                .iter()
                .filter(|item| visible(item))
                .count(),
        };
        layout
            .surfaces
            .iter()
            .find(|candidate| candidate.id == surface)
            .into_iter()
            .flat_map(surface_roots)
            .flat_map(|root| self.dockspace.items_in_root(root))
            .filter(visible)
            .take(moved + 1)
            .count()
            > moved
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
        let interactive = allows_workspace_interaction(ui);
        let any_press = any_pointer_press(&ctx);
        let presented_press =
            any_press.and_then(|pos| self.presented_press(surface, pos, avail, ui));
        self.remember_surface_mount(surface, viewport, ui);
        if self
            .tab_press
            .as_ref()
            .is_some_and(|press| press.target.surface == surface)
            && (!interactive
                || ctx.input(|input| {
                    !input.focused
                        || input.viewport().focused == Some(false)
                        || input.pointer.button_pressed(PointerButton::Primary)
                }))
        {
            self.tab_press = None;
        }
        if self
            .middle_tab_press
            .is_some_and(|press| press.surface == surface)
            && ctx.input(|input| {
                !input.focused
                    || input.viewport().focused == Some(false)
                    || input.pointer.button_pressed(PointerButton::Middle)
                    || (!input.pointer.button_down(PointerButton::Middle)
                        && !input.pointer.button_clicked(PointerButton::Middle))
            })
        {
            self.middle_tab_press = None;
        }
        if let Some(mut drop) = self
            .pending_cross_viewport_drop
            .take_if(|drop| drop.surface == surface)
        {
            let valid = self
                .dock_point(surface, to_egui_pos(drop.point, avail), &ctx)
                .is_some();
            // All immediate children share the enclosing workspace pass. A child can run
            // more than one egui pass while the source is still on its original pass.
            let pass = if self.host_effects.is_none() && surface != self.dockspace.primary_surface()
            {
                ctx.cumulative_pass_nr_for(ctx.parent_viewport_id())
            } else {
                ctx.cumulative_pass_nr()
            };
            if valid && drop.first_target_pass.is_none_or(|first| first == pass) {
                drop.first_target_pass = Some(pass);
                self.pending_cross_viewport_drop = Some(drop);
                ctx.request_repaint();
            } else {
                self.finish_tab_drag(valid, &ctx);
                self.drain_core_outputs();
            }
        }
        if !interactive {
            if self
                .overflow_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            {
                self.dismiss_overflow_menu(&ctx);
            }
            if self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            {
                self.dismiss_context_menu(&ctx);
            }
        }
        if avail.width() < 1.0 || avail.height() < 1.0 {
            return;
        }
        ui.allocate_rect(avail, Sense::hover());
        ui.painter()
            .rect_filled(avail, CornerRadius::ZERO, style.workspace_bg);

        let now = Duration::from_secs_f64(ctx.input(|i| i.time.max(0.0)));
        let Some(mut solved) = self.solve_layout(surface, avail, now, &style, viewer) else {
            return;
        };
        let mut tab_bars = self.prepare_surface(&solved, ui, &style, viewer);

        let pressed_float = presented_press.map_or_else(
            || {
                any_press
                    .and_then(|pos| self.dock_point(surface, pos, &ctx))
                    .and_then(|point| self.visible_float_at(&solved, point))
                    .map(|floating| floating.id)
            },
            |press| press.floating,
        );
        let lifted = matches!(self.gesture, Gesture::Idle)
            && pressed_float
                .is_some_and(|id| self.dockspace.bring_floating_to_front(surface, id) == Ok(true));
        let observing_gesture = self.gesture.surface() == Some(surface);
        if observing_gesture && !interactive {
            self.cancel_active_gestures();
        } else if observing_gesture && self.pending_cross_viewport_drop.is_none() {
            self.step_active_gestures(
                surface,
                avail,
                now,
                ui,
                &style,
                viewer,
                &mut tab_bars,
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
        self.update_focus(&solved, any_press, presented_press, ui);
        let shortcut_version = self.dockspace.version();
        self.handle_tab_shortcuts(&solved, any_press, ui, viewer);
        if self.dockspace.version() != shortcut_version {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                self.clear_floating_layers(surface, &ctx);
                return;
            };
            tab_bars = self.prepare_surface(&current, ui, &style, viewer);
            solved = current;
            self.update_focus(&solved, None, None, ui);
        }
        let interaction_pos = any_press
            .or_else(|| ctx.input(|input| input.pointer.press_origin()))
            .or(pointer_pos);
        let top_floating_at_pointer = presented_press.map_or_else(
            || {
                interaction_pos.and_then(|pos| {
                    let point = to_local_point(pos, avail);
                    self.visible_float_at(&solved, point).map(|fl| fl.id)
                })
            },
            |press| press.floating,
        );
        let occluded = !interactive
            || presented_press.map_or_else(
                || interaction_pos.is_some_and(|pos| self.dock_point(surface, pos, &ctx).is_none()),
                |press| !press.accessible,
            );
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
        let was_dragging = self.dockspace.active_drag_source().is_some();
        if let Some(main_tree) = &solved.main {
            self.render_tree_chrome(
                surface,
                avail,
                main_tree,
                occluded || top_floating_at_pointer.is_some(),
                presented_press,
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
                presented_press,
                ui,
                &style,
                viewer,
                &tab_bars,
            );
        }

        self.render_surface_splitters_and_junctions(
            avail,
            &solved,
            occluded || top_floating_at_pointer.is_some(),
            ui,
            &style,
            viewer,
        );

        for (rank, fl) in solved.contained.iter().enumerate() {
            let blocked = occluded || top_floating_at_pointer.is_some_and(|top| top != fl.id);
            if !self.is_dragged_float(fl.id) {
                self.render_floating(
                    surface,
                    avail,
                    fl,
                    rank,
                    blocked,
                    presented_press,
                    ui,
                    &style,
                    viewer,
                    &tab_bars,
                );
            }
        }

        if interactive {
            self.finish_tab_click(&solved, &ctx, viewer);
        }
        if !ctx.input(|input| input.pointer.primary_down()) {
            self.tab_press
                .take_if(|press| press.target.surface == surface);
        }
        self.render_overflow_menu(surface, avail, &solved, popup_wheel_y, ui, &style, viewer);
        self.render_context_menu(surface, &solved, popup_wheel_y, ui, &style, viewer);
        self.drain_core_outputs();
        if self.dockspace.version() != version
            || self.dockspace.is_resizing() != was_resizing
            || self.dockspace.active_drag_source().is_some() != was_dragging
        {
            ctx.request_repaint();
            let Some(current) = self.solve_layout(surface, avail, now, &style, viewer) else {
                for rank in 0..solved.contained.len() {
                    Self::clear_layer_paint(
                        &ctx,
                        self.floating_layer(surface, rank, ui.layer_id()),
                    );
                }
                self.clear_floating_layers(surface, &ctx);
                return;
            };
            let bars = self.prepare_surface(&current, ui, &style, viewer);
            let floats_changed = solved.contained != current.contained
                || self.dockspace.active_drag_source().is_some() != was_dragging;
            if floats_changed {
                // Keep floating chrome, z-order, and titlebar hit bounds synchronized with pane
                // bodies when a floating move/resize, unzoom, or menu action mutates `contained`.
                for rank in 0..solved.contained.len() {
                    Self::clear_layer_paint(
                        &ctx,
                        self.floating_layer(surface, rank, ui.layer_id()),
                    );
                }
                for (rank, frame) in current.contained.iter().enumerate() {
                    if !self.is_dragged_float(frame.id) {
                        self.render_floating(
                            surface, avail, frame, rank, true, None, ui, &style, viewer, &bars,
                        );
                    }
                }
            }
            solved = current;
        }
        self.render_surface_contents(&solved, avail, ui, &style, viewer);
        match self.gesture {
            Gesture::Drag { .. } => ctx.set_cursor_icon(CursorIcon::Grabbing),
            Gesture::Resize { cursor, .. } => ctx.set_cursor_icon(cursor),
            _ => {}
        }
        if interactive && let Some(overlay) = &solved.overlay {
            self.render_overlay(&solved, avail, overlay, ui, &style);
        }
        if !ctx.input(|input| input.pointer.button_down(PointerButton::Middle)) {
            self.middle_tab_press
                .take_if(|press| press.surface == surface);
        }
        if self
            .divider_hovers
            .get(&surface)
            .is_some_and(|hover| hover.pass != ctx.cumulative_pass_nr())
        {
            self.divider_hovers.remove(&surface);
        }
    }

    fn focus_target_at(&self, solved: &SurfaceLayout, point: LogicalPoint) -> Option<NodeId> {
        let surface = solved.surface;
        if let Some(frame) = self.visible_float_at(solved, point) {
            focus_at(&frame.tree, point).or_else(|| {
                let mut targets = frame
                    .tree
                    .tabs
                    .iter()
                    .filter(|tabs| tabs.selected.is_some());
                targets
                    .clone()
                    .find(|tabs| self.focused_nodes.get(&surface) == Some(&tabs.node))
                    .or_else(|| targets.next())
                    .map(|tabs| tabs.node)
                    .or_else(|| frame.tree.panes.first().map(|pane| pane.node))
            })
        } else {
            solved
                .main
                .iter()
                .chain(
                    solved
                        .edge_docks
                        .iter()
                        .filter_map(|dock| dock.tree.as_ref()),
                )
                .find_map(|tree| focus_at(tree, point))
        }
    }

    fn update_focus(
        &mut self,
        solved: &SurfaceLayout,
        press: Option<Pos2>,
        presented_press: Option<PresentedPress>,
        ui: &Ui,
    ) {
        let surface = solved.surface;
        let ctx = ui.ctx();
        let interactive = allows_workspace_interaction(ui);
        let canonical_focus = |node: NodeId| -> Option<NodeId> {
            let root_clip = |root| {
                solved
                    .contained
                    .iter()
                    .find(|floating| floating.root == root)
                    .map_or(solved.bounds, |floating| floating.clip_bounds)
            };
            let root_open = |root| {
                !solved
                    .edge_docks
                    .iter()
                    .any(|dock| dock.root == root && (!dock.open || dock.auto_collapsed))
            };
            if solved.all_tabs().any(|tabs| {
                tabs.node == node
                    && tabs.selected.is_some()
                    && root_open(tabs.root)
                    && tabs.bounds.intersect(root_clip(tabs.root)).is_some()
            }) {
                return Some(node);
            }
            let pane = solved.all_panes().find(|pane| {
                pane.node == node
                    && root_open(pane.root)
                    && pane.clip_bounds.intersect(root_clip(pane.root)).is_some()
            })?;
            if let Some(enclosing) = solved
                .all_tabs()
                .filter(|tabs| {
                    tabs.root == pane.root
                        && self.dockspace.items_in_node(tabs.node).contains(&pane.item)
                })
                .last()
            {
                return (enclosing.selected.is_some()
                    && root_open(enclosing.root)
                    && enclosing
                        .bounds
                        .intersect(root_clip(enclosing.root))
                        .is_some())
                .then_some(enclosing.node);
            }
            Some(pane.node)
        };
        if interactive && !self.gesture.blocks_widgets() {
            let hit = presented_press.map_or_else(
                || {
                    press
                        .and_then(|pos| self.dock_point(surface, pos, ctx))
                        .and_then(|point| self.focus_target_at(solved, point))
                },
                |press| press.focus,
            );
            if let Some(node) = hit.and_then(canonical_focus) {
                self.focused_nodes.insert(surface, node);
                self.claim_keyboard(surface, ctx);
                return;
            }
        }
        if let Some(node) = self
            .focused_nodes
            .get(&surface)
            .copied()
            .and_then(canonical_focus)
        {
            self.focused_nodes.insert(surface, node);
        } else {
            let main_tabs = || solved.main.iter().flat_map(|tree| &tree.tabs);
            let default_focus = main_tabs()
                .find(|tabs| tabs.is_central && tabs.selected.is_some())
                .or_else(|| main_tabs().find(|tabs| tabs.selected.is_some()))
                .or_else(|| solved.all_tabs().find(|tabs| tabs.selected.is_some()))
                .map(|tabs| tabs.node)
                .or_else(|| {
                    solved
                        .all_panes()
                        .find_map(|pane| canonical_focus(pane.node))
                });
            if let Some(node) = default_focus {
                self.focused_nodes.insert(surface, node);
            } else {
                self.focused_nodes.remove(&surface);
            }
        }
        let owner_id = keyboard_owner_id(ctx.viewport_id());
        let owner = ctx.data(|data| data.get_temp::<KeyboardOwner>(owner_id));
        let available = owner.is_none_or(|owner| {
            ctx.cumulative_pass_nr().saturating_sub(owner.pass) > 1
                || (owner.instance == self.instance_id
                    && self.dockspace.surface_kind(owner.surface).is_none())
        });
        let requested = self
            .pending_focus_items
            .get(&surface)
            .is_some_and(|item| solved.all_panes().any(|pane| pane.item == *item));
        if self.owns_keyboard(surface, ctx)
            || (interactive
                && (requested || (available && self.focused_nodes.contains_key(&surface))))
        {
            self.claim_keyboard(surface, ctx);
        }
    }

    fn claim_keyboard(&self, surface: SurfaceId, ctx: &Context) {
        let id = keyboard_owner_id(ctx.viewport_id());
        let pass = ctx.cumulative_pass_nr();
        let previous_accents = ctx.data_mut(|data| {
            let previous = data.get_temp::<KeyboardOwner>(id);
            if previous.is_some_and(|owner| {
                owner.instance == self.instance_id && owner.surface == surface && owner.pass == pass
            }) {
                return None;
            }
            data.insert_temp(
                id,
                KeyboardOwner {
                    instance: self.instance_id,
                    surface,
                    pass,
                },
            );
            let accents = data.remove_temp::<KeyboardAccents>(id);
            accents.filter(|_| previous.is_some_and(|owner| owner.pass == pass))
        });
        if let Some(accents) = previous_accents {
            ctx.graphics_mut(|graphics| {
                for (layer, index) in accents.0 {
                    graphics.entry(layer).set(index, Rect::NOTHING, Shape::Noop);
                }
            });
        }
    }

    fn owns_keyboard(&self, surface: SurfaceId, ctx: &Context) -> bool {
        ctx.data(|data| data.get_temp::<KeyboardOwner>(keyboard_owner_id(ctx.viewport_id())))
            .is_some_and(|owner| owner.instance == self.instance_id && owner.surface == surface)
    }

    fn node_has_focus(&self, surface: SurfaceId, node: NodeId, ui: &Ui) -> bool {
        self.focused_nodes.get(&surface) == Some(&node)
            && self.owns_keyboard(surface, ui.ctx())
            && allows_workspace_interaction(ui)
    }

    fn focus_tab(&mut self, surface: SurfaceId, node: NodeId, key: TabKey) {
        self.focused_nodes.insert(surface, node);
        self.pending_tab_reveals.insert((surface, node), key);
    }

    fn handle_tab_shortcuts(
        &mut self,
        solved: &SurfaceLayout,
        press: Option<Pos2>,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
    ) {
        let surface = solved.surface;
        let ctx = ui.ctx();
        if !allows_workspace_interaction(ui)
            || !self.owns_keyboard(surface, ctx)
            || press.is_some_and(|pos| self.dock_point(surface, pos, ctx).is_none())
            || self.gesture.blocks_widgets()
            || self
                .overflow_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            || self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            || !ctx.input(|input| input.focused && input.viewport().focused != Some(false))
        {
            return;
        }
        let Some(&focused) = self.focused_nodes.get(&surface) else {
            return;
        };
        let tabs = solved.all_tabs().find(|tabs| tabs.node == focused);
        let wants_keyboard = ctx.egui_wants_keyboard_input();
        let shortcut = ctx.input_mut(|input| {
            let (index, action) = input.events.iter().enumerate().find_map(|(index, event)| {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    return None;
                };
                if modifiers.alt {
                    return None;
                }
                let ctrl = modifiers.ctrl && !modifiers.mac_cmd;
                let close_modifier =
                    ctrl || (cfg!(target_os = "macos") && (modifiers.mac_cmd || modifiers.command));
                let node = match key {
                    Key::Tab if ctrl => self.switchable_tab_node(solved, focused, tabs)?,
                    Key::W if close_modifier && !modifiers.shift && !wants_keyboard => tabs?.node,
                    _ => return None,
                };
                Some((index, (*key, node, modifiers.shift)))
            })?;
            input.events.remove(index);
            Some(action)
        });
        match shortcut {
            Some((Key::Tab, node, reverse)) => {
                ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                if let Ok(Some(key)) = self.dockspace.cycle_tab(node, if reverse { -1 } else { 1 })
                {
                    self.drain_core_outputs();
                    self.focus_tab(surface, node, key);
                    ctx.request_repaint();
                }
            }
            Some((Key::W, _, _)) => {
                if let Some(key) = tabs.and_then(|tabs| tabs.selected) {
                    let _ = self.request_close(tab_close_scope(key), viewer);
                }
            }
            _ => {}
        }
    }

    fn switchable_tab_node(
        &self,
        solved: &SurfaceLayout,
        focused: NodeId,
        tabs: Option<&SolvedTabs>,
    ) -> Option<NodeId> {
        let switchable = |tabs: &SolvedTabs| {
            tabs.members
                .iter()
                .filter(|member| member.visible)
                .nth(1)
                .is_some()
        };
        if tabs.is_some_and(switchable) {
            return Some(focused);
        }
        // Solved tabs are in parent-first paint order. A focused node can only descend from
        // the selected layout tab, even when split and grid nodes lie between the two.
        let item = self.dockspace.items_in_node(focused).into_iter().next()?;
        solved
            .all_tabs()
            .take_while(|tabs| tabs.node != focused)
            .filter(|tabs| switchable(tabs))
            .filter_map(|tabs| match tabs.selected {
                Some(TabKey::Layout(child))
                    if self.dockspace.items_in_node(child).contains(&item) =>
                {
                    Some(tabs.node)
                }
                _ => None,
            })
            .last()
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
                allows_interaction: allows_workspace_interaction(ui),
                #[cfg(feature = "native-multiview")]
                pixels_per_point: ui.ctx().pixels_per_point(),
                #[cfg(feature = "native-multiview")]
                native_pixels_per_point: ui
                    .ctx()
                    .input(|input| input.viewport().native_pixels_per_point),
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
        let solved = self.dockspace.solve_frame_animated(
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
        let mut solved = solved.ok()?;
        if solved.zoomed.is_some()
            && solved.all_panes().next().is_none()
            && self.dockspace.unzoom(surface) == Ok(true)
        {
            // A persistent central tab group can outlive the last pane that was zoomed.
            solved = self
                .dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
                .ok()?;
        }
        if self.keep_floating_titlebars_reachable(&solved) {
            // Bounds changes from the host must agree with both the painted and hit-tested
            // float positions in this frame. Settle motion so the grab area is usable now.
            return self
                .dockspace
                .solve_frame(surface, bounds, self.direction, &metrics)
                .ok();
        }
        Some(solved)
    }

    fn keep_floating_titlebars_reachable(&mut self, layout: &SurfaceLayout) -> bool {
        let surface = layout.bounds;
        let moving = match self.dockspace.active_resize_target() {
            Some(ActiveResizeTarget::Floating { surface, floating })
                if surface == layout.surface =>
            {
                Some(floating)
            }
            _ => None,
        };
        let mut changed = false;
        for floating in &layout.contained {
            // The core owns bounds for a float under direct manipulation until release.
            if moving == Some(floating.id) {
                continue;
            }
            let title = floating.title_bounds;
            let outer = floating.outer_bounds;
            let left_inset = title.x() - outer.x();
            let top_inset = title.y() - outer.y();
            let grab_width = 44.0_f64.min(title.width()).min(surface.width());
            let min_x = surface.x() - left_inset - (title.width() - grab_width);
            let max_x = (surface.max().x() - left_inset - grab_width).max(min_x);
            let max_y = (surface.max().y() - top_inset - title.height()).max(surface.y());
            let x = outer.x().clamp(min_x, max_x);
            let y = outer.y().clamp(surface.y(), max_y);
            if ((x - outer.x()).abs() > 0.01 || (y - outer.y()).abs() > 0.01)
                && let Ok(bounds) = LogicalRect::new(x, y, outer.width(), outer.height())
            {
                changed |= self
                    .dockspace
                    .set_floating_bounds(layout.surface, floating.id, bounds)
                    .is_ok();
            }
        }
        changed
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
        let previous = self.last_layouts.insert(surface, solved.clone());
        let previous_selection: BTreeMap<_, _> = previous
            .iter()
            .flat_map(SurfaceLayout::all_tabs)
            .filter_map(|tabs| tabs.selected.map(|key| (tabs.node, key)))
            .collect();
        self.last_tab_strips.retain(|(sid, _), _| *sid != surface);
        let mut bars = BTreeMap::new();
        for tabs in solved.all_tabs() {
            let Some(header) = tabs.header_bounds else {
                continue;
            };
            if let Some(selected) = tabs.selected
                && previous.is_some()
                && previous_selection.get(&tabs.node) != Some(&selected)
            {
                // A center drop, dock back, or close may select a different tab without an
                // explicit selection command. Reveal it before preparing the new tab strip.
                self.pending_tab_reveals
                    .entry((surface, tabs.node))
                    .or_insert(selected);
            }
            let collapsible = collapsible_drawer(solved, tabs);
            let bar = self.prepare_tab_bar(surface, tabs, header, collapsible, ui, style, viewer);
            if self
                .pending_tab_reveals
                .get(&(surface, tabs.node))
                .is_some_and(|key| {
                    tabs.members
                        .iter()
                        .any(|member| member.key == *key && member.visible)
                })
            {
                self.pending_tab_reveals.remove(&(surface, tabs.node));
            }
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
                self.dismiss_overflow_menu(ui.ctx());
            }
        }
        self.used_tab_suffixes
            .retain(|&(sid, node), _| sid != surface || bars.contains_key(&node));
        self.revealed_closes
            .retain(|&(sid, node), _| sid != surface || bars.contains_key(&node));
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
        let current_viewport = mount
            .viewport
            .is_none_or(|viewport| viewport == ctx.viewport_id());
        if !mount.allows_interaction
            || (current_viewport && !ctx.memory(|memory| memory.allows_interaction(mount.layer)))
            || (current_viewport
                && ctx.layer_id_at(pos).is_some_and(|layer| {
                    layer != mount.layer
                        && !self
                            .floating_layers
                            .get(&surface)
                            .is_some_and(|layers| layers.contains(&layer))
                }))
        {
            return None;
        }
        Some(to_local_point(pos, mount.rect))
    }

    fn presented_press(
        &self,
        surface: SurfaceId,
        pos: Pos2,
        avail: Rect,
        ui: &Ui,
    ) -> Option<PresentedPress> {
        let layout = self.last_layouts.get(&surface)?;
        let mount = self.surface_mounts.get(&surface)?;
        if !layout.motion_active
            || layout.direction != self.direction
            || mount.rect != avail
            || mount.clip != avail.intersect(ui.clip_rect())
        {
            return None;
        }
        // Resolve the receiver from the last presentation before advancing the spring.
        let Some(point) = self.dock_point(surface, pos, ui.ctx()) else {
            return Some(PresentedPress::default());
        };
        let floating = self.visible_float_at(layout, point);
        let mut press = PresentedPress {
            accessible: true,
            floating: floating.map(|frame| frame.id),
            focus: self.focus_target_at(layout, point),
            ..Default::default()
        };
        let tabs = layout
            .all_tabs()
            .filter(|tabs| {
                let owner = layout
                    .contained
                    .iter()
                    .find(|frame| frame.root == tabs.root);
                owner.map(|frame| frame.id) == press.floating
                    && tabs
                        .header_bounds
                        .is_some_and(|header| header.contains(point))
            })
            .last();
        if let Some(tabs) = tabs
            && let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node))
            && !self
                .used_tab_suffixes
                .get(&(surface, tabs.node))
                .is_some_and(|bounds| bounds.contains(point))
        {
            press.tab_hit = strip.hit_test(point).map(|hit| (tabs.node, hit));
            // The panel menu is the final trailing action whenever the header has room.
            if let Some(header) = tabs.header_bounds
                && tabs.selected.is_some()
                && header.width() >= f64::from(ACTION_BUTTON_WIDTH)
                && match layout.direction {
                    LayoutDirection::Ltr => {
                        point.x() >= header.max().x() - f64::from(ACTION_BUTTON_WIDTH)
                    }
                    LayoutDirection::Rtl => {
                        point.x() <= header.x() + f64::from(ACTION_BUTTON_WIDTH)
                    }
                }
            {
                press.panel_menu = Some(tabs.node);
            }
        }
        Some(press)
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

    fn clear_layer_paint(ctx: &Context, layer: LayerId) {
        ctx.graphics_mut(|graphics| {
            if let Some(list) = graphics.get_mut(layer) {
                *list = egui::layers::PaintList::default();
            }
        });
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

    fn is_dragged_float(&self, id: FloatingId) -> bool {
        self.dockspace.active_drag_source() == Some(DragSource::Floating(id))
    }

    fn visible_float_at<'layout>(
        &self,
        layout: &'layout SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<&'layout SolvedFloating> {
        layout
            .contained
            .iter()
            .rev()
            .find(|frame| !self.is_dragged_float(frame.id) && frame.clip_bounds.contains(point))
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
                        interactable: rect.is_positive() && !self.is_dragged_float(floating.id),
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
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        tab_bars: &mut BTreeMap<NodeId, TabBar>,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let ctx = ui.ctx();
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
            self.tab_press = None;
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
            let mut update = DragUpdate {
                surface: local_target.map(|_| surface),
                local_pos: local_target,
                surface_bounds: local_target.map(|_| logical_bounds(avail)),
                direction: self.direction,
                tab_slot,
                modifiers: drag_modifiers,
                now,
                desktop,
            };
            let metrics = ViewerMetrics { viewer, style };
            let updated = self.dockspace.update_drag(&update, &metrics);
            if !pointer.released
                && updated.as_ref().is_ok_and(|status| {
                    matches!(status.target, Some(dockspace::DragTarget::TabGap { .. }))
                })
                && let Some((_, local)) = target
                && let Some(slot) = tab_slot.filter(|slot| slot.surface == surface)
                && let Some(bar) = tab_bars.get_mut(&slot.tabs_node)
                && self.scroll_tabs_during_drag(slot, local, bar, ui, style, viewer)
            {
                // The insertion marker and the next release must use the strip we paint now.
                update.tab_slot = self.tab_slot_at(surface, local);
                let _ = self
                    .dockspace
                    .update_drag(&update, &ViewerMetrics { viewer, style });
            }
            if let Some((target_surf, _)) = desktop_target
                && target_surf != surface
                && let Some(viewport) = self
                    .surface_mounts
                    .get(&target_surf)
                    .and_then(|mount| mount.viewport)
            {
                ctx.request_repaint_of(viewport);
            }
            if pointer.released {
                let valid = updated.is_ok_and(|status| status.target.is_some());
                if valid
                    && let Some((surface, point)) = desktop_target
                    && self
                        .surface_mounts
                        .get(&surface)
                        .and_then(|mount| mount.viewport)
                        .is_some_and(|viewport| viewport != ctx.viewport_id())
                {
                    self.pending_cross_viewport_drop = Some(CrossViewportDrop {
                        surface,
                        point,
                        first_target_pass: None,
                    });
                } else {
                    self.finish_tab_drag(valid, ctx);
                }
            }
            self.drain_core_outputs();
            ctx.request_repaint();
        }
    }

    fn finish_tab_drag(&mut self, valid: bool, ctx: &Context) {
        if !valid || self.dockspace.commit_drag().is_err() {
            self.dockspace.cancel_drag();
        }
        self.gesture = Gesture::Idle;
        invalidate_monitor_cache();
        for surface in self.dockspace.surfaces() {
            ctx.request_repaint_of(self.viewport_id(surface));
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
                        native_pixels_per_point: mount.native_pixels_per_point,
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
        let tabs_iter: Vec<&SolvedTabs> = if let Some(frame) = self.visible_float_at(layout, local)
        {
            frame.tree.tabs.iter().collect()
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
                || self
                    .used_tab_suffixes
                    .get(&(surface, tabs.node))
                    .is_some_and(|r| r.contains(local))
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

    fn scroll_tabs_during_drag(
        &mut self,
        slot: TabDropSlot,
        point: LogicalPoint,
        bar: &mut TabBar,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        let strip = &bar.strip;
        if strip.max_scroll_offset == 0.0 || !strip.viewport.contains(point) {
            return false;
        }
        let edge = DRAG_SCROLL_EDGE_PT.min(strip.viewport.width() * 0.25);
        let x = match strip.direction {
            LayoutDirection::Ltr => point.x() - strip.viewport.x(),
            LayoutDirection::Rtl => strip.viewport.max().x() - point.x(),
        };
        let backward = (1.0 - x / edge).clamp(0.0, 1.0);
        let forward = (1.0 - (strip.viewport.width() - x) / edge).clamp(0.0, 1.0);
        let dt = f64::from(ui.input(|input| input.stable_dt)).clamp(0.0, 0.05);
        let offset = (strip.scroll_offset + (forward - backward) * DRAG_SCROLL_SPEED_PT * dt)
            .clamp(0.0, strip.max_scroll_offset);
        if (offset - strip.scroll_offset).abs() <= f64::EPSILON {
            return false;
        }
        let layout = &self.last_layouts[&slot.surface];
        let Some(tabs) = layout.all_tabs().find(|tabs| tabs.node == slot.tabs_node) else {
            return false;
        };
        let Some(header) = tabs.header_bounds else {
            return false;
        };
        self.tab_scroll_offsets.insert(tabs.node, offset);
        *bar = self.prepare_tab_bar(
            slot.surface,
            tabs,
            header,
            collapsible_drawer(layout, tabs),
            ui,
            style,
            viewer,
        );
        self.last_tab_strips
            .insert((slot.surface, tabs.node), bar.strip.clone());
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tree_chrome(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        for tabs in &tree.tabs {
            let outer = to_egui_rect(tabs.bounds, avail);
            let is_empty_central = tabs.is_central && tabs.members.iter().all(|m| !m.visible);
            let is_focused = !is_empty_central && self.node_has_focus(surface, tabs.node, ui);
            let fill = if is_empty_central {
                style.workspace_bg
            } else {
                style.pane_bg
            };
            ui.painter().rect(
                outer,
                style.container_corner_radius,
                fill,
                style.border_stroke(),
                StrokeKind::Inside,
            );
            if is_focused && !tabs.is_floating {
                paint_keyboard_accent(
                    ui.painter(),
                    egui::epaint::RectShape::stroke(
                        outer,
                        style.container_corner_radius,
                        Stroke::new(style.border_width, style.focused_border_color),
                        StrokeKind::Inside,
                    ),
                );
            }
            if let Some(header) = tabs.header_bounds
                && let Some(bar) = bars.get(&tabs.node)
            {
                self.render_tab_bar(
                    surface,
                    avail,
                    tabs,
                    header,
                    bar,
                    occluded,
                    presented_press,
                    ui,
                    style,
                    viewer,
                );
            }
        }
    }

    fn render_surface_contents(
        &mut self,
        solved: &SurfaceLayout,
        avail: Rect,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let surface = solved.surface;
        if let Some(tree) = &solved.main {
            self.render_tree_contents(surface, avail, tree, ui, style, viewer);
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
                self.render_tree_contents(surface, avail, tree, ui, style, viewer);
            }
        }
        for (rank, floating) in solved.contained.iter().enumerate() {
            if self.is_dragged_float(floating.id) {
                continue;
            }
            let outer = to_egui_rect(floating.outer_bounds, avail);
            let clip = to_egui_rect(floating.clip_bounds, avail).intersect(ui.clip_rect());
            let mut content = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.widget_id(("float_content", surface, floating.id)))
                    .layer_id(self.floating_layer(surface, rank, ui.layer_id()))
                    .max_rect(outer),
            );
            let float_painter = content.painter_at(avail);
            content.set_clip_rect(clip);
            self.render_tree_contents(surface, avail, &floating.tree, &mut content, style, viewer);

            // Finish the floating layer after both its chrome and its pane contents.
            let title_rect = to_egui_rect(floating.title_bounds, avail);
            float_painter.line_segment(
                [title_rect.left_bottom(), title_rect.right_bottom()],
                style.border_stroke(),
            );
            float_painter.rect_stroke(
                outer,
                style.floating_corner_radius,
                style.border_stroke(),
                StrokeKind::Inside,
            );
            if floating
                .tree
                .tabs
                .iter()
                .map(|tabs| tabs.node)
                .chain(floating.tree.panes.iter().map(|pane| pane.node))
                .any(|node| self.node_has_focus(surface, node, &content))
            {
                paint_keyboard_accent(
                    &float_painter,
                    egui::epaint::RectShape::stroke(
                        outer,
                        style.floating_corner_radius,
                        Stroke::new(style.border_width, style.focused_border_color),
                        StrokeKind::Inside,
                    ),
                );
            }
        }
    }

    fn render_tree_contents(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        tree: &SolvedTree,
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
            if !self.mark_item_rendered(ui.ctx(), pane.item) {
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
            if self.pending_focus_items.get(&surface) == Some(&pane.item)
                && allows_workspace_interaction(&pane_ui)
                && self.owns_keyboard(surface, ui.ctx())
            {
                self.pending_focus_items.remove(&surface);
                viewer.on_focus(&mut pane_ui, pane.item);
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
        let floating = self.dockspace.floating_id_for_root(surface, tabs.root);
        let source = tabs.selected.map(|key| tab_source(tabs.node, key));
        let actions = TabBarActions {
            collapse: collapsible_edge.filter(|_| !policy.locked),
            dock_back: is_pop_out_surface
                && floating.is_none()
                && self.dockspace.can_dock_back(surface).is_ok(),
            float: style.show_inline_float_buttons
                && floating.is_none()
                && source.is_some_and(|source| self.dockspace.can_float(source).is_ok()),
            pop_out: style.show_inline_float_buttons
                && floating.is_none()
                && source.is_some_and(|source| self.can_pop_out_from(surface, source)),
            zoom: self.zoom_action(surface, tabs, tabs.selected, viewer),
            menu: tabs.selected.is_some(),
        }
        .fit(header_logical);
        let action_w = actions.width();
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
        let solve_strip = |offset| {
            SolvedTabStrip::solve(
                strip_logical,
                &tabs.members,
                offset,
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
                    f64::from(
                        w + if matches!(m.key, TabKey::Layout(_)) {
                            LAYOUT_ICON_WIDTH
                        } else {
                            0.0
                        },
                    )
                },
            )
        };
        let mut strip = solve_strip(scroll_offset);
        if let Some(&key) = self.pending_tab_reveals.get(&(surface, tabs.node)) {
            let offset = strip.ensure_tab_visible(key);
            if (offset - strip.scroll_offset).abs() > 0.01 {
                strip = solve_strip(offset);
            }
        }
        TabBar {
            strip,
            labels,
            actions,
        }
    }

    fn tab_is_dirty(&self, key: TabKey, viewer: &impl PaneViewer) -> bool {
        match key {
            TabKey::Item(item) => viewer.is_dirty(item),
            TabKey::Layout(node) => self
                .dockspace
                .items_in_node(node)
                .into_iter()
                .any(|item| viewer.is_dirty(item)),
        }
    }

    fn zoom_action(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        key: Option<TabKey>,
        viewer: &impl PaneViewer,
    ) -> Option<ActionIcon> {
        let is_target = match self.dockspace.zoomed(surface) {
            Some(ZoomTarget::Node(node)) => node == tabs.node,
            Some(ZoomTarget::Root(root)) => root == tabs.root,
            Some(ZoomTarget::Item(item)) => key == Some(TabKey::Item(item)),
            None => false,
        };
        if is_target {
            Some(ActionIcon::Unzoom)
        } else {
            (key.and_then(TabKey::item)
                .is_none_or(|id| viewer.zoomable(id))
                && self
                    .dockspace
                    .can_zoom(surface, ZoomTarget::Node(tabs.node))
                    .is_ok())
            .then_some(ActionIcon::Zoom)
        }
    }

    fn toggle_zoom(&mut self, surface: SurfaceId, node: NodeId, action: ActionIcon) {
        if action == ActionIcon::Unzoom {
            let _ = self.dockspace.unzoom(surface);
        } else {
            let _ = self.dockspace.zoom(surface, ZoomTarget::Node(node));
        }
        self.drain_core_outputs();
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
        presented_press: Option<PresentedPress>,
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
        let pointer_pos = ui.ctx().input(|input| input.pointer.hover_pos());
        let pointer_local = pointer_pos.map(|p| to_local_point(p, avail));
        let hover_hit = if occluded {
            None
        } else {
            pointer_pos
                .filter(|&pos| ui.clip_rect().contains(pos))
                .and(pointer_local)
                .and_then(|pt| strip.hit_test(pt))
        };

        let viewport_rect = to_egui_rect(strip.viewport, avail).intersect(ui.clip_rect());
        let strip_painter = ui.painter_at(viewport_rect);
        let focused = self.node_has_focus(surface, tabs.node, ui);
        let (selected_bg, selected_text) = style.selected_tab_colors(focused);
        let strip_key = (surface, tabs.node);
        let pass = ui.ctx().cumulative_pass_nr();
        let previously_revealed = self
            .revealed_closes
            .remove(&strip_key)
            .filter(|&(_, revealed_pass)| pass == revealed_pass.saturating_add(1))
            .map(|(key, _)| key);
        let drag_source = self.dockspace.active_drag_source();
        let dwell = self
            .last_layouts
            .get(&surface)
            .and_then(|layout| layout.overlay.as_ref())
            .and_then(|overlay| overlay.hovered_tab_dwell)
            .filter(|indicator| indicator.tabs_node == tabs.node);
        for pair in strip.tabs.windows(2) {
            if pair[0].selected || pair[1].selected {
                continue;
            }
            let (first, second) = (pair[0].full_bounds, pair[1].full_bounds);
            let x = match strip.direction {
                LayoutDirection::Ltr => first.max().x().midpoint(second.x()),
                LayoutDirection::Rtl => first.x().midpoint(second.max().x()),
            };
            let center = Pos2::new(avail.min.x + x as f32, header_rect.center().y);
            let half = (header_rect.height() * 0.24).min(8.0);
            strip_painter.line_segment(
                [center - Vec2::Y * half, center + Vec2::Y * half],
                style.border_stroke(),
            );
        }
        for tab in &strip.tabs {
            let vis = to_egui_rect(tab.visible_bounds, avail);
            let dragging = matches!(drag_source,
                Some(DragSource::Tab { tabs: node, key }) if node == tabs.node && key == tab.key)
                || drag_source == Some(DragSource::Tabs(tabs.node));
            let opacity = if dragging { 0.42 } else { 1.0 };
            let mut tab_painter = strip_painter.clone();
            tab_painter.multiply_opacity(opacity);
            let hovered = matches!(
                hover_hit,
                Some(TabStripHit::TabBody(k) | TabStripHit::TabClose(k)) if k == tab.key
            );
            let bg = if tab.selected {
                selected_bg
            } else if hovered {
                style.tab_hover_bg
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                tab_painter.rect_filled(vis, CornerRadius::same(3), bg);
            }
            if tab.selected && focused {
                let accent_rect = Rect::from_min_max(
                    Pos2::new(vis.min.x, vis.min.y),
                    Pos2::new(vis.max.x, (vis.min.y + 2.0).min(vis.max.y)),
                );
                paint_keyboard_accent(
                    &tab_painter,
                    egui::epaint::RectShape::filled(accent_rect, CornerRadius::ZERO, style.accent),
                );
            }

            let text_clip = to_egui_rect(tab.text_bounds, avail).intersect(viewport_rect);
            let text_origin = to_egui_rect(tab.text_layout_bounds, avail);
            let label = labels.get(&tab.key).map_or("", String::as_str);
            let mut label_truncated = true;
            if text_clip.width() > 1.0 {
                let text_painter = tab_painter.with_clip_rect(text_clip);
                let color = if tab.selected {
                    selected_text
                } else {
                    style.text_inactive
                };
                let mut label_x = text_origin.min.x;
                if matches!(tab.key, TabKey::Layout(_)) {
                    paint_action_icon(
                        &text_painter,
                        Pos2::new(label_x + 5.0, text_origin.center().y),
                        ActionIcon::LayoutGrid,
                        color,
                    );
                    label_x += LAYOUT_ICON_WIDTH;
                }
                let label_rect = text_painter.text(
                    Pos2::new(label_x, text_origin.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(13.0),
                    color,
                );
                label_truncated = !text_clip.contains_rect(label_rect);
            }

            if let Some(slot) = tab.close_bounds.or(tab.trailing_slot_bounds) {
                let close_rect = to_egui_rect(slot, avail);
                let can_close = tab.close_bounds.is_some();
                let close_hovered = can_close
                    && matches!(hover_hit, Some(TabStripHit::TabClose(k)) if k == tab.key);
                if close_hovered {
                    tab_painter.rect_filled(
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
                if self.tab_is_dirty(tab.key, viewer) {
                    let morph = ui.ctx().animate_bool_with_time(
                        self.widget_id(("dirty_close", tabs.node, tab.key)),
                        can_close && hovered,
                        ui.style().animation_time.min(0.12),
                    );
                    if morph < 1.0 {
                        tab_painter.circle_filled(
                            close_rect.center(),
                            3.2 - 1.6 * morph,
                            style.dirty_indicator_color.gamma_multiply(1.0 - morph),
                        );
                    }
                    if morph > 0.0 {
                        paint_action_icon(
                            &tab_painter,
                            close_rect.center(),
                            ActionIcon::Close,
                            color.gamma_multiply(morph),
                        );
                    }
                    if can_close && hovered && morph >= 0.5 {
                        self.revealed_closes.insert(strip_key, (tab.key, pass));
                    }
                } else if can_close && (tab.selected || hovered) {
                    paint_action_icon(&tab_painter, close_rect.center(), ActionIcon::Close, color);
                    if hovered {
                        self.revealed_closes.insert(strip_key, (tab.key, pass));
                    }
                }
            }
            if let Some(indicator) =
                dwell.filter(|indicator| !tab.selected && indicator.tab == tab.key)
            {
                let width = vis.width() * indicator.progress.clamp(0.0, 1.0);
                let start = if strip.direction == LayoutDirection::Rtl {
                    vis.max.x - width
                } else {
                    vis.min.x
                };
                tab_painter.rect_filled(
                    Rect::from_min_size(Pos2::new(start, vis.max.y - 2.0), Vec2::new(width, 2.0)),
                    CornerRadius::ZERO,
                    style.accent,
                );
            }
            if hovered && !self.gesture.blocks_widgets() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                let tip = match tab.key {
                    TabKey::Item(item) => viewer.tab_tooltip(item),
                    TabKey::Layout(_) if label_truncated => Some(label.to_owned()),
                    TabKey::Layout(_) => None,
                };
                if hover_hit == Some(TabStripHit::TabBody(tab.key))
                    && let Some(tip) = tip
                {
                    ui.interact(
                        vis,
                        self.widget_id(("tab_tooltip", tabs.node, tab.key)),
                        Sense::hover(),
                    )
                    .on_hover_text(tip);
                }
            }
        }

        let arrows = match strip.direction {
            LayoutDirection::Ltr => (ActionIcon::ChevronLeft, ActionIcon::ChevronRight),
            LayoutDirection::Rtl => (ActionIcon::ChevronRight, ActionIcon::ChevronLeft),
        };
        let interactive = allows_workspace_interaction(ui) && !self.gesture.blocks_widgets();
        for (opt_rect, hit_kind, icon, label, enabled) in [
            (
                strip.scroll_backward,
                TabStripHit::ScrollBackward,
                arrows.0,
                "Scroll to previous tabs",
                strip.can_scroll_backward,
            ),
            (
                strip.scroll_forward,
                TabStripHit::ScrollForward,
                arrows.1,
                "Scroll to next tabs",
                strip.can_scroll_forward,
            ),
            (
                strip.overflow_menu,
                TabStripHit::OverflowMenu,
                ActionIcon::ChevronDown,
                "Show all tabs",
                true,
            ),
        ] {
            if let Some(btn_logical) = opt_rect {
                let r = to_egui_rect(btn_logical, avail);
                let id = self.widget_id(("strip_control", surface, tabs.node, tabs.is_floating));
                if press_or_keyboard_button(
                    ui,
                    r,
                    id,
                    icon,
                    label,
                    interactive && enabled,
                    presented_press.map(|press| press.tab_hit == Some((tabs.node, hit_kind))),
                    style,
                ) {
                    match hit_kind {
                        TabStripHit::ScrollBackward | TabStripHit::ScrollForward => {
                            let delta = if hit_kind == TabStripHit::ScrollBackward {
                                -96.0
                            } else {
                                96.0
                            };
                            let next =
                                (strip.scroll_offset + delta).clamp(0.0, strip.max_scroll_offset);
                            self.tab_scroll_offsets.insert(tabs.node, next);
                        }
                        TabStripHit::OverflowMenu => {
                            self.toggle_overflow_menu(surface, tabs.node, btn_logical, ui.ctx());
                        }
                        _ => {}
                    }
                }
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
        if used_suffix.is_positive() {
            let local = to_local_point(used_suffix.min, avail);
            if let Ok(bounds) = LogicalRect::new(
                local.x(),
                local.y(),
                f64::from(used_suffix.width()),
                f64::from(used_suffix.height()),
            ) {
                self.used_tab_suffixes.insert(strip_key, bounds);
            }
        } else {
            self.used_tab_suffixes.remove(&strip_key);
        }

        let action_w = actions.width() as f32;
        if action_w > 0.0 {
            let actions_id = self.widget_id(("tab_actions", surface, tabs.node, tabs.is_floating));
            let mut cursor_x = match self.direction {
                LayoutDirection::Ltr => header_rect.max.x - action_w,
                LayoutDirection::Rtl => header_rect.min.x + action_w,
            };
            let mut next_btn = |icon: ActionIcon, tooltip: &str| -> Option<Rect> {
                let x = match strip.direction {
                    LayoutDirection::Ltr => {
                        cursor_x += ACTION_BUTTON_WIDTH;
                        cursor_x - ACTION_BUTTON_WIDTH
                    }
                    LayoutDirection::Rtl => {
                        cursor_x -= ACTION_BUTTON_WIDTH;
                        cursor_x
                    }
                };
                let rect = Rect::from_min_size(
                    Pos2::new(x, header_rect.min.y),
                    Vec2::new(ACTION_BUTTON_WIDTH, header_rect.height()),
                );
                let activated = if icon == ActionIcon::Ellipsis {
                    press_or_keyboard_button(
                        ui,
                        rect,
                        actions_id,
                        icon,
                        tooltip,
                        interactive,
                        presented_press.map(|press| press.panel_menu == Some(tabs.node)),
                        style,
                    )
                } else {
                    action_button(ui, rect, actions_id, icon, tooltip, interactive, style)
                };
                activated.then_some(rect)
            };

            if let Some((logical_side, physical_side)) = actions.collapse
                && next_btn(ActionIcon::panel(physical_side, false), "Collapse drawer").is_some()
            {
                let _ = self.dockspace.toggle_edge_dock(surface, logical_side);
                self.drain_core_outputs();
            }
            if actions.dock_back
                && next_btn(ActionIcon::DockBack, "Dock window back into main workspace").is_some()
            {
                let _ = self.dock_surface_back(surface);
            }
            if actions.float
                && next_btn(ActionIcon::Float, "Float active tab in window").is_some()
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                self.float_tab(surface, tab_source(tabs.node, key), title);
            }
            if actions.pop_out
                && next_btn(ActionIcon::PopOut, "Pop out active tab to OS window").is_some()
                && let Some(key) = tabs.selected
            {
                let title = labels.get(&key).cloned().unwrap_or_default();
                let _ = self
                    .dockspace
                    .pop_out(tab_source(tabs.node, key), None, Some(title));
                self.drain_core_outputs();
            }
            if let Some(icon) = actions.zoom
                && next_btn(
                    icon,
                    if icon == ActionIcon::Unzoom {
                        "Restore container"
                    } else {
                        "Zoom container"
                    },
                )
                .is_some()
            {
                self.toggle_zoom(surface, tabs.node, icon);
            }
            if actions.menu
                && let Some(rect) = next_btn(ActionIcon::Ellipsis, "Panel actions")
                && let Some(key) = tabs.selected
            {
                self.toggle_panel_actions(surface, tabs.node, key, None, rect, ui.ctx());
            }
        }

        // Tab strip pointer interactions (wheel scroll, click, middle-click close, right-click menu, drag arm).
        let hit_at = |pos: Pos2| {
            (ui.is_enabled()
                && ui.clip_rect().contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
                && !(used_suffix.is_positive() && used_suffix.contains(pos)))
            .then(|| strip.hit_test(to_local_point(pos, avail)))
            .flatten()
        };
        let hit_on_press = |pos| {
            presented_press.map_or_else(
                || hit_at(pos),
                |press| {
                    press
                        .tab_hit
                        .filter(|(node, _)| *node == tabs.node)
                        .map(|(_, hit)| hit)
                        .filter(|hit| match hit {
                            TabStripHit::TabBody(key) | TabStripHit::TabClose(key) => tabs
                                .members
                                .iter()
                                .any(|member| member.visible && member.key == *key),
                            _ => true,
                        })
                },
            )
        };
        // A middle click owns the tab it pressed, even if a spring moves the tab
        // away from the pointer before egui reports the click on release.
        if interactive {
            if !occluded
                && let Some(pos) = pointer_press(ui.ctx(), PointerButton::Middle)
                && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) =
                    hit_on_press(pos)
            {
                self.middle_tab_press = Some(TabClickTarget {
                    surface,
                    node: tabs.node,
                    key: Some(key),
                });
            }
            if pointer_click(ui.ctx(), PointerButton::Middle).is_some()
                && let Some(press) = self
                    .middle_tab_press
                    .take_if(|press| press.surface == surface && press.node == tabs.node)
                && let Some(key) = press.key
                && self
                    .dockspace
                    .tabs_members(tabs.node)
                    .is_some_and(|members| {
                        members
                            .iter()
                            .any(|member| member.visible && member.key == key)
                    })
            {
                let _ = self.request_close(tab_close_scope(key), viewer);
                return;
            }
        }
        if occluded || !interactive {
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

        if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Primary)
            && let Some(hit) = hit_on_press(pos)
            && !matches!(
                hit,
                TabStripHit::ScrollBackward
                    | TabStripHit::ScrollForward
                    | TabStripHit::OverflowMenu
            )
        {
            self.dismiss_context_menu(ui.ctx());
            let time = ui.input(|input| input.time);
            let continues_body_click = |key| {
                self.last_tab_click.as_ref().is_some_and(|click| {
                    click.press.target
                        == (TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: Some(key),
                        })
                        && click.press.reveal_offset.is_some_and(|offset| {
                            (offset - strip.scroll_offset).abs() <= 0.01
                                && hit_at(click.pos) == Some(TabStripHit::TabClose(key))
                        })
                        && ui.ctx().options(|options| {
                            let input = &options.input_options;
                            pos.distance(click.pos) < input.max_click_dist
                                && time - click.time < input.max_double_click_delay
                        })
                })
            };
            match hit {
                TabStripHit::TabClose(key)
                    if (previously_revealed == Some(key)
                        || (tabs.selected == Some(key) && !self.tab_is_dirty(key, viewer)))
                        && !continues_body_click(key) =>
                {
                    self.tab_press = None;
                    self.last_tab_click = None;
                    let _ = self.request_close(tab_close_scope(key), viewer);
                }
                TabStripHit::TabBody(key) | TabStripHit::TabClose(key) => {
                    let offset = strip.ensure_tab_visible(key);
                    self.tab_press = Some(TabPress {
                        target: TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: Some(key),
                        },
                        reveal_offset: ((offset - strip.scroll_offset).abs() > 0.01)
                            .then_some(offset),
                    });
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.drain_core_outputs();
                    self.focus_tab(surface, tabs.node, key);
                    let title = labels.get(&key).cloned().unwrap_or_default();
                    self.arm_drag(surface, tab_source(tabs.node, key), pos, title);
                }
                TabStripHit::EmptySpace => {
                    self.tab_press = Some(TabPress {
                        target: TabClickTarget {
                            surface,
                            node: tabs.node,
                            key: None,
                        },
                        reveal_offset: None,
                    });
                    let title = tabs
                        .selected
                        .and_then(|key| labels.get(&key).cloned())
                        .unwrap_or_else(|| "Tab Group".to_owned());
                    self.arm_drag(surface, DragSource::Tabs(tabs.node), pos, title);
                }
                _ => {}
            }
        } else if let Some(pos) = pointer_press(ui.ctx(), PointerButton::Secondary)
            && let Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) = hit_on_press(pos)
        {
            self.open_context_menu(
                TabContextMenuState::new(surface, tabs.node, key, pos, Align2::LEFT_TOP),
                ui.ctx(),
            );
        }
    }

    fn finish_tab_click(
        &mut self,
        solved: &SurfaceLayout,
        ctx: &Context,
        viewer: &impl PaneViewer,
    ) {
        let Some(pos) = pointer_click(ctx, PointerButton::Primary) else {
            return;
        };
        let Some(press) = self
            .tab_press
            .take_if(|press| press.target.surface == solved.surface)
        else {
            self.last_tab_click
                .take_if(|click| click.press.target.surface == solved.surface);
            return;
        };
        let target = press.target;
        // A spring or a selection reveal can move the strip before release. The click belongs
        // to the pressed tab if that tab still exists in this container.
        let Some(tabs) = solved.all_tabs().find(|tabs| {
            tabs.node == target.node
                && target.key.is_none_or(|key| {
                    tabs.members
                        .iter()
                        .any(|member| member.visible && member.key == key)
                })
        }) else {
            return;
        };
        let (time, double) = ctx.input(|input| {
            (
                input.time,
                input.pointer.button_double_clicked(PointerButton::Primary),
            )
        });
        let repeated = self
            .last_tab_click
            .replace(TabClick { press, pos, time })
            .is_some_and(|click| click.press.target == target)
            && double;
        if repeated
            && let Some(action) =
                self.zoom_action(solved.surface, tabs, target.key.or(tabs.selected), viewer)
        {
            self.gesture = Gesture::Idle;
            self.toggle_zoom(solved.surface, tabs.node, action);
        }
    }

    fn float_tab(&mut self, surface: SurfaceId, source: DragSource, title: String) {
        let bounds = LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
        let _ = self
            .dockspace
            .float_source(source, surface, bounds, Some(title));
        self.drain_core_outputs();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_edge_dock(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        dock: &SolvedEdgeDock,
        occluded: bool,
        presented_press: Option<PresentedPress>,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        bars: &BTreeMap<NodeId, TabBar>,
    ) {
        if dock.open {
            if let Some(tree) = &dock.tree {
                self.render_tree_chrome(
                    surface,
                    avail,
                    tree,
                    occluded,
                    presented_press,
                    ui,
                    style,
                    viewer,
                    bars,
                );
            }
            if let Some(handle_logical) = dock.resize_handle {
                let r = to_egui_rect(handle_logical, avail);
                let id = self.widget_id(("edge_resize", surface, dock.side));
                let axis = match dock.physical_side {
                    DockSide::Left | DockSide::Right => Axis::Horizontal,
                    DockSide::Top | DockSide::Bottom => Axis::Vertical,
                };
                let cursor = splitter_cursor(axis);
                let response = (!occluded && !self.gesture.blocks_widgets())
                    .then(|| ui.interact(r, id, Sense::click_and_drag()));
                let highlight =
                    self.divider_highlight(surface, id, response.as_ref(), cursor, ui.ctx());
                paint_divider(ui.painter(), r, axis, highlight, style);
                if let Some((start_local, cur_local)) = response
                    .as_ref()
                    .and_then(|resp| resize_drag_points(resp, avail))
                {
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
                            divider: Some(id),
                        };
                        self.drain_core_outputs();
                    }
                }
            }
        } else if let Some(strip_logical) = dock.collapsed_strip_bounds {
            let r = to_egui_rect(strip_logical, avail);
            let response = ui.interact(
                r,
                self.widget_id(("edge_strip", surface, dock.side)),
                Sense::click(),
            );
            let interactive = !occluded && !self.gesture.blocks_widgets();
            let hovered = interactive && response.hovered();
            let hidden = self.dockspace.to_layout().hidden_items;
            let titles: Vec<_> = self
                .dockspace
                .items_in_root(dock.root)
                .into_iter()
                .filter(|item| !hidden.contains(item))
                .filter_map(|item| {
                    let label = viewer
                        .title(item)
                        .text()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    (!label.is_empty()).then_some(label)
                })
                .collect();
            response.widget_info(|| {
                WidgetInfo::labeled(
                    Role::Button,
                    interactive && !dock.auto_collapsed,
                    "Expand drawer",
                )
            });
            paint_edge_strip(
                &ui.painter_at(r),
                r,
                dock.physical_side,
                &titles,
                hovered,
                style,
            );
            if hovered {
                let tip = if dock.auto_collapsed {
                    "Temporarily collapsed while window is narrow".to_owned()
                } else if titles.is_empty() {
                    "Expand drawer".to_owned()
                } else {
                    format!("Expand drawer\n{}", titles.join("\n"))
                };
                let _ = response
                    .clone()
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tip);
            }
            if interactive && !dock.auto_collapsed && response.clicked() {
                let _ = self.dockspace.toggle_edge_dock(surface, dock.side);
                self.drain_core_outputs();
            }
        }
    }

    fn render_surface_splitters_and_junctions(
        &mut self,
        avail: Rect,
        solved: &SurfaceLayout,
        occluded: bool,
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
            solved.surface,
            avail,
            None,
            &splitters,
            &junctions,
            occluded,
            ui,
            style,
            viewer,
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
        occluded: bool,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &impl PaneViewer,
    ) {
        let logical_bounds = logical_bounds(avail);

        let pointer = ui
            .ctx()
            .input(|input| input.pointer.interact_pos())
            .map(|pointer| to_local_point(pointer, avail));
        let pointer_over_junction = pointer.is_some_and(|point| {
            junctions
                .iter()
                .any(|j| j.operable && j.hit_bounds.contains(point))
        });
        let nearest_splitter = |point| {
            splitters
                .iter()
                .rev()
                .filter(|splitter| splitter.operable && splitter.hit_bounds.contains(point))
                .min_by(|left, right| {
                    left.draw_bounds
                        .distance_to_point(point)
                        .total_cmp(&right.draw_bounds.distance_to_point(point))
                })
        };
        // Expanded hitboxes can overlap when nested dividers nearly line up. egui gives the
        // last overlapping widget priority, so register the closest divider last.
        let nearest = pointer
            .filter(|_| !pointer_over_junction)
            .and_then(nearest_splitter);
        let nearest_id = nearest.map(|splitter| splitter.id);
        // egui hit-tests the previous frame. Keep widgets registered when the pointer is
        // elsewhere so a move and press in the same input batch can still hit a divider.
        let allows_interaction = allows_workspace_interaction(ui);
        for splitter in splitters
            .iter()
            .filter(|splitter| Some(splitter.id) != nearest_id)
            .chain(nearest)
        {
            let id = self.widget_id(("splitter", surface, floating_owner, splitter.id));
            let response =
                (allows_interaction && splitter.operable && !self.gesture.blocks_widgets())
                    .then(|| {
                        ui.interact(
                            to_egui_rect(splitter.hit_bounds, avail),
                            id,
                            Sense::click_and_drag(),
                        )
                    })
                    .filter(|_| !occluded);
            let cursor = splitter_cursor(splitter.axis);
            let highlight = self.divider_highlight(
                surface,
                id,
                response.as_ref().filter(|_| !pointer_over_junction),
                cursor,
                ui.ctx(),
            );
            paint_divider(
                ui.painter(),
                to_egui_rect(splitter.draw_bounds, avail),
                splitter.axis,
                highlight,
                style,
            );
            if response
                .as_ref()
                .is_some_and(egui::Response::double_clicked)
            {
                let target = pointer.and_then(nearest_splitter).unwrap_or(splitter);
                let metrics = ViewerMetrics { viewer, style };
                let _ = self.dockspace.adjust_splitter(
                    surface,
                    target.id,
                    SplitterAdjustment::Equalize { all: false },
                    logical_bounds,
                    self.direction,
                    &metrics,
                );
                self.drain_core_outputs();
            } else if let Some((start_local, cur_local)) = response
                .as_ref()
                .and_then(|resp| resize_drag_points(resp, avail))
            {
                let target = nearest_splitter(start_local).unwrap_or(splitter);
                let metrics = ViewerMetrics { viewer, style };
                if self
                    .dockspace
                    .begin_splitter_resize(
                        surface,
                        target.id,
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
                        cursor: splitter_cursor(target.axis),
                        divider: Some(self.widget_id((
                            "splitter",
                            surface,
                            floating_owner,
                            target.id,
                        ))),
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
            let id = self.widget_id(("junction", surface, floating_owner, &junction.id));
            let response = (allows_interaction && !self.gesture.blocks_widgets())
                .then(|| ui.interact(r, id, Sense::click_and_drag()))
                .filter(|_| !occluded);
            if let Some(length) = self.divider_highlight(
                surface,
                id,
                response.as_ref(),
                CursorIcon::AllScroll,
                ui.ctx(),
            ) {
                for size in [Vec2::new(length, 2.5), Vec2::new(2.5, length)] {
                    ui.painter().rect_filled(
                        Rect::from_center_size(r.center(), size),
                        CornerRadius::same(2),
                        style.splitter_hover,
                    );
                }
            }
            if response
                .as_ref()
                .is_some_and(egui::Response::double_clicked)
            {
                let metrics = ViewerMetrics { viewer, style };
                for &arm in &junction.id.arms {
                    let _ = self.dockspace.adjust_splitter(
                        surface,
                        arm,
                        SplitterAdjustment::Equalize { all: false },
                        logical_bounds,
                        self.direction,
                        &metrics,
                    );
                }
                self.drain_core_outputs();
            } else if let Some((start_local, cur_local)) = response
                .as_ref()
                .and_then(|resp| resize_drag_points(resp, avail))
            {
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
                        divider: Some(id),
                    };
                    self.drain_core_outputs();
                }
            }
        }
    }

    fn divider_highlight(
        &mut self,
        surface: SurfaceId,
        id: Id,
        response: Option<&egui::Response>,
        cursor: CursorIcon,
        ctx: &Context,
    ) -> Option<f32> {
        if matches!(self.gesture, Gesture::Resize { surface: owner, divider: Some(active), .. } if owner == surface && active == id)
            || response.is_some_and(|response| response.dragged_by(PointerButton::Primary))
        {
            return Some(44.0);
        }
        if !response.is_some_and(egui::Response::hovered) {
            return None;
        }
        ctx.set_cursor_icon(cursor);
        let now = Duration::from_secs_f64(ctx.input(|input| input.time.max(0.0)));
        let pass = ctx.cumulative_pass_nr();
        let hover = self.divider_hovers.entry(surface).or_insert(DividerHover {
            id,
            start: now,
            pass,
        });
        if hover.id != id {
            *hover = DividerHover {
                id,
                start: now,
                pass,
            };
        }
        hover.pass = pass;
        let elapsed = now.saturating_sub(hover.start);
        if elapsed < DIVIDER_HOVER_DELAY {
            ctx.request_repaint_after(DIVIDER_HOVER_DELAY.saturating_sub(elapsed));
            None
        } else {
            Some(28.0)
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
        presented_press: Option<PresentedPress>,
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
        fl_ui.set_clip_rect(clip);
        let title_rect = to_egui_rect(fl.title_bounds, avail);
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

        let source = DragSource::Floating(fl.id);
        let can_dock_back = self.dockspace.can_drag(source).is_ok();
        let can_pop_out = self.can_pop_out_from(surface, source);
        let can_close = self.can_close_scope(CloseScope::Root(fl.root), viewer);
        let title_target = match fl.tree.tabs.as_slice() {
            [tabs] if tabs.header_bounds.is_none() => tabs.selected.map(|key| (tabs.node, key)),
            [] => match fl.tree.panes.as_slice() {
                [pane] => Some((pane.node, TabKey::Item(pane.item))),
                _ => None,
            },
            _ => None,
        };
        let menu_target = title_target.or_else(|| {
            fl.tree
                .tabs
                .iter()
                .find_map(|tabs| tabs.selected.map(|key| (tabs.node, key)))
                .or_else(|| {
                    fl.tree
                        .panes
                        .first()
                        .map(|pane| (pane.node, TabKey::Item(pane.item)))
                })
        });
        let visible_title = title_rect.intersect(clip);
        let visible_width = if visible_title.is_positive() {
            visible_title.width()
        } else {
            0.0
        };
        let min_grip = 24.0_f32.min(visible_width * 0.5);
        let menu_width = if menu_target.is_some() && visible_width >= 28.0 {
            ACTION_BUTTON_WIDTH.min(visible_width - min_grip)
        } else {
            0.0
        };
        let mut inline = [can_dock_back, can_pop_out, can_close];
        let inline_width = |buttons: &[bool; 3]| {
            buttons.iter().filter(|&&enabled| enabled).count() as f32 * ACTION_BUTTON_WIDTH
        };
        if inline_width(&inline) + menu_width + min_grip > visible_width {
            inline.fill(false);
        }
        let buttons_w = inline_width(&inline) + menu_width;
        let drag_rect = match self.direction {
            LayoutDirection::Ltr => Rect::from_min_max(
                visible_title.min,
                Pos2::new(visible_title.max.x - buttons_w, visible_title.max.y),
            ),
            LayoutDirection::Rtl => Rect::from_min_max(
                Pos2::new(visible_title.min.x + buttons_w, visible_title.min.y),
                visible_title.max,
            ),
        };
        let floating_id = self.widget_id(("float", surface, fl.id));
        if drag_rect.is_positive()
            && !occluded
            && allows_workspace_interaction(&fl_ui)
            && !self.gesture.blocks_widgets()
        {
            if let Some((node, key)) = menu_target
                && let Some(pos) = pointer_press(ui.ctx(), PointerButton::Secondary)
                && drag_rect.contains(pos)
                && ui.ctx().layer_id_at(pos) == Some(layer_id)
            {
                let mut menu = TabContextMenuState::new(surface, node, key, pos, Align2::LEFT_TOP);
                menu.floating_root = Some(fl.id);
                self.open_context_menu(menu, ui.ctx());
            }
            let drag_resp = fl_ui
                .interact(
                    drag_rect,
                    floating_id.with("title"),
                    Sense::CLICK | Sense::DRAG,
                )
                .on_hover_cursor(CursorIcon::Grab);
            if let Some((start_local, cur_local)) = resize_drag_points(&drag_resp, avail) {
                let alt = ui.ctx().input(|i| i.modifiers.alt);
                if alt && can_dock_back {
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
                        self.drain_core_outputs();
                        Self::clear_area(ui.ctx(), layer_id);
                        ui.ctx().request_repaint();
                        return;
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
                        divider: None,
                    };
                }
                self.drain_core_outputs();
            }
        }

        let float_painter = fl_ui
            .painter()
            .with_clip_rect(avail.intersect(ui.clip_rect()));
        paint_floating_shadow(&float_painter, outer, fl.is_frontmost, style);
        float_painter.rect_filled(outer, style.floating_corner_radius, style.pane_bg);
        let title_bg = if fl.is_frontmost {
            style.floating_title_bg
        } else {
            style
                .floating_title_bg
                .lerp_to_gamma(style.tab_bar_bg, 0.48)
        };
        float_painter.rect_filled(
            title_rect,
            top_corners(style.floating_corner_radius),
            title_bg,
        );
        if drag_rect.is_positive() {
            let title_painter = fl_ui.painter_at(drag_rect);
            let dirty = title_target.is_some_and(|(_, key)| self.tab_is_dirty(key, viewer));
            let (mut text_x, alignment, advance) = match self.direction {
                LayoutDirection::Ltr => (drag_rect.min.x + 10.0, Align2::LEFT_CENTER, 1.0),
                LayoutDirection::Rtl => (drag_rect.max.x - 10.0, Align2::RIGHT_CENTER, -1.0),
            };
            if dirty && drag_rect.width() >= 17.0 {
                title_painter.circle_filled(
                    Pos2::new(text_x + 3.0 * advance, drag_rect.center().y),
                    3.2,
                    style.dirty_indicator_color,
                );
                text_x += 13.0 * advance;
            }
            title_painter.text(
                Pos2::new(text_x, drag_rect.center().y),
                alignment,
                &title,
                FontId::proportional(13.0),
                if fl.is_frontmost {
                    style.text_active
                } else {
                    style.text_inactive
                },
            );
        }

        let interactive =
            !occluded && allows_workspace_interaction(&fl_ui) && !self.gesture.blocks_widgets();
        let mut bx = match self.direction {
            LayoutDirection::Ltr => drag_rect.max.x,
            LayoutDirection::Rtl => drag_rect.min.x,
        };
        let direction = self.direction;
        let mut next_button_rect = |width| {
            let next = match direction {
                LayoutDirection::Ltr => bx + width,
                LayoutDirection::Rtl => bx - width,
            };
            let rect = Rect::from_min_max(
                Pos2::new(bx.min(next), visible_title.min.y),
                Pos2::new(bx.max(next), visible_title.max.y),
            );
            bx = next;
            rect
        };

        if inline[0]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
                floating_id,
                ActionIcon::DockBack,
                "Dock back into main workspace",
                interactive,
                style,
            )
        {
            let _ = self.dockspace.dock_floating_back(surface, fl.id, None);
            self.drain_core_outputs();
            return;
        }
        if inline[1]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
                floating_id,
                ActionIcon::PopOut,
                "Pop out to OS window",
                interactive,
                style,
            )
        {
            let _ = self.dockspace.pop_out(source, None, Some(title));
            self.drain_core_outputs();
            return;
        }
        if menu_width > 0.0
            && let Some((node, key)) = menu_target
        {
            let rect = next_button_rect(menu_width);
            if press_or_keyboard_button(
                &fl_ui,
                rect,
                floating_id,
                ActionIcon::Ellipsis,
                "Panel actions",
                interactive,
                None,
                style,
            ) {
                self.toggle_panel_actions(surface, node, key, Some(fl.id), rect, ui.ctx());
            }
        }
        if inline[2]
            && action_button(
                &fl_ui,
                next_button_rect(ACTION_BUTTON_WIDTH),
                floating_id,
                ActionIcon::Close,
                "Close floating window",
                interactive,
                style,
            )
        {
            let _ = self.request_close(CloseScope::Root(fl.root), viewer);
            return;
        }

        // Render floating body tree + its internal splitters & 4-way junctions.
        fl_ui.set_clip_rect(clip);
        self.render_tree_chrome(
            surface,
            avail,
            &fl.tree,
            occluded,
            presented_press,
            &mut fl_ui,
            style,
            viewer,
            bars,
        );
        self.render_splitters_and_junctions_slice(
            surface,
            avail,
            Some(fl.id),
            &fl.tree.splitters,
            &fl.tree.junctions,
            occluded,
            &mut fl_ui,
            style,
            viewer,
        );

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
                            divider: None,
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
        let Some(mut state) = self
            .overflow_menu
            .clone()
            .filter(|state| state.surface == surface)
        else {
            return;
        };
        let ctx = ui.ctx();
        let Some(tabs) = solved.all_tabs().find(|tabs| tabs.node == state.tabs_node) else {
            self.dismiss_overflow_menu(ctx);
            return;
        };
        let solve_menu = |offset| {
            SolvedPopupMenu::solve_in_direction(
                state.anchor,
                logical_bounds(avail),
                &tabs.members,
                26.0,
                220.0,
                260.0,
                4.0,
                offset,
                self.direction,
            )
        };
        let mut menu = solve_menu(state.scroll_offset);
        let bounds = to_egui_rect(menu.bounds, avail);
        if (!state.just_opened && any_pointer_press(ctx).is_some_and(|pos| !bounds.contains(pos)))
            || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.dismiss_overflow_menu(ctx);
            return;
        }
        let wheel_y = ctx.input(|input| {
            if input
                .pointer
                .latest_pos()
                .is_some_and(|pos| bounds.contains(pos))
            {
                if popup_wheel_y.abs() > 0.1 {
                    popup_wheel_y
                } else {
                    input.smooth_scroll_delta.y
                }
            } else {
                0.0
            }
        });
        let navigation = if state.just_opened {
            None
        } else {
            menu_navigation(ctx)
        };
        let current = menu
            .rows
            .iter()
            .position(|row| Some(row.key) == state.highlighted)
            .or_else(|| menu.rows.iter().position(|row| row.selected));
        let mut clicked_row = None;
        let mut offset = menu.scroll_offset - f64::from(wheel_y);
        if !menu.rows.is_empty() {
            let last = menu.rows.len() - 1;
            let next = match navigation {
                Some(Key::ArrowDown) => {
                    Some(current.map_or(0, |index| if index == last { 0 } else { index + 1 }))
                }
                Some(Key::ArrowUp) => {
                    Some(current.map_or(last, |index| if index == 0 { last } else { index - 1 }))
                }
                Some(Key::Enter) => {
                    clicked_row = Some(menu.rows[current.unwrap_or(0)].key);
                    None
                }
                _ if state.just_opened => current,
                _ => None,
            };
            if let Some(index) = next {
                let row = &menu.rows[index];
                if !state.just_opened || navigation.is_some() {
                    state.highlighted = Some(row.key);
                }
                offset = menu.scroll_offset
                    + (row.bounds.y() - menu.viewport.y()).min(0.0)
                    + (row.bounds.max().y() - menu.viewport.max().y()).max(0.0);
            }
        }
        state.scroll_offset = offset.clamp(0.0, menu.max_scroll_offset);
        if (state.scroll_offset - menu.scroll_offset).abs() > 0.01 {
            menu = solve_menu(state.scroll_offset);
        }
        self.last_overflow_menu_rect = Some((surface, bounds));
        let mut clicked_close = None;
        let layer = self.popup_layer(surface, "overflow");
        egui::Area::new(layer.id)
            .order(layer.order)
            .fixed_pos(bounds.min)
            .constrain(false)
            .show(ui.ctx(), |popup_ui| {
                popup_ui.set_clip_rect(bounds.intersect(ui.clip_rect()));
                let _ = popup_ui.allocate_exact_size(bounds.size(), Sense::hover());
                capture_menu_focus(popup_ui, layer, state.just_opened);
                popup_ui.painter().rect(
                    bounds,
                    CornerRadius::same(6),
                    style.tab_active_bg,
                    style.border_stroke(),
                    StrokeKind::Inside,
                );
                for row in &menu.rows {
                    let Some(vis) = row.visible_bounds else {
                        continue;
                    };
                    let rect = to_egui_rect(row.bounds, avail);
                    let visible = to_egui_rect(vis, avail);
                    let can_close = self.can_close_scope(tab_close_scope(row.key), viewer);
                    let close_rect = Rect::from_min_max(
                        Pos2::new((rect.max.x - 24.0).max(rect.min.x), rect.min.y),
                        rect.max,
                    );
                    let body = if can_close {
                        Rect::from_min_max(rect.min, Pos2::new(close_rect.min.x, rect.max.y))
                    } else {
                        rect
                    };
                    let response = popup_ui.interact(
                        body.intersect(visible),
                        self.widget_id(("overflow_row", surface, tabs.node, row.key)),
                        Sense::click(),
                    );
                    let label = Self::tab_label(tabs, row.key, viewer);
                    response.widget_info(|| {
                        WidgetInfo::labeled(Role::MenuItem, response.enabled(), &label)
                    });
                    let row_hovered = popup_ui.rect_contains_pointer(visible);
                    let row_painter = popup_ui.painter_at(visible);
                    if row_hovered || state.highlighted == Some(row.key) {
                        row_painter.rect_filled(
                            rect.shrink(2.0),
                            CornerRadius::same(4),
                            style.tab_hover_bg,
                        );
                    } else if row.selected {
                        popup_ui.painter().rect_filled(
                            visible.shrink(2.0),
                            CornerRadius::same(4),
                            style.tab_bar_bg,
                        );
                    }
                    if row.selected {
                        paint_action_icon(
                            &row_painter,
                            Pos2::new(rect.min.x + 13.0, rect.center().y),
                            ActionIcon::Check,
                            style.accent,
                        );
                    }
                    row_painter
                        .with_clip_rect(body.shrink2(Vec2::new(4.0, 0.0)))
                        .text(
                            Pos2::new(rect.min.x + 26.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            &label,
                            FontId::proportional(13.0),
                            style.text_active,
                        );
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        clicked_row = Some(row.key);
                    }
                    if can_close {
                        let close_response = popup_ui
                            .interact(
                                close_rect.intersect(visible),
                                self.widget_id(("overflow_close", surface, tabs.node, row.key)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        close_response.widget_info(|| {
                            WidgetInfo::labeled(
                                Role::Button,
                                close_response.enabled(),
                                format!("Close {label}"),
                            )
                        });
                        if row_hovered || close_response.has_focus() {
                            paint_action_icon(
                                &row_painter,
                                close_rect.center(),
                                ActionIcon::Close,
                                style.text_inactive,
                            );
                        }
                        if close_response.clicked() {
                            clicked_close = Some(row.key);
                        }
                    }
                }
            });
        state.just_opened = false;
        if let Some(key) = clicked_close {
            let _ = self.request_close(tab_close_scope(key), viewer);
            self.overflow_menu = Some(state);
            ctx.request_repaint();
        } else if let Some(key) = clicked_row {
            let _ = self.dockspace.select_tab(tabs.node, key);
            self.drain_core_outputs();
            self.focus_tab(surface, tabs.node, key);
            self.dismiss_overflow_menu(ctx);
            ctx.request_repaint();
        } else {
            self.overflow_menu = Some(state);
        }
    }

    fn dismiss_overflow_menu(&mut self, ctx: &Context) {
        if let Some(menu) = self.overflow_menu.take() {
            self.close_popup(ctx, menu.surface, "overflow", menu.previous_focus);
        }
        self.last_overflow_menu_rect = None;
    }

    fn dismiss_context_menu(&mut self, ctx: &Context) {
        if let Some(menu) = self.context_menu.take() {
            self.close_popup(ctx, menu.surface, "context_menu", menu.previous_focus);
        }
        self.last_context_menu_rect = None;
    }

    fn close_popup(
        &self,
        ctx: &Context,
        surface: SurfaceId,
        popup: &'static str,
        previous: Option<Id>,
    ) {
        let Some(mount) = self.surface_mounts.get(&surface) else {
            return;
        };
        if let Some(viewport) = mount.viewport
            && viewport != ctx.viewport_id()
        {
            ctx.request_repaint_of(viewport);
            return;
        }
        let layer = self.popup_layer(surface, popup);
        let keyboard = menu_keyboard_id(layer);
        ctx.memory_mut(|memory| {
            if memory.has_focus(keyboard) {
                if let Some(previous) = previous
                    && mount.allows_interaction
                    && memory.allows_interaction(mount.layer)
                {
                    memory.request_focus(previous);
                } else {
                    memory.surrender_focus(keyboard);
                }
            }
        });
        Self::clear_area(ctx, layer);
        ctx.request_repaint();
    }

    fn toggle_overflow_menu(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        anchor: LogicalRect,
        ctx: &Context,
    ) {
        let already_open = self
            .overflow_menu
            .as_ref()
            .is_some_and(|menu| menu.surface == surface && menu.tabs_node == tabs_node);
        self.dismiss_overflow_menu(ctx);
        self.dismiss_context_menu(ctx);
        if !already_open {
            self.claim_keyboard(surface, ctx);
            self.focused_nodes.insert(surface, tabs_node);
            self.overflow_menu = Some(OverflowMenuState {
                surface,
                tabs_node,
                anchor,
                scroll_offset: 0.0,
                highlighted: None,
                previous_focus: ctx.memory(egui::Memory::focused),
                just_opened: true,
            });
            ctx.request_repaint();
        }
    }

    fn toggle_panel_actions(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        floating_root: Option<FloatingId>,
        rect: Rect,
        ctx: &Context,
    ) {
        if self.context_menu.as_ref().is_some_and(|menu| {
            menu.surface == surface && menu.tabs_node == node && menu.floating_root == floating_root
        }) {
            self.dismiss_context_menu(ctx);
        } else {
            let (pos, pivot) = match self.direction {
                LayoutDirection::Ltr => (rect.right_bottom(), Align2::RIGHT_TOP),
                LayoutDirection::Rtl => (rect.left_bottom(), Align2::LEFT_TOP),
            };
            let mut menu = TabContextMenuState::new(surface, node, key, pos, pivot);
            menu.floating_root = floating_root;
            self.open_context_menu(menu, ctx);
        }
    }

    fn open_context_menu(&mut self, mut menu: TabContextMenuState, ctx: &Context) {
        self.dismiss_overflow_menu(ctx);
        self.dismiss_context_menu(ctx);
        self.claim_keyboard(menu.surface, ctx);
        self.focused_nodes.insert(menu.surface, menu.tabs_node);
        menu.previous_focus = ctx.memory(egui::Memory::focused);
        self.context_menu = Some(menu);
        ctx.request_repaint();
    }

    fn render_context_menu(
        &mut self,
        surface: SurfaceId,
        solved: &SurfaceLayout,
        popup_wheel_y: f32,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let Some(mut menu) = self
            .context_menu
            .clone()
            .filter(|menu| menu.surface == surface)
        else {
            return;
        };
        let ctx = ui.ctx();
        if (!menu.just_opened
            && self.last_context_menu_rect.is_some_and(|(_, rect)| {
                any_pointer_press(ctx).is_some_and(|pos| !rect.contains(pos))
            }))
            || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.dismiss_context_menu(ctx);
            return;
        }
        let tabs = solved
            .all_tabs()
            .find(|tabs| tabs.node == menu.tabs_node)
            .filter(|tabs| {
                tabs.members
                    .iter()
                    .any(|member| member.key == menu.key && member.visible)
            });
        let frame = menu
            .floating_root
            .and_then(|id| solved.contained.iter().find(|frame| frame.id == id));
        if menu.floating_root.is_some() && frame.is_none()
            || menu.floating_root.is_none() && tabs.is_none()
        {
            self.dismiss_context_menu(ctx);
            return;
        }
        let floating = frame.map(|frame| frame.id).or_else(|| {
            tabs.and_then(|tabs| self.dockspace.floating_id_for_root(surface, tabs.root))
        });
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let source = frame.map_or_else(
            || tab_source(menu.tabs_node, menu.key),
            |frame| DragSource::Floating(frame.id),
        );
        let scope = frame.map_or_else(
            || tab_close_scope(menu.key),
            |frame| CloseScope::Root(frame.root),
        );
        let policy = self.dockspace.policy();
        let can_split = tabs.is_some()
            && self
                .dockspace
                .can_split_tab(menu.tabs_node, menu.key)
                .is_ok();
        let zoom = if let Some(tabs) = tabs {
            self.zoom_action(surface, tabs, Some(menu.key), viewer)
        } else if frame.is_some() {
            if self.dockspace.zoomed(surface) == Some(ZoomTarget::Node(menu.tabs_node)) {
                Some(ActionIcon::Unzoom)
            } else {
                (menu.key.item().is_none_or(|item| viewer.zoomable(item))
                    && self
                        .dockspace
                        .can_zoom(surface, ZoomTarget::Node(menu.tabs_node))
                        .is_ok())
                .then_some(ActionIcon::Zoom)
            }
        } else {
            None
        };
        let layout_actions = [
            can_split.then_some(PanelAction::SplitRight),
            can_split.then_some(PanelAction::SplitDown),
            zoom.map(PanelAction::Zoom),
            tabs.and_then(|tabs| collapsible_drawer(solved, tabs))
                .filter(|_| !policy.locked)
                .map(|(side, physical)| PanelAction::CollapseDrawer(side, physical)),
        ];
        let window_actions = [
            (floating.is_none() && self.dockspace.can_float(source).is_ok())
                .then_some(PanelAction::Float),
            self.can_pop_out_from(surface, source)
                .then_some(PanelAction::PopOut),
            floating
                .map_or_else(
                    || is_pop_out_surface && self.dockspace.can_dock_back(surface).is_ok(),
                    |id| self.dockspace.can_drag(DragSource::Floating(id)).is_ok(),
                )
                .then_some(PanelAction::DockBack(floating)),
        ];
        let close_actions = [
            self.can_close_scope(scope, viewer)
                .then_some(PanelAction::Close),
            (!self
                .batch_close_keys(&menu, CloseTabs::Others, viewer)
                .is_empty())
            .then_some(PanelAction::CloseTabs(CloseTabs::Others)),
            (!self
                .batch_close_keys(&menu, CloseTabs::Right, viewer)
                .is_empty())
            .then_some(PanelAction::CloseTabs(CloseTabs::Right)),
            (frame.is_none()
                && !self
                    .batch_close_keys(&menu, CloseTabs::All, viewer)
                    .is_empty())
            .then_some(PanelAction::CloseTabs(CloseTabs::All)),
        ];
        let groups = [&layout_actions[..], &window_actions, &close_actions];
        let actions: Vec<_> = groups
            .iter()
            .flat_map(|group| group.iter().flatten())
            .copied()
            .collect();
        let current = actions
            .iter()
            .position(|action| Some(*action) == menu.highlighted);
        let navigation = (!menu.just_opened).then(|| menu_navigation(ctx)).flatten();
        let mut command = None;
        let mut scroll_to_highlight = false;
        if !actions.is_empty() {
            let last = actions.len() - 1;
            match navigation {
                Some(Key::ArrowDown) => {
                    menu.highlighted =
                        Some(actions[current.map_or(0, |index| (index + 1) % actions.len())]);
                    scroll_to_highlight = true;
                }
                Some(Key::ArrowUp) => {
                    menu.highlighted = Some(
                        actions[current
                            .map_or(last, |index| if index == 0 { last } else { index - 1 })],
                    );
                    scroll_to_highlight = true;
                }
                Some(Key::Enter) => command = Some(actions[current.unwrap_or(0)]),
                _ if current.is_none() => menu.highlighted = None,
                _ => {}
            }
        }
        let layer = self.popup_layer(surface, "context_menu");
        let row_id = self.widget_id(("menu_row", menu.tabs_node, menu.key));
        let max_height = (ctx.content_rect().height() - 24.0).clamp(1.0, 288.0);
        if popup_wheel_y != 0.0 {
            ctx.input_mut(|input| input.smooth_scroll_delta.y = popup_wheel_y);
        }
        let area_resp = egui::Area::new(layer.id)
            .order(layer.order)
            .pivot(menu.pivot)
            .fixed_pos(menu.pos)
            .show(ctx, |ui| {
                capture_menu_focus(ui, layer, menu.just_opened);
                egui::Frame::popup(ui.style())
                    .fill(style.tab_active_bg)
                    .stroke(style.border_stroke())
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(row_id)
                            .max_height(max_height)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let mut first = true;
                                for group in groups {
                                    if group.iter().all(Option::is_none) {
                                        continue;
                                    }
                                    if !first {
                                        ui.add_space(3.0);
                                        ui.separator();
                                        ui.add_space(3.0);
                                    }
                                    first = false;
                                    for &action in group.iter().flatten() {
                                        let highlighted = menu.highlighted == Some(action);
                                        let response = panel_menu_row(
                                            ui,
                                            row_id.with(action),
                                            action,
                                            highlighted,
                                            style,
                                        );
                                        if highlighted && scroll_to_highlight {
                                            response.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if response.clicked() {
                                            command = Some(action);
                                        }
                                    }
                                }
                                if first {
                                    ui.weak("No panel actions available");
                                }
                            });
                    });
            });
        if popup_wheel_y != 0.0 {
            ctx.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
        }
        if let Some(action) = command {
            self.dismiss_context_menu(ctx);
            match action {
                PanelAction::SplitRight | PanelAction::SplitDown => {
                    let zone = match (action, self.direction) {
                        (PanelAction::SplitDown, _) => DropZone::Bottom,
                        (_, LayoutDirection::Rtl) => DropZone::Left,
                        _ => DropZone::Right,
                    };
                    let _ = self.dockspace.split_tab(menu.tabs_node, menu.key, zone);
                }
                PanelAction::Zoom(icon) => self.toggle_zoom(surface, menu.tabs_node, icon),
                PanelAction::Float => {
                    if let Some(tabs) = tabs {
                        self.float_tab(surface, source, Self::tab_label(tabs, menu.key, viewer));
                    }
                }
                PanelAction::PopOut => {
                    let title = frame
                        .and_then(|frame| frame.title.clone())
                        .or_else(|| tabs.map(|tabs| Self::tab_label(tabs, menu.key, viewer)))
                        .or_else(|| {
                            menu.key
                                .item()
                                .map(|item| viewer.title(item).text().to_owned())
                        });
                    let _ = self.dockspace.pop_out(source, None, title);
                }
                PanelAction::DockBack(Some(floating)) => {
                    let _ = self.dockspace.dock_floating_back(surface, floating, None);
                }
                PanelAction::DockBack(None) => {
                    let _ = self.dock_surface_back(surface);
                }
                PanelAction::CollapseDrawer(side, _) => {
                    let _ = self.dockspace.toggle_edge_dock(surface, side);
                }
                PanelAction::Close => {
                    let _ = self.request_close(scope, viewer);
                }
                PanelAction::CloseTabs(batch) => {
                    for key in self.batch_close_keys(&menu, batch, viewer) {
                        let _ = self.request_close(tab_close_scope(key), viewer);
                    }
                }
            }
            self.drain_core_outputs();
        } else {
            self.last_context_menu_rect = Some((surface, area_resp.response.rect));
            menu.just_opened = false;
            self.context_menu = Some(menu);
        }
    }

    fn batch_close_keys(
        &self,
        menu: &TabContextMenuState,
        batch: CloseTabs,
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
                let included = match batch {
                    CloseTabs::Others => index != anchor,
                    CloseTabs::Right => on_right,
                    CloseTabs::All => true,
                };
                (member.visible
                    && included
                    && self.can_close_scope(tab_close_scope(member.key), viewer))
                .then_some(member.key)
            })
            .collect()
    }

    fn render_overlay(
        &self,
        solved: &SurfaceLayout,
        avail: Rect,
        overlay: &SolvedOverlay,
        ui: &Ui,
        style: &EguiDockStyle,
    ) {
        let surface = solved.surface;
        let clip = avail.intersect(ui.clip_rect());
        let painter = ui
            .ctx()
            .layer_painter(LayerId::new(
                Order::Tooltip,
                self.widget_id(("overlay", surface)),
            ))
            .with_clip_rect(clip);

        let target_painter = |floating| match floating {
            None => Some(ui.painter_at(clip)),
            Some(target) => solved
                .contained
                .iter()
                .enumerate()
                .find(|(_, frame)| frame.id == target && !self.is_dragged_float(frame.id))
                .map(|(rank, frame)| {
                    ui.ctx()
                        .layer_painter(self.floating_layer(surface, rank, ui.layer_id()))
                        .with_clip_rect(to_egui_rect(frame.clip_bounds, avail).intersect(clip))
                }),
        };
        let preview_painter = target_painter(overlay.target_floating);
        if let Some(preview) = overlay.drop_preview
            && let Some(preview_painter) = preview_painter.as_ref()
        {
            preview_painter.rect(
                to_egui_rect(preview, avail).shrink(1.0),
                CornerRadius::same(4),
                style.drop_preview_fill,
                Stroke::new(1.5, style.accent),
                StrokeKind::Inside,
            );
        }

        if let Some(gap) = overlay.tab_gap
            && let Some(strip) = self.last_tab_strips.get(&(surface, gap.tabs_node))
            && let Some(preview_painter) = preview_painter.as_ref()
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
            let viewport = to_egui_rect(strip.viewport, avail);
            preview_painter.rect_filled(
                to_egui_rect(gap.header_bounds, avail),
                CornerRadius::same(3),
                style.accent.gamma_multiply(0.085),
            );
            let inset = 3.0_f32.min(viewport.width() * 0.5);
            let hat_x =
                (avail.min.x + gap_x as f32).clamp(viewport.min.x + inset, viewport.max.x - inset);
            let top = Pos2::new(hat_x, viewport.min.y + 4.0);
            let bottom = Pos2::new(hat_x, viewport.max.y - 4.0);
            preview_painter.line_segment([top, bottom], Stroke::new(2.0, style.accent));
            preview_painter.circle_filled(top, 2.8, style.accent);
            preview_painter.circle_filled(bottom, 2.8, style.accent);
        }

        if let Some(float_bounds) = overlay.floating_preview {
            let title = match &self.gesture {
                Gesture::Drag { title, .. } if !title.is_empty() => title.as_str(),
                _ => "Floating Panel",
            };
            paint_float_preview(&painter, to_egui_rect(float_bounds, avail), title, style);
        }

        for cluster in &overlay.guide_clusters {
            let floating = cluster.root.and_then(|root| {
                solved
                    .contained
                    .iter()
                    .find(|frame| frame.root == root)
                    .map(|frame| frame.id)
            });
            let Some(guide_painter) = target_painter(floating) else {
                continue;
            };
            if matches!(cluster.scope, GuideClusterScope::LocalNode(_))
                && !cluster.buttons.is_empty()
            {
                let mut hull = to_egui_rect(cluster.buttons[0].bounds, avail);
                for b in &cluster.buttons[1..] {
                    hull = hull.union(to_egui_rect(b.bounds, avail));
                }
                guide_painter.rect(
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
                paint_guide_button(&guide_painter, avail, btn, cluster.scope, style);
            }
        }
        if let Gesture::Drag { title, .. } = &self.gesture
            && let Some(source) = self.dockspace.active_drag_source()
            && let Some(pointer) = ui.ctx().input(|input| input.pointer.latest_pos())
            && self.dock_point(surface, pointer, ui.ctx()).is_some()
        {
            let shift = ui.ctx().input(|input| input.modifiers.shift);
            let float_mode = self.docking_with_shift != shift;
            let can_float = self.dockspace.can_float(source).is_ok();
            let dock_hint = if self.docking_with_shift {
                "Hold Shift to dock"
            } else {
                "Release Shift to dock"
            };
            if overlay.drop_allowed {
                let hint = if float_mode {
                    format!("Floating · {dock_hint}")
                } else if overlay.floating_preview.is_some() {
                    "Floating · Move onto a dock target to dock".to_owned()
                } else if can_float {
                    if self.docking_with_shift {
                        "Release Shift to float"
                    } else {
                        "Shift: Float"
                    }
                    .to_owned()
                } else {
                    "Docking".to_owned()
                };
                paint_drag_pill(
                    &painter,
                    clip,
                    pointer,
                    &format!("{title} · {hint}"),
                    false,
                    style,
                );
            } else {
                ui.ctx().set_cursor_icon(CursorIcon::NoDrop);
                let hint = if float_mode && !can_float {
                    format!("Cannot float · {dock_hint}")
                } else {
                    "Drop not allowed".to_owned()
                };
                paint_drag_pill(&painter, clip, pointer, &hint, true, style);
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

    fn tab_label(tabs: &SolvedTabs, key: TabKey, viewer: &mut impl PaneViewer) -> String {
        match key {
            TabKey::Item(id) => viewer.title(id).text().to_owned(),
            TabKey::Layout(_) => tabs
                .members
                .iter()
                .find(|member| member.key == key)
                .and_then(|member| member.layout_title.clone())
                .unwrap_or_else(|| "Layout".to_owned()),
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

fn any_pointer_press(ctx: &Context) -> Option<Pos2> {
    ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary | PointerButton::Secondary | PointerButton::Middle,
                pressed: true,
                ..
            } => Some(pos),
            _ => None,
        })
    })
}

fn keyboard_owner_id(viewport: ViewportId) -> Id {
    Id::unique(("dockspace_keyboard_owner", viewport))
}

fn paint_keyboard_accent(painter: &Painter, shape: impl Into<Shape>) {
    let ctx = painter.ctx();
    let id = keyboard_owner_id(ctx.viewport_id());
    let index = painter.add(shape);
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<KeyboardAccents>(id)
            .0
            .push((painter.layer_id(), index));
    });
}

fn allows_workspace_interaction(ui: &Ui) -> bool {
    ui.is_enabled()
        && ui
            .ctx()
            .memory(|memory| memory.allows_interaction(ui.layer_id()))
}

fn embedded_window_layer(viewport: ViewportId) -> LayerId {
    LayerId::new(Order::Middle, Id::unique(viewport))
}

fn surface_roots(surface: &DockSurface) -> impl Iterator<Item = dockspace::RootId> + '_ {
    surface
        .main
        .iter()
        .chain(surface.edge_docks.iter().map(|dock| &dock.root))
        .chain(surface.floating.iter().map(|frame| &frame.root))
        .map(|root| root.id)
}

fn collapsible_drawer(layout: &SurfaceLayout, tabs: &SolvedTabs) -> Option<(DockSide, DockSide)> {
    layout
        .edge_docks
        .iter()
        .find(|dock| dock.root == tabs.root && dock.open && dock.collapsible)
        .map(|dock| (dock.side, dock.physical_side))
}

fn focus_at(tree: &SolvedTree, point: LogicalPoint) -> Option<NodeId> {
    tree.tabs
        .iter()
        .rev()
        .find(|tabs| {
            tabs.selected.is_some()
                && tabs
                    .header_bounds
                    .is_some_and(|bounds| bounds.contains(point))
        })
        .map(|tabs| tabs.node)
        .or_else(|| {
            tree.panes
                .iter()
                .find(|pane| pane.clip_bounds.contains(point))
                .and_then(|pane| pane.tabs_node)
        })
        .or_else(|| {
            tree.tabs
                .iter()
                .rev()
                .find(|tabs| tabs.selected.is_some() && tabs.content_clip.contains(point))
                .map(|tabs| tabs.node)
        })
        .or_else(|| {
            tree.panes
                .iter()
                .find(|pane| pane.clip_bounds.contains(point))
                .map(|pane| pane.node)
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

fn menu_keyboard_id(layer: LayerId) -> Id {
    layer.id.with("keyboard")
}

fn capture_menu_focus(ui: &Ui, layer: LayerId, just_opened: bool) {
    let id = menu_keyboard_id(layer);
    let response = ui.interact(Rect::NOTHING, id, Sense::focusable_noninteractive());
    if just_opened {
        response.request_focus();
    }
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: true,
                vertical_arrows: true,
                escape: true,
                ..Default::default()
            },
        );
    });
}

fn menu_navigation(ctx: &Context) -> Option<Key> {
    ctx.input_mut(|input| {
        [Key::ArrowUp, Key::ArrowDown, Key::Enter]
            .into_iter()
            .find(|key| input.consume_key(Modifiers::NONE, *key))
    })
}

fn panel_menu_row(
    ui: &mut Ui,
    id: Id,
    action: PanelAction,
    highlighted: bool,
    style: &EguiDockStyle,
) -> egui::Response {
    let (label, icon) = action.presentation();
    let (_, rect) = ui.allocate_space(Vec2::new(205.0, 25.0));
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::labeled(Role::MenuItem, response.enabled(), label));
    let painter = ui.painter_at(rect);
    if highlighted || response.hovered() || response.has_focus() {
        painter.rect_filled(rect, CornerRadius::same(4), style.tab_hover_bg);
    }
    if let Some(icon) = icon {
        paint_action_icon(
            &painter,
            Pos2::new(rect.min.x + 13.0, rect.center().y),
            icon,
            style.text_inactive,
        );
    }
    painter.text(
        Pos2::new(rect.min.x + 27.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        style.text_active,
    );
    response
}

fn resize_drag_points(
    response: &egui::Response,
    avail: Rect,
) -> Option<(LogicalPoint, LogicalPoint)> {
    if !response.drag_started_by(PointerButton::Primary) {
        return None;
    }
    response.ctx.input(|input| {
        let position = input.pointer.interact_pos()?;
        let origin = input.pointer.press_origin().unwrap_or(position);
        Some((
            to_local_point(origin, avail),
            to_local_point(position, avail),
        ))
    })
}

const fn splitter_cursor(axis: Axis) -> CursorIcon {
    match axis {
        Axis::Horizontal => CursorIcon::ResizeHorizontal,
        Axis::Vertical => CursorIcon::ResizeVertical,
    }
}

fn paint_divider(
    painter: &Painter,
    rect: Rect,
    axis: Axis,
    highlight: Option<f32>,
    style: &EguiDockStyle,
) {
    let (length, size) = match axis {
        Axis::Horizontal => (rect.height(), Vec2::new(1.0, rect.height())),
        Axis::Vertical => (rect.width(), Vec2::new(rect.width(), 1.0)),
    };
    painter.rect_filled(
        Rect::from_center_size(rect.center(), size),
        CornerRadius::ZERO,
        style.border_color,
    );
    if let Some(extent) = highlight {
        let extent = extent.min(length);
        let size = match axis {
            Axis::Horizontal => Vec2::new(2.5, extent),
            Axis::Vertical => Vec2::new(extent, 2.5),
        };
        painter.rect_filled(
            Rect::from_center_size(rect.center(), size),
            CornerRadius::same(2),
            style.splitter_hover,
        );
    }
}

fn paint_edge_strip(
    painter: &Painter,
    rect: Rect,
    side: DockSide,
    titles: &[String],
    hovered: bool,
    style: &EguiDockStyle,
) {
    let background = if hovered {
        style.tab_hover_bg
    } else {
        style.collapsed_strip_bg
    };
    painter.rect_filled(rect, CornerRadius::ZERO, background);
    let edge = match side {
        DockSide::Left => [rect.right_top(), rect.right_bottom()],
        DockSide::Right => [rect.left_top(), rect.left_bottom()],
        DockSide::Top => [rect.left_bottom(), rect.right_bottom()],
        DockSide::Bottom => [rect.left_top(), rect.right_top()],
    };
    painter.line_segment(edge, style.border_stroke());
    let icon = ActionIcon::panel(side, true);
    if matches!(side, DockSide::Top | DockSide::Bottom) {
        let icon_center = Pos2::new((rect.min.x + 15.0).min(rect.center().x), rect.center().y);
        paint_action_icon(painter, icon_center, icon, style.text_active);
        painter.text(
            Pos2::new(icon_center.x + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            titles.join("  ·  "),
            FontId::proportional(12.0),
            style.text_inactive,
        );
    } else {
        let icon_center = Pos2::new(rect.center().x, (rect.min.y + 15.0).min(rect.center().y));
        paint_action_icon(painter, icon_center, icon, style.text_active);
        let width = (rect.width() - 6.0).clamp(0.0, 19.0);
        if width < 10.0 {
            return;
        }
        for (index, title) in titles.iter().enumerate() {
            let y = icon_center.y + 24.0 + index as f32 * 22.0;
            if y + 9.0 >= rect.max.y {
                break;
            }
            let center = Pos2::new(icon_center.x, y);
            let badge = Rect::from_center_size(center, Vec2::new(width, 18.0));
            painter.rect_filled(badge, CornerRadius::same(4), style.tab_active_bg);
            if let Some(initial) = title.chars().find(|character| character.is_alphanumeric()) {
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    initial.to_uppercase().to_string(),
                    FontId::proportional(10.0),
                    style.text_inactive,
                );
            }
        }
    }
}

const fn top_corners(radius: CornerRadius) -> CornerRadius {
    CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    }
}

fn paint_floating_shadow(painter: &Painter, rect: Rect, frontmost: bool, style: &EguiDockStyle) {
    let elevation = if frontmost { 1.0 } else { 0.58 };
    for (spread, offset, blur, alpha) in [
        (7.5, 6.0, 13.0, 0.24),
        (4.5, 4.0, 8.0, 0.33),
        (1.5, 2.0, 4.0, 0.49),
    ] {
        let bounds = rect
            .translate(Vec2::new(0.0, offset * elevation))
            .expand(spread * elevation);
        painter.add(
            egui::epaint::RectShape::filled(
                bounds,
                style.floating_corner_radius,
                style.floating_shadow.gamma_multiply(alpha * elevation),
            )
            .with_blur_width(blur * elevation),
        );
    }
}

fn paint_float_preview(painter: &Painter, rect: Rect, title: &str, style: &EguiDockStyle) {
    paint_floating_shadow(painter, rect, true, style);
    painter.rect_filled(rect, style.floating_corner_radius, style.float_preview_fill);
    let title_rect =
        Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height().min(29.0)));
    painter.rect_filled(
        title_rect,
        top_corners(style.floating_corner_radius),
        style.floating_title_bg.gamma_multiply(0.94),
    );
    painter.line_segment(
        [title_rect.left_bottom(), title_rect.right_bottom()],
        style.border_stroke(),
    );
    let badge = Rect::from_center_size(
        Pos2::new(title_rect.max.x - 29.0, title_rect.center().y),
        Vec2::new(43.0, 17.0),
    );
    painter.with_clip_rect(title_rect).rect_filled(
        badge,
        CornerRadius::same(5),
        style.drop_preview_fill,
    );
    painter.with_clip_rect(title_rect).text(
        badge.center(),
        Align2::CENTER_CENTER,
        "Float",
        FontId::proportional(11.0),
        style.text_active,
    );
    let label_clip = Rect::from_min_max(
        title_rect.min,
        Pos2::new(badge.min.x - 5.0, title_rect.max.y),
    );
    painter.with_clip_rect(label_clip).text(
        Pos2::new(title_rect.min.x + 10.0, title_rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.0),
        style.text_active,
    );
    painter.rect_stroke(
        rect,
        style.floating_corner_radius,
        Stroke::new(1.5, style.float_preview_stroke),
        StrokeKind::Inside,
    );
}

fn paint_drag_pill(
    painter: &Painter,
    clip: Rect,
    cursor: Pos2,
    label: &str,
    invalid: bool,
    style: &EguiDockStyle,
) {
    let font = FontId::proportional(12.0);
    let text = painter.layout_no_wrap(label.to_owned(), font, style.text_active);
    let icon_width = if invalid { 16.0 } else { 0.0 };
    let size = Vec2::new(
        (text.size().x + 20.0 + icon_width).min(clip.width()),
        25.0_f32.min(clip.height()),
    );
    let x = (cursor.x + 15.0).min(clip.max.x - size.x).max(clip.min.x);
    let y = if cursor.y + 20.0 + size.y <= clip.max.y {
        cursor.y + 20.0
    } else {
        cursor.y - size.y - 8.0
    };
    let rect = Rect::from_min_size(Pos2::new(x, y.max(clip.min.y)), size);
    let border = if invalid {
        style.dirty_indicator_color
    } else {
        style.focused_border_color
    };
    painter.rect(
        rect,
        CornerRadius::same(8),
        style.tab_active_bg,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if invalid {
        paint_action_icon(
            painter,
            Pos2::new(rect.min.x + 12.0, rect.center().y),
            ActionIcon::Ban,
            border,
        );
    }
    painter
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(
                rect.min.x + 10.0 + icon_width,
                rect.center().y - text.size().y * 0.5,
            ),
            text,
            style.text_active,
        );
}

fn paint_guide_button(
    painter: &Painter,
    avail: Rect,
    btn: &DropGuideButton,
    scope: GuideClusterScope,
    style: &EguiDockStyle,
) {
    let r = to_egui_rect(btn.bounds, avail);
    let bg = if !btn.enabled {
        style.guide_bg.gamma_multiply(0.63)
    } else if btn.active {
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

    let fg = if !btn.enabled {
        style.text_inactive.gamma_multiply(0.55)
    } else if btn.active {
        Color32::WHITE
    } else {
        style.accent
    };
    if matches!(scope, GuideClusterScope::OuterRoot(_))
        && let Some(side) = btn.physical_side
    {
        let outward = side_normal(side);
        let edge = r.center() + outward * 5.7;
        let tangent = outward.rot90() * 5.0;
        let stroke = Stroke::new(1.5, fg);
        painter.line_segment([edge - tangent, edge + tangent], stroke);
        paint_arrow(painter, edge - outward * 11.0, edge - outward * 2.7, stroke);
        return;
    }
    let inner = r.shrink((r.width().min(r.height()) * 0.24).clamp(4.0, 7.0));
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
    painter.rect_filled(
        fill.intersect(inner.shrink(1.0)),
        CornerRadius::same(1),
        fg.gamma_multiply(0.75),
    );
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
    Ellipsis,
    LayoutGrid,
    Check,
    SplitRight,
    SplitDown,
    Ban,
    PanelLeftClose,
    PanelLeftOpen,
    PanelRightClose,
    PanelRightOpen,
    PanelTopClose,
    PanelTopOpen,
    PanelBottomClose,
    PanelBottomOpen,
}

impl ActionIcon {
    const fn panel(side: DockSide, open: bool) -> Self {
        match (side, open) {
            (DockSide::Left, false) => Self::PanelLeftClose,
            (DockSide::Left, true) => Self::PanelLeftOpen,
            (DockSide::Right, false) => Self::PanelRightClose,
            (DockSide::Right, true) => Self::PanelRightOpen,
            (DockSide::Top, false) => Self::PanelTopClose,
            (DockSide::Top, true) => Self::PanelTopOpen,
            (DockSide::Bottom, false) => Self::PanelBottomClose,
            (DockSide::Bottom, true) => Self::PanelBottomOpen,
        }
    }
}

fn action_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: ActionIcon,
    tooltip: &str,
    enabled: bool,
    style: &EguiDockStyle,
) -> bool {
    if !rect.is_positive() {
        return false;
    }
    let enabled = enabled && allows_workspace_interaction(ui);
    let response = ui.interact(
        rect,
        id.with(icon),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tooltip));
    let painter = ui.painter_at(rect);
    let color = if enabled && (response.hovered() || response.has_focus()) {
        painter.rect_filled(rect.shrink(2.0), CornerRadius::same(4), style.tab_hover_bg);
        style.text_active
    } else if !enabled {
        style.text_inactive.gamma_multiply(0.5)
    } else {
        style.text_inactive
    };
    paint_action_icon(&painter, rect.center(), icon, color);
    enabled
        && response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip)
            .clicked()
}

#[allow(clippy::too_many_arguments)]
fn press_or_keyboard_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: ActionIcon,
    label: &str,
    enabled: bool,
    presented_hit: Option<bool>,
    style: &EguiDockStyle,
) -> bool {
    let clicked = action_button(ui, rect, id, icon, label, enabled, style);
    let ctx = ui.ctx();
    enabled
        && allows_workspace_interaction(ui)
        && (pointer_press(ctx, PointerButton::Primary).is_some_and(|pos| {
            presented_hit.unwrap_or_else(|| {
                rect.intersect(ui.clip_rect()).contains(pos)
                    && ctx.layer_id_at(pos) == Some(ui.layer_id())
            })
        }) || (clicked
            && !ctx.input(|input| input.pointer.button_clicked(PointerButton::Primary))))
}

fn side_normal(side: DockSide) -> Vec2 {
    match side {
        DockSide::Left => -Vec2::X,
        DockSide::Right => Vec2::X,
        DockSide::Top => -Vec2::Y,
        DockSide::Bottom => Vec2::Y,
    }
}

fn paint_arrow(painter: &Painter, start: Pos2, end: Pos2, stroke: Stroke) {
    let direction = (end - start).normalized();
    let arms = direction.rot90() * 2.1;
    let base = end - direction * 2.6;
    painter.line_segment([start, end], stroke);
    painter.line_segment([base + arms, end], stroke);
    painter.line_segment([base - arms, end], stroke);
}

fn paint_panel_icon(painter: &Painter, center: Pos2, side: DockSide, open: bool, stroke: Stroke) {
    let normal = side_normal(side);
    let tangent = normal.rot90();
    let frame = Rect::from_center_size(center, Vec2::splat(12.0));
    painter.rect_stroke(frame, CornerRadius::same(2), stroke, StrokeKind::Inside);
    let divider = center + normal * 2.4;
    painter.line_segment([divider - tangent * 4.7, divider + tangent * 4.7], stroke);
    let direction = if open { -normal } else { normal };
    let arrow = center - normal * 1.6;
    paint_arrow(
        painter,
        arrow - direction * 2.3,
        arrow + direction * 2.3,
        stroke,
    );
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
        ActionIcon::Ellipsis => {
            for offset in [-3.8, 0.0, 3.8] {
                painter.circle_filled(c + Vec2::X * offset, 1.05, color);
            }
        }
        ActionIcon::LayoutGrid => {
            for x in [-2.8, 2.8] {
                for y in [-2.8, 2.8] {
                    let tile = Rect::from_center_size(c + Vec2::new(x, y), Vec2::splat(4.1));
                    painter.rect_stroke(
                        tile,
                        CornerRadius::same(1),
                        Stroke::new(1.0, color),
                        StrokeKind::Inside,
                    );
                }
            }
        }
        ActionIcon::Check => {
            let elbow = c + Vec2::new(-1.0, 2.6);
            painter.line_segment([c + Vec2::new(-4.0, -0.3), elbow], s);
            painter.line_segment([elbow, c + Vec2::new(4.2, -3.0)], s);
        }
        ActionIcon::SplitRight | ActionIcon::SplitDown => {
            let frame = Rect::from_center_size(c, Vec2::new(12.0, 10.0));
            painter.rect_stroke(frame, CornerRadius::same(1), s, StrokeKind::Inside);
            let min = if icon == ActionIcon::SplitRight {
                Pos2::new(c.x + 0.5, frame.min.y + 2.0)
            } else {
                Pos2::new(frame.min.x + 2.0, c.y + 0.5)
            };
            painter.rect_filled(
                Rect::from_min_max(min, frame.max - Vec2::splat(2.0)),
                CornerRadius::same(1),
                color,
            );
        }
        ActionIcon::Ban => {
            painter.circle_stroke(c, 4.9, s);
            let diagonal = Vec2::splat(3.4);
            painter.line_segment([c - diagonal, c + diagonal], s);
        }
        ActionIcon::PanelLeftClose | ActionIcon::PanelLeftOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Left,
                icon == ActionIcon::PanelLeftOpen,
                s,
            );
        }
        ActionIcon::PanelRightClose | ActionIcon::PanelRightOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Right,
                icon == ActionIcon::PanelRightOpen,
                s,
            );
        }
        ActionIcon::PanelTopClose | ActionIcon::PanelTopOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Top,
                icon == ActionIcon::PanelTopOpen,
                s,
            );
        }
        ActionIcon::PanelBottomClose | ActionIcon::PanelBottomOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Bottom,
                icon == ActionIcon::PanelBottomOpen,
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
