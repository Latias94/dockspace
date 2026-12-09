//! Central GPUI [`DockWorkspace`] entity coordinating `dockspace` core, panels, and multi-window surfaces.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dockspace::{
    Axis, ChromeInsets, CloseApprovalItem, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy,
    CloseResolution, CloseScope, CloseToken, ContainerChromeQuery, DesktopDragInput, DockEffect,
    DockError, DockEvent, DockLayout, DockPolicy, DockSide, Dockspace, DragModifiers, DragSource,
    DragStatus, DragUpdate, DropZone, EdgeDockSpec, ExternalDragPreview, ExternalDropTarget,
    FloatingChromeQuery, FloatingId, ItemId, JunctionId, LayoutConfig, LayoutDirection,
    LayoutMetrics, LogicalPoint, LogicalRect, MAIN_SURFACE, NodeId, PaneSizing, PhysicalRect,
    ResizeEdge, RootId, SolvedTabs, SplitterAdjustment, SplitterId, SurfaceId, SurfaceKind,
    SurfaceLayout, TabDropSlot, TabKey, ViewportPlacement, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionPreference, MotionSettings};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, CursorStyle, Entity, EventEmitter,
    Hitbox, Modifiers, Pixels, Point, ScrollHandle, SharedString, Subscription, Task, WeakEntity,
    Window, WindowId, WindowOptions, point, px,
};

#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::sample_desktop_drag;
use crate::multiview_bridge::{
    SurfaceWindowRegistry, apply_window_placement, invalidate_monitor_cache, logical_to_bounds,
    point_to_logical, pop_out_window_options, programmatic_pop_out_placement,
    provisional_window_options,
};
use crate::panel::{DockPanel, DockPanelHandle};
use crate::skin::{DockChromeSkin, GpuiKitDockSkin};
use crate::view::{DockSurfaceView, ProvisionalDragView};

/// Minimum pointer travel in logical pixels before a tab or pane press becomes a docking drag.
const DRAG_THRESHOLD_PX: f32 = 5.0;

#[derive(Clone)]
struct PendingDrag {
    surface: SurfaceId,
    source: DragSource,
    start_pos: Point<Pixels>,
    title: SharedString,
}

/// Tracks an in-flight asynchronous `gpui_kit::open_window` task for a pop-out or provisional
/// surface, coalescing follow-up placement/visibility/focus effects and closing any window that
/// finishes opening after the surface was retired or cancelled.
struct PendingSurfaceOpen {
    open_gen: u64,
    placement: Option<ViewportPlacement>,
    provisional_bounds: Option<PhysicalRect>,
    provisional_visible: Option<bool>,
    provisional_passthrough: Option<bool>,
    activate: bool,
    focus_item: Option<ItemId>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MeasuredLocalTab {
    pub(crate) key: TabKey,
    pub(crate) ordinal: usize,
    pub(crate) selected: bool,
    pub(crate) bounds: LogicalRect,
    pub(crate) visible_bounds: LogicalRect,
}

#[derive(Clone, Debug)]
pub(crate) struct MeasuredTabBar {
    pub(crate) node: NodeId,
    pub(crate) floating_owner: Option<FloatingId>,
    pub(crate) header_local: LogicalRect,
    pub(crate) suffix_local: Option<LogicalRect>,
    pub(crate) tabs: Vec<MeasuredLocalTab>,
    pub(crate) visible_count: usize,
    pub(crate) direction: LayoutDirection,
    pub(crate) rendered_rtl: Option<bool>,
    pub(crate) rtl_leading_children: usize,
}

impl MeasuredTabBar {
    fn physically_rtl(&self) -> bool {
        if self.tabs.len() >= 2 {
            self.tabs[0].bounds.center().x() > self.tabs[self.tabs.len() - 1].bounds.center().x()
        } else if let Some(rtl) = self.rendered_rtl {
            rtl
        } else {
            self.direction == LayoutDirection::Rtl
        }
    }

    fn tab_viewport_x_range(&self) -> (f64, f64) {
        let mut min_x = self.header_local.x();
        let mut max_x = self.header_local.max().x();
        if let Some(suffix) = self.suffix_local {
            if suffix.center().x() >= self.header_local.center().x() {
                max_x = max_x.min(suffix.x());
            } else {
                min_x = min_x.max(suffix.max().x());
            }
        }
        (min_x, max_x.max(min_x))
    }

    pub(crate) fn resolve_slot(
        &self,
        surface: SurfaceId,
        local_pos: LogicalPoint,
    ) -> Option<TabDropSlot> {
        if !self.header_local.contains(local_pos) {
            return None;
        }
        if self
            .suffix_local
            .is_some_and(|suffix| suffix.contains(local_pos))
        {
            return None;
        }

        if !self.tabs.is_empty() {
            let hovered_tab = self
                .tabs
                .iter()
                .find(|t| t.visible_bounds.contains(local_pos))
                .and_then(|t| (!t.selected).then_some(t.key));
            let rtl = self.physically_rtl();
            let mut index = self.tabs.last().map_or(0, |t| t.ordinal + 1);
            for tab in &self.tabs {
                let mid = tab.bounds.center().x();
                let before = if rtl {
                    local_pos.x() > mid
                } else {
                    local_pos.x() < mid
                };
                if before {
                    index = tab.ordinal;
                    break;
                }
            }
            return Some(TabDropSlot {
                surface,
                tabs_node: self.node,
                index,
                hovered_tab,
            });
        }

        // Graceful fallback only when a custom skin did not record individual tab bounds.
        if self.visible_count == 0 {
            return None;
        }
        let avail_w = self
            .suffix_local
            .map_or_else(
                || self.header_local.width() * 0.75,
                |s| (s.x() - self.header_local.x()).max(1.0),
            )
            .max(1.0);
        let rel_x = (local_pos.x() - self.header_local.x()).max(0.0);
        let approx_tab_w = (avail_w / (self.visible_count as f64)).clamp(48.0, 180.0);
        let index = ((rel_x / approx_tab_w).round() as usize).min(self.visible_count);
        Some(TabDropSlot {
            surface,
            tabs_node: self.node,
            index,
            hovered_tab: None,
        })
    }

    pub(crate) fn measured_gap_x(&self, index: usize) -> Option<Pixels> {
        if self.tabs.is_empty() {
            return None;
        }
        let rtl = self.physically_rtl();
        let x = self
            .tabs
            .iter()
            .find(|t| t.ordinal == index)
            .map(|t| {
                if rtl {
                    t.bounds.max().x()
                } else {
                    t.bounds.x()
                }
            })
            .or_else(|| {
                self.tabs.last().map(|t| {
                    if rtl {
                        t.bounds.x()
                    } else {
                        t.bounds.max().x()
                    }
                })
            })?;
        let (min_x, max_x) = self.tab_viewport_x_range();
        let clamped = x.clamp(min_x, (max_x - 3.0).max(min_x));
        Some(px(clamped as f32))
    }
}

pub(crate) fn resolve_tab_slot_in_bars(
    surface: SurfaceId,
    local_pos: LogicalPoint,
    floating_owner: Option<FloatingId>,
    bars: &[MeasuredTabBar],
) -> Option<TabDropSlot> {
    bars.iter()
        .filter(|tb| tb.floating_owner == floating_owner)
        .find_map(|tb| tb.resolve_slot(surface, local_pos))
}

struct WorkspaceMetrics<'a> {
    panels: &'a BTreeMap<ItemId, DockPanelHandle>,
    skin: &'a Arc<dyn DockChromeSkin>,
    cx: &'a App,
}

impl LayoutMetrics for WorkspaceMetrics<'_> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.panels
            .get(&item)
            .map_or_else(PaneSizing::default, |h| h.sizing(self.cx))
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, config: &LayoutConfig) -> ChromeInsets {
        self.skin.chrome_insets_for(query, config, self.cx)
    }

    fn floating_title_height(&self, query: FloatingChromeQuery<'_>, _config: &LayoutConfig) -> f64 {
        f64::from(self.skin.floating_title_bar_height_for(query, self.cx))
    }
}

/// Callback invoked when a [`ClosePlan`] remains pending after querying per-panel hooks.
///
/// Always invoked outside any [`DockWorkspace`] entity borrow so calling `workspace.update`
/// synchronously inside the handler is completely safe.
pub type ClosePlanHandler = Rc<dyn Fn(ClosePlan, &mut Window, &mut App)>;

/// Callback invoked when an external data drag commits over a docking target.
///
/// Always invoked outside any [`DockWorkspace`] entity borrow.
pub type ExternalDropHandler = Rc<dyn Fn(ExternalDropTarget, &mut Window, &mut App)>;

/// Callback invoked after [`DockWorkspace`] solves a surface's layout during prepaint.
pub type LayoutSolvedHandler = Rc<dyn Fn(SurfaceId, &SurfaceLayout, Bounds<Pixels>)>;

/// Custom pop-out window factory enabling host applications to decorate [`WindowOptions`]
/// and wrap [`DockSurfaceView`] with application chrome, themes, or keymap contexts.
pub type PopOutWindowFactory = Rc<
    dyn Fn(
        SurfaceId,
        WindowOptions,
        Entity<DockWorkspace>,
        &mut App,
    ) -> Result<AnyWindowHandle, String>,
>;

/// Callback invoked if opening a pop-out OS window fails and its panels are recovered back into the primary surface.
pub type SurfaceOpenErrorHandler = Rc<dyn Fn(SurfaceId, String, &mut App)>;

#[cfg(any(test, feature = "test-support"))]
type DesktopDragSampler = Box<dyn FnMut() -> Option<DesktopDragInput>>;

/// Shared GPUI entity owning a `dockspace` workspace, registered [`DockPanel`] views,
/// chrome skin, active gestures, and all open OS windows (main + pop-outs).
pub struct DockWorkspace {
    dockspace: Dockspace,
    panels: BTreeMap<ItemId, DockPanelHandle>,
    skin: Arc<dyn DockChromeSkin>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    epoch: Instant,
    hover_timer: Option<(Duration, Task<()>)>,
    #[cfg(any(test, feature = "test-support"))]
    desktop_drag_sampler: Option<DesktopDragSampler>,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference_override: Option<MotionPreference>,
    windows: SurfaceWindowRegistry,
    pending_surface_opens: BTreeMap<SurfaceId, PendingSurfaceOpen>,
    next_open_gen: u64,
    last_layouts: BTreeMap<SurfaceId, SurfaceLayout>,
    surface_geometries: BTreeMap<SurfaceId, (Bounds<Pixels>, f32)>,
    measured_tab_bars: BTreeMap<SurfaceId, Vec<MeasuredTabBar>>,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    hovered_tab: Option<(NodeId, TabKey)>,
    tab_scroll_handles: BTreeMap<NodeId, ScrollHandle>,
    pending_drag: Option<PendingDrag>,
    active_gesture_surface: Option<SurfaceId>,
    active_floating_move: Option<(SurfaceId, FloatingId)>,
    active_resize_cursor: Option<CursorStyle>,
    active_drag_title: SharedString,
    active_drag_modifiers: DragModifiers,
    drag_pointer: Option<(SurfaceId, Point<Pixels>)>,
    last_pointer_state: Option<(SurfaceId, Point<Pixels>, bool)>,
    hovered_splitter: Option<SplitterId>,
    hovered_junction: Option<JunctionId>,
    hovered_edge_dock: Option<(SurfaceId, DockSide)>,
    close_plan_handler: Option<ClosePlanHandler>,
    external_drop_handler: Option<ExternalDropHandler>,
    layout_solved_handler: Option<LayoutSolvedHandler>,
    pop_out_window_factory: Option<PopOutWindowFactory>,
    surface_open_error_handler: Option<SurfaceOpenErrorHandler>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DockEvent> for DockWorkspace {}

impl DockWorkspace {
    /// Creates a new [`DockWorkspace`] entity initialized with `layout` and `policy`.
    ///
    /// If `layout` already contains durable pop-out surfaces (for example after restoring a
    /// multi-window `DockDocument`), their OS windows are automatically opened on the next
    /// deferred GPUI tick.
    pub fn new(
        layout: DockLayout,
        policy: DockPolicy,
        cx: &mut App,
    ) -> Result<Entity<Self>, DockError> {
        let mut dockspace = Dockspace::from_layout(layout, policy)?;
        let has_initial_pop_outs = dockspace
            .surfaces()
            .into_iter()
            .any(|s| dockspace.surface_kind(s) == Some(SurfaceKind::PopOut));
        if has_initial_pop_outs {
            dockspace.emit_open_pop_out_effects();
        }
        let entity = cx.new(|cx| {
            let weak_closed = cx.weak_entity();
            let window_closed_sub = cx.on_window_closed(move |cx, window_id| {
                if let Some(ws) = weak_closed.upgrade() {
                    ws.update(cx, |ws: &mut Self, cx| {
                        ws.handle_window_closed(window_id, cx);
                    });
                }
            });

            // Intercept Escape and guard non-Escape keystrokes while a dockspace gesture is active
            // on a window belonging to this workspace (preventing hotkeys/bare keys from leaking
            // into underlying panels mid-drag or cancelling gestures in unrelated windows).
            let weak_keys = cx.weak_entity();
            let keystroke_sub = cx.intercept_keystrokes(move |ev, window, cx| {
                let Some(ws) = weak_keys.upgrade() else {
                    return;
                };
                let window_id = window.window_handle().window_id();
                let (belongs_to_workspace, has_any_gesture, is_active_drag_or_resize) = {
                    let read = ws.read(cx);
                    (
                        read.windows.contains_window(window_id),
                        read.has_active_gesture(),
                        read.dockspace.is_dragging() || read.dockspace.is_resizing(),
                    )
                };
                if !belongs_to_workspace || !has_any_gesture {
                    return;
                }
                if ev.keystroke.key == "escape" {
                    if ws.update(cx, Self::cancel_active_gestures) {
                        cx.stop_propagation();
                    }
                } else if ev.keystroke.is_modifier_key() {
                    // GPUI synthesizes a standalone modifier keystroke on Shift/Alt release; update
                    // live drag modifiers immediately and let `on_modifiers_changed` continue.
                    if let Some(surface) = ws.read(cx).windows.surface_for_window(window_id) {
                        let mods = window.modifiers();
                        ws.update(cx, |ws, cx| {
                            ws.handle_modifiers_changed(surface, mods, window, cx);
                        });
                    }
                } else if is_active_drag_or_resize {
                    cx.stop_propagation();
                }
            });

            Self {
                dockspace,
                panels: BTreeMap::new(),
                skin: Arc::new(GpuiKitDockSkin::default()),
                direction: LayoutDirection::Ltr,
                docking_with_shift: false,
                epoch: cx.background_executor().now(),
                hover_timer: None,
                #[cfg(any(test, feature = "test-support"))]
                desktop_drag_sampler: None,
                #[cfg(feature = "motion")]
                motion_settings: MotionSettings::default(),
                #[cfg(feature = "motion")]
                motion_preference_override: None,
                windows: SurfaceWindowRegistry::default(),
                pending_surface_opens: BTreeMap::new(),
                next_open_gen: 1,
                last_layouts: BTreeMap::new(),
                surface_geometries: BTreeMap::new(),
                measured_tab_bars: BTreeMap::new(),
                focused_nodes: BTreeMap::new(),
                hovered_tab: None,
                tab_scroll_handles: BTreeMap::new(),
                pending_drag: None,
                active_gesture_surface: None,
                active_floating_move: None,
                active_resize_cursor: None,
                active_drag_title: SharedString::default(),
                active_drag_modifiers: DragModifiers::default(),
                drag_pointer: None,
                last_pointer_state: None,
                hovered_splitter: None,
                hovered_junction: None,
                hovered_edge_dock: None,
                close_plan_handler: None,
                external_drop_handler: None,
                layout_solved_handler: None,
                pop_out_window_factory: None,
                surface_open_error_handler: None,
                _subscriptions: vec![window_closed_sub, keystroke_sub],
            }
        });
        if has_initial_pop_outs {
            let weak = entity.downgrade();
            cx.defer(move |cx| {
                if let Some(ws) = weak.upgrade() {
                    ws.update(cx, Self::sync_and_notify);
                }
            });
        }
        Ok(entity)
    }

    /// Replaces the chrome skin used across all surfaces of this workspace.
    pub fn set_skin(&mut self, skin: impl DockChromeSkin, cx: &mut Context<Self>) {
        self.set_skin_arc(Arc::new(skin), cx);
    }

    /// Replaces the chrome skin with a shared, type-erased skin.
    pub fn set_skin_arc(&mut self, skin: Arc<dyn DockChromeSkin>, cx: &mut Context<Self>) {
        self.skin = skin;
        self.sync_and_notify(cx);
    }

    /// Returns the currently installed chrome skin.
    #[must_use]
    pub fn skin(&self) -> Arc<dyn DockChromeSkin> {
        Arc::clone(&self.skin)
    }

    /// Sets the workspace layout direction (`Ltr` or `Rtl`).
    pub fn set_direction(&mut self, direction: LayoutDirection, cx: &mut Context<Self>) {
        self.direction = direction;
        self.sync_and_notify(cx);
    }

    /// Returns the current workspace layout direction.
    #[must_use]
    pub const fn direction(&self) -> LayoutDirection {
        self.direction
    }

    /// Configures Shift-key docking polarity (like Dear `ImGui` `io.ConfigDockingWithShift`).
    ///
    /// - `false` (default): dragging docks normally; holding `Shift` suppresses docking so the drag stays floating.
    /// - `true`: dragging floats freely without showing docking guides; holding `Shift` enables docking guides and snap.
    pub fn set_docking_with_shift(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.docking_with_shift != enabled {
            self.docking_with_shift = enabled;
            self.sync_and_notify(cx);
        }
    }

    /// Returns whether holding `Shift` is required to activate docking during drags.
    #[must_use]
    pub const fn docking_with_shift(&self) -> bool {
        self.docking_with_shift
    }

    /// Configures motion settings (`feature = "motion"`).
    #[cfg(feature = "motion")]
    pub fn set_motion_settings(&mut self, settings: MotionSettings, cx: &mut Context<Self>) {
        self.motion_settings = settings;
        self.sync_and_notify(cx);
    }

    /// Returns the current spring motion settings.
    #[cfg(feature = "motion")]
    #[must_use]
    pub const fn motion_settings(&self) -> MotionSettings {
        self.motion_settings
    }

    /// Settles all motion at the current solved geometry.
    #[cfg(feature = "motion")]
    pub fn settle_motion(&mut self, cx: &mut Context<Self>) {
        self.dockspace.settle_motion();
        self.sync_and_notify(cx);
    }

    /// Overrides the automatic OS `reduce_motion` preference (`feature = "motion"`).
    #[cfg(feature = "motion")]
    pub fn set_motion_preference(&mut self, preference: MotionPreference, cx: &mut Context<Self>) {
        self.motion_preference_override = Some(preference);
        self.sync_and_notify(cx);
    }

    /// Clears any explicit motion override so the workspace follows `cx.reduce_motion()`.
    #[cfg(feature = "motion")]
    pub fn clear_motion_preference_override(&mut self, cx: &mut Context<Self>) {
        self.motion_preference_override = None;
        self.sync_and_notify(cx);
    }

    /// Returns the effective [`MotionPreference`] taking `cx.reduce_motion()` into account.
    #[cfg(feature = "motion")]
    #[must_use]
    pub fn effective_motion_preference(&self, cx: &App) -> MotionPreference {
        if let Some(explicit) = self.motion_preference_override {
            explicit
        } else if cx.reduce_motion() {
            MotionPreference::Reduced
        } else {
            MotionPreference::Full
        }
    }

    /// Installs an app-level handler invoked whenever a deferred [`ClosePlan`] remains pending
    /// (for example to present a `gpui-component` `Dialog`).
    pub fn on_close_plan(&mut self, handler: impl Fn(ClosePlan, &mut Window, &mut App) + 'static) {
        self.close_plan_handler = Some(Rc::new(handler));
    }

    /// Installs an app-level handler invoked when an external data drag commits onto a dock target.
    pub fn on_external_drop(
        &mut self,
        handler: impl Fn(ExternalDropTarget, &mut Window, &mut App) + 'static,
    ) {
        self.external_drop_handler = Some(Rc::new(handler));
    }

    /// Installs a prepaint callback notified whenever a surface's [`SurfaceLayout`] is solved.
    pub fn on_layout_solved(
        &mut self,
        handler: impl Fn(SurfaceId, &SurfaceLayout, Bounds<Pixels>) + 'static,
    ) {
        self.layout_solved_handler = Some(Rc::new(handler));
    }

    /// Installs a custom factory for opening pop-out OS windows.
    ///
    /// Hosts can customize `WindowOptions`, wrap [`DockSurfaceView`] with global themes/keymaps,
    /// and wire `window.on_window_should_close`. If the factory returns `Err`, panels are
    /// automatically recovered back into the primary surface.
    pub fn set_pop_out_window_factory(
        &mut self,
        factory: impl Fn(
            SurfaceId,
            WindowOptions,
            Entity<Self>,
            &mut App,
        ) -> Result<AnyWindowHandle, String>
        + 'static,
    ) {
        self.pop_out_window_factory = Some(Rc::new(factory));
    }

    /// Installs an error observer invoked if opening a pop-out OS window fails.
    pub fn on_surface_open_error(
        &mut self,
        handler: impl Fn(SurfaceId, String, &mut App) + 'static,
    ) {
        self.surface_open_error_handler = Some(Rc::new(handler));
    }

    /// Replaces desktop cursor sampling in tests. Returning `None` exercises local drag fallback.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_desktop_drag_sampler(
        &mut self,
        sampler: impl FnMut() -> Option<DesktopDragInput> + 'static,
    ) {
        self.desktop_drag_sampler = Some(Box::new(sampler));
    }

    /// Returns the open tear-off preview's window and its requested visibility and click-through state.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn provisional_window_state(&self, cx: &App) -> Option<(AnyWindowHandle, bool, bool)> {
        self.windows.windows.values().find_map(|record| {
            let view = record.provisional.as_ref()?.upgrade()?;
            let (visible, passthrough) = view.read(cx).requested_state();
            Some((record.handle, visible, passthrough))
        })
    }

    /// Returns the most recent [`ViewportPlacement`] applied programmatically to a live window
    /// hosting `surface` (via `OpenSurface`, `UpdateSurfacePlacement`, or `MoveSurface`).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn last_applied_surface_placement(&self, surface: SurfaceId) -> Option<ViewportPlacement> {
        self.windows
            .get(surface)
            .and_then(|record| record.last_applied_placement)
    }

    /// Registers a concrete GPUI panel entity under `item`.
    pub fn register_panel<P: DockPanel>(
        &mut self,
        item: ItemId,
        panel: Entity<P>,
        cx: &mut Context<Self>,
    ) {
        self.panels.insert(item, DockPanelHandle::new(panel));
        cx.notify();
    }

    /// Registers a type-erased [`DockPanelHandle`] under `item`.
    pub fn register_panel_handle(
        &mut self,
        item: ItemId,
        handle: DockPanelHandle,
        cx: &mut Context<Self>,
    ) {
        self.panels.insert(item, handle);
        cx.notify();
    }

    /// Removes a panel registration.
    pub fn unregister_panel(&mut self, item: ItemId) -> Option<DockPanelHandle> {
        self.panels.remove(&item)
    }

    /// Looks up a registered panel handle by [`ItemId`].
    #[must_use]
    pub fn panel(&self, item: ItemId) -> Option<DockPanelHandle> {
        self.panels.get(&item).cloned()
    }

    /// Returns shared read-only access to the underlying `dockspace` controller.
    #[must_use]
    pub const fn dockspace(&self) -> &Dockspace {
        &self.dockspace
    }

    /// Returns mutable access to the underlying `dockspace` controller.
    ///
    /// Call [`Self::flush_effects`] afterwards if mutating topology directly.
    pub fn dockspace_mut(&mut self) -> &mut Dockspace {
        &mut self.dockspace
    }

    /// Returns the most recently solved [`SurfaceLayout`] for `surface`, if solved.
    #[must_use]
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        self.last_layouts.get(&surface)
    }

    /// Returns the latest window-local origin of the [`crate::DockspaceElement`] hosting `surface`.
    #[must_use]
    pub fn surface_origin(&self, surface: SurfaceId) -> Option<Point<Pixels>> {
        self.windows.get(surface).map(|r| r.element_bounds.origin)
    }

    /// Returns the currently registered GPUI [`AnyWindowHandle`] hosting `surface`, if open.
    #[must_use]
    pub fn surface_window_handle(&self, surface: SurfaceId) -> Option<AnyWindowHandle> {
        self.windows.get(surface).map(|r| r.handle)
    }

    /// Returns the last painted window-space bounds of `key` inside `tabs_node` on `surface`,
    /// when measured by the active [`DockChromeSkin`]'s [`crate::TabSlotRecorder`].
    #[must_use]
    pub fn measured_tab_bounds(
        &self,
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
    ) -> Option<Bounds<Pixels>> {
        let origin = self.surface_origin(surface).unwrap_or_default();
        self.measured_tab_bars
            .get(&surface)?
            .iter()
            .find(|bar| bar.node == tabs_node)?
            .tabs
            .iter()
            .find(|tab| tab.key == key)
            .map(|tab| logical_to_bounds(tab.visible_bounds, origin))
    }

    /// Returns structural occlusion rectangles in window coordinates for `surface` (contained
    /// floating frames, open/collapsed edge docks, active drag overlays, and operable splitters/junctions).
    ///
    /// Designed for host canvases (e.g. PDF/ink/selection overlays) that maintain per-frame
    /// pointer/render exclusion tables. Inside [`Self::on_layout_solved`] callbacks, call the pure
    /// [`compute_occlusion_bounds`] helper directly without re-borrowing [`DockWorkspace`].
    #[must_use]
    pub fn occlusion_bounds(&self, surface: SurfaceId) -> Vec<Bounds<Pixels>> {
        let Some(layout) = self.last_layouts.get(&surface) else {
            return Vec::new();
        };
        let origin = self.surface_origin(surface).unwrap_or_default();
        compute_occlusion_bounds(layout, origin)
    }

    /// Returns whether `key` can be closed by the user, unifying core [`ClosePolicy`] with
    /// [`DockPanel::closable`].
    #[must_use]
    pub fn can_close_tab_key(&self, key: TabKey, cx: &App) -> bool {
        self.can_close_scope(tab_close_scope(key), cx)
    }

    pub(crate) fn can_close_scope(&self, scope: CloseScope, cx: &App) -> bool {
        let policy = self.dockspace.policy();
        !policy.locked
            && self.close_scope_items(scope).into_iter().all(|item| {
                policy.effective_close(item) != ClosePolicy::Disabled
                    && self
                        .panels
                        .get(&item)
                        .is_none_or(|panel| panel.closable(cx))
            })
    }

    fn close_scope_items(&self, scope: CloseScope) -> Vec<ItemId> {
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

    pub(crate) fn can_drag_items(&self, items: &[ItemId]) -> bool {
        !items.is_empty()
            && items
                .iter()
                .all(|&item| self.dockspace.policy().can_drag_item(item))
    }

    pub(crate) fn can_float_items(&self, items: &[ItemId]) -> bool {
        !items.is_empty()
            && self.can_drag_items(items)
            && items
                .iter()
                .all(|&item| self.dockspace.policy().can_float_item(item))
    }

    /// Returns whether `tabs` can be zoomed, unifying core policy with the active panel's
    /// [`DockPanel::zoomable`] declaration.
    #[must_use]
    pub fn can_zoom_tabs(&self, tabs: &SolvedTabs, cx: &App) -> bool {
        if !tabs.can_zoom {
            return false;
        }
        tabs.selected
            .and_then(TabKey::item)
            .and_then(|id| self.panels.get(&id))
            .is_none_or(|h| h.zoomable(cx))
    }

    /// Returns whether any docking drag, resize, or armed tab/pane gesture is currently active.
    #[must_use]
    pub fn has_active_gesture(&self) -> bool {
        self.pending_drag.is_some() || self.dockspace.is_dragging() || self.dockspace.is_resizing()
    }

    /// Selects `key` inside `tabs_node`, updating the focused container and scrolling the tab into view.
    pub fn select_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.select_tab(tabs_node, key)?;
        self.note_tabs_focused(tabs_node, key);
        self.reveal_tab_in_scroll(tabs_node, key);
        self.sync_and_notify(cx);
        Ok(changed)
    }

    /// Activates `item`, selecting all ancestor tabs (including nested layout tabs) and emitting [`DockEffect::FocusItem`].
    pub fn activate_item(
        &mut self,
        item: ItemId,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.activate_item(item)?;
        if let Some(loc) = self.dockspace.item_location(item) {
            self.focused_nodes.insert(loc.surface, loc.node);
            self.reveal_tab_in_scroll(loc.node, TabKey::Item(item));
        }
        self.sync_and_notify(cx);
        Ok(changed)
    }

    fn note_tabs_focused(&mut self, tabs_node: NodeId, key: TabKey) {
        let surface = match key {
            TabKey::Item(item) => self.dockspace.item_location(item).map(|loc| loc.surface),
            TabKey::Layout(sub) => self
                .dockspace
                .items_in_node(sub)
                .first()
                .and_then(|&item| self.dockspace.item_location(item).map(|loc| loc.surface)),
        };
        if let Some(surface) = surface {
            self.focused_nodes.insert(surface, tabs_node);
        }
    }

    /// Returns whether live cross-window OS tear-off is supported on the current runtime platform.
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

    fn reveal_tab_in_scroll(&self, tabs_node: NodeId, key: TabKey) {
        let Some(handle) = self.tab_scroll_handles.get(&tabs_node) else {
            return;
        };
        if let Some((ix, visible_count)) = self
            .last_layouts
            .values()
            .flat_map(SurfaceLayout::all_tabs)
            .find(|tabs| tabs.node == tabs_node)
            .and_then(|tabs| {
                let mut count = 0usize;
                let mut found = None;
                for m in tabs.members.iter().filter(|m| m.visible) {
                    if m.key == key {
                        found = Some(count);
                    }
                    count += 1;
                }
                found.map(|i| (i, count))
            })
        {
            let measured = self
                .measured_tab_bars
                .values()
                .flat_map(|bars| bars.iter())
                .find(|bar| bar.node == tabs_node);
            let child_ix = if let Some(bar) = measured
                && bar.physically_rtl()
            {
                bar.rtl_leading_children
                    .saturating_add(visible_count.saturating_sub(1).saturating_sub(ix))
            } else {
                ix
            };
            handle.scroll_to_item(child_ix);
        }
    }

    /// Shows or hides `item` without destroying its docking slot (ideal for hot plugin toggle/revocation).
    pub fn set_item_visibility(
        &mut self,
        item: ItemId,
        visible: bool,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.set_item_visibility(item, visible)?;
        self.sync_and_notify(cx);
        Ok(changed)
    }

    /// Adds a new `item` as the main central tab root of an empty `surface`, returning its `Tabs` [`NodeId`].
    pub fn add_item_to_empty_surface(
        &mut self,
        item: ItemId,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<NodeId, DockError> {
        let node = self.dockspace.add_item_to_empty_surface(item, surface)?;
        self.sync_and_notify(cx);
        Ok(node)
    }

    /// Adds a new `item` relative to `target_node` along `zone` (or at optional `tab_index` when merging into tabs).
    pub fn add_item(
        &mut self,
        item: ItemId,
        target_node: NodeId,
        zone: DropZone,
        tab_index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace
            .add_item(item, target_node, zone, tab_index)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Removes `item` from the workspace topology immediately.
    pub fn remove_item(&mut self, item: ItemId, cx: &mut Context<Self>) -> Result<bool, DockError> {
        let removed = self.dockspace.remove_item(item)?;
        self.sync_and_notify(cx);
        Ok(removed)
    }

    /// Atomically swaps the positions of two disjoint subtrees `a` and `b` while preserving weights.
    pub fn swap_nodes(
        &mut self,
        a: NodeId,
        b: NodeId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.swap_nodes(a, b)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Moves `source` to the outer edge `side` of `target_root`.
    pub fn dock_source_at_root_edge(
        &mut self,
        source: DragSource,
        target_root: RootId,
        side: DockSide,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace
            .dock_source_at_root_edge(source, target_root, side)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Temporarily zooms `target` across `surface`.
    pub fn zoom(
        &mut self,
        surface: SurfaceId,
        target: ZoomTarget,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.zoom(surface, target)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Restores the unzoomed layout on `surface`.
    pub fn unzoom(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.unzoom(surface)?;
        self.sync_and_notify(cx);
        Ok(changed)
    }

    /// Replaces the docking layout and reconciles its windows.
    pub fn reset_layout(
        &mut self,
        layout: DockLayout,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.reset_layout(layout)?;
        self.pending_drag = None;
        self.active_gesture_surface = None;
        self.drag_pointer = None;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Moves a tab to a different index in its current container.
    pub fn reorder_tab(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.reorder_tab(tabs, key, index)?;
        self.sync_and_notify(cx);
        Ok(changed)
    }

    /// Toggles temporary zoom on `target` inside `surface`.
    pub fn toggle_zoom(
        &mut self,
        surface: SurfaceId,
        target: ZoomTarget,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let zoomed = self.dockspace.toggle_zoom(surface, target)?;
        self.sync_and_notify(cx);
        Ok(zoomed)
    }

    /// Replaces or installs an edge dock on `surface`.
    pub fn set_edge_dock(
        &mut self,
        surface: SurfaceId,
        spec: EdgeDockSpec,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.set_edge_dock(surface, spec)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Sets an edge dock's open state explicitly, returning whether it changed.
    pub fn set_edge_dock_open(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.set_edge_dock_open(surface, side, open)?;
        self.sync_and_notify(cx);
        Ok(changed)
    }

    /// Sets an edge dock's preferred open extent in logical pixels.
    pub fn set_edge_dock_size(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        extent: f64,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.set_edge_dock_size(surface, side, extent)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Toggles an edge dock open/closed on `surface`.
    pub fn toggle_edge_dock(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let open = self.dockspace.toggle_edge_dock(surface, side)?;
        self.sync_and_notify(cx);
        Ok(open)
    }

    /// Floats one tab into a contained floating window on `surface`.
    pub fn float_tab(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<FloatingId, DockError> {
        let title = self.title_for_tab_key(key, cx);
        let bounds = LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
        let id = self.dockspace.float_source(
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            surface,
            bounds,
            Some(title.to_string()),
        )?;
        self.sync_and_notify(cx);
        Ok(id)
    }

    fn preferred_pop_out_logical_rect(
        source_bounds: Option<LogicalRect>,
        min_sizing: Option<PaneSizing>,
        origin: (f64, f64),
        fallback: (f64, f64),
    ) -> LogicalRect {
        let min_w = min_sizing
            .map_or(360.0_f64, |s| {
                s.width()
                    .preferred()
                    .unwrap_or_else(|| s.width().minimum())
                    .max(360.0)
            })
            .min(960.0);
        let min_h = min_sizing
            .map_or(260.0_f64, |s| {
                s.height()
                    .preferred()
                    .unwrap_or_else(|| s.height().minimum())
                    .max(260.0)
            })
            .min(720.0);
        let (w, h) = source_bounds.map_or(fallback, |r| {
            (
                r.width().clamp(min_w, 960.0),
                r.height().clamp(min_h, 720.0),
            )
        });
        LogicalRect::new(origin.0, origin.1, w.max(min_w), h.max(min_h))
            .unwrap_or_else(|_| LogicalRect::new(140.0, 120.0, 560.0, 420.0).expect("valid bounds"))
    }

    /// Pops one tab out into a new OS window (emits [`DockEffect::OpenSurface`]).
    pub fn pop_out_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<SurfaceId, DockError> {
        let title = self.title_for_tab_key(key, cx);
        let min_sizing = key
            .item()
            .and_then(|id| self.panels.get(&id))
            .map(|h| h.sizing(cx));
        let logical =
            Self::preferred_pop_out_logical_rect(None, min_sizing, (140.0, 120.0), (560.0, 420.0));
        let preferred = programmatic_pop_out_placement(logical, window, cx);
        let surface = self.dockspace.pop_out_with_placement(
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            preferred,
            Some(title.to_string()),
        )?;
        self.sync_and_notify(cx);
        Ok(surface)
    }

    /// Pops a contained floating window out into a dedicated OS window.
    pub fn pop_out_floating(
        &mut self,
        floating: FloatingId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<SurfaceId, DockError> {
        let title = self.title_for_floating(floating, cx);
        let source_bounds = self
            .last_layouts
            .values()
            .flat_map(|l| l.contained.iter())
            .find(|f| f.id == floating)
            .map(|f| f.outer_bounds);
        let logical = Self::preferred_pop_out_logical_rect(
            source_bounds,
            None,
            (160.0, 140.0),
            (580.0, 440.0),
        );
        let preferred = programmatic_pop_out_placement(logical, window, cx);
        let surface = self.dockspace.pop_out_with_placement(
            DragSource::Floating(floating),
            preferred,
            Some(title.to_string()),
        )?;
        self.sync_and_notify(cx);
        Ok(surface)
    }

    /// Docks a pop-out surface back into `target_node` and closes the pop-out OS window.
    pub fn dock_surface_back(
        &mut self,
        surface: SurfaceId,
        target_node: NodeId,
        zone: DropZone,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.dock_back(surface, target_node, zone)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Docks a pop-out surface back into the primary surface (central anchor or main layout)
    /// and closes the pop-out OS window.
    pub fn dock_surface_back_to_primary(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.dock_back_to_primary(surface)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Docks a contained floating window back into `surface`'s main layout.
    pub fn dock_floating_back(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.dock_floating_back(surface, floating, None)?;
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Requests closing every visible closable tab in `tabs_node` except `keep`.
    pub fn close_other_tabs(
        &mut self,
        tabs_node: NodeId,
        keep: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let others: Vec<TabKey> = self
            .last_layouts
            .values()
            .flat_map(SurfaceLayout::all_tabs)
            .find(|tabs| tabs.node == tabs_node)
            .map(|tabs| {
                tabs.members
                    .iter()
                    .filter(|m| m.visible && m.key != keep)
                    .map(|m| m.key)
                    .collect()
            })
            .unwrap_or_default();
        for key in others {
            if self.can_close_scope(tab_close_scope(key), cx) {
                let _ = self.request_close(tab_close_scope(key), window, cx);
            }
        }
    }

    /// Requests closing a tab key (`Item` or nested `Layout` tab), running approval hooks if needed.
    ///
    /// Honors both core [`ClosePolicy`] and [`DockPanel::closable`].
    pub fn request_close_tab_key(
        &mut self,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.request_close(tab_close_scope(key), window, cx);
    }

    /// Requests closing an entire docking root (e.g. a contained floating frame).
    pub fn request_close_root(
        &mut self,
        root: RootId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.request_close(CloseScope::Root(root), window, cx);
    }

    /// Requests closing an entire pop-out surface (invoked from `on_window_should_close`).
    ///
    /// Returns `true` for immediate close and `false` when vetoed or awaiting approval.
    pub fn request_close_surface(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.request_close(CloseScope::Surface(surface), window, cx) {
            Ok(CloseOutcome::Closed { .. }) => true,
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => false,
        }
    }

    /// Requests closing `scope`, scheduling per-panel `on_close_request` hooks and optional
    /// app-level close handlers outside the [`DockWorkspace`] borrow via `window.defer`.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        if !self.can_close_scope(scope, cx) {
            return Ok(CloseOutcome::Vetoed);
        }
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(plan) = outcome {
            let pending_handles: Vec<(CloseApprovalItem, Option<DockPanelHandle>)> = plan
                .pending_items
                .iter()
                .map(|approval| (*approval, self.panels.get(&approval.item).cloned()))
                .collect();
            let close_plan_handler = self.close_plan_handler.clone();
            let weak_ws = cx.weak_entity();
            let plan_for_defer = plan.clone();

            self.sync_and_notify(cx);

            // Run panel confirmation hooks & app close handler strictly outside `DockWorkspace`
            // and panel borrows so handlers can safely call `workspace.update(...)` synchronously!
            window.defer(cx, move |window, cx| {
                let mut still_pending = Vec::new();
                for (approval, opt_handle) in pending_handles {
                    if let Some(handle) = opt_handle {
                        if let Some(decision) = handle.on_close_request(approval.token, window, cx)
                        {
                            let Some(ws) = weak_ws.upgrade() else {
                                return;
                            };
                            let res = ws.update(cx, |ws, cx| {
                                ws.resolve_close(approval.token, decision, cx)
                            });
                            if matches!(
                                res,
                                CloseResolution::Completed { .. }
                                    | CloseResolution::Cancelled { .. }
                            ) {
                                return;
                            }
                        } else {
                            still_pending.push(approval);
                        }
                    } else {
                        still_pending.push(approval);
                    }
                }
                if !still_pending.is_empty()
                    && let Some(handler) = close_plan_handler
                {
                    let remaining_plan = ClosePlan {
                        request_id: plan_for_defer.request_id,
                        scope: plan_for_defer.scope,
                        pending_items: still_pending,
                    };
                    handler(remaining_plan, window, cx);
                }
            });

            return Ok(CloseOutcome::Pending(plan));
        }
        self.sync_and_notify(cx);
        Ok(outcome)
    }

    /// Resolves a pending [`CloseToken`] (e.g. from an async confirmation `Dialog`).
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        let res = self.dockspace.resolve_close(token, decision);
        self.sync_and_notify(cx);
        res
    }

    /// Updates an external data drag (e.g., dragging a file from a sidebar tree) over `surface`.
    pub fn update_external_drag(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        tab_slot: Option<TabDropSlot>,
        cx: &mut Context<Self>,
    ) -> Result<ExternalDragPreview, DockError> {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        let preview = self.dockspace.update_external_drag(
            surface,
            local,
            bounds,
            self.direction,
            tab_slot,
            &metrics,
            self.now(cx),
        )?;
        self.sync_and_notify(cx);
        Ok(preview)
    }

    /// Commits or clears an active external data drag, invoking [`Self::on_external_drop`] outside
    /// any [`DockWorkspace`] entity borrow if a target was active.
    pub fn finish_external_drag(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDropTarget> {
        let target = self.dockspace.clear_external_drag();
        if commit
            && let Some(t) = target
            && let Some(handler) = self.external_drop_handler.clone()
        {
            window.defer(cx, move |window, cx| {
                handler(t, window, cx);
            });
        }
        self.sync_and_notify(cx);
        target
    }

    /// Captures a durable [`DockDocument`] using external item keys (`feature = "serde"`).
    #[cfg(feature = "serde")]
    pub fn save_document(
        &self,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<DockDocument, DockError> {
        self.dockspace.save_document(keys, app_version)
    }

    /// Restores a [`DockDocument`] (`feature = "serde"`).
    #[cfg(feature = "serde")]
    pub fn load_document(
        &mut self,
        doc: DockDocument,
        keys: &mut ItemKeyMap,
        is_known: impl FnMut(&ExternalKey) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<RestoreReport, DockError> {
        let report = self.dockspace.load_document(doc, keys, is_known)?;
        self.sync_and_notify(cx);
        Ok(report)
    }

    /// Restores a [`DockDocument`] using an explicit [`UnknownKeyPolicy`] (`feature = "serde"`),
    /// for example [`UnknownKeyPolicy::HidePlaceholder`] so disabled/uninstalled plugin panels
    /// automatically hide without exposing unregistered placeholders.
    #[cfg(feature = "serde")]
    pub fn load_document_with_policy(
        &mut self,
        doc: DockDocument,
        keys: &mut ItemKeyMap,
        unknown_policy: UnknownKeyPolicy,
        is_known: impl FnMut(&ExternalKey) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<RestoreReport, DockError> {
        let report =
            self.dockspace
                .load_document_with_policy(doc, keys, unknown_policy, is_known)?;
        self.sync_and_notify(cx);
        Ok(report)
    }

    /// Flushes any pending [`DockEvent`]s and [`DockEffect`]s and notifies views.
    pub fn flush_effects(&mut self, cx: &mut Context<Self>) {
        self.sync_and_notify(cx);
    }

    // -------------------------------------------------------------------------
    // Public gesture initiation & cancellation APIs (for custom skins & headers)
    // -------------------------------------------------------------------------

    /// Arms a tab drag gesture from `start_pos`; once the pointer moves past the drag threshold,
    /// `dockspace` begins dragging `DragSource::Tab { tabs: tabs_node, key }`.
    #[allow(clippy::too_many_arguments)]
    pub fn arm_tab_drag(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
        start_pos: Point<Pixels>,
        title: SharedString,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.arm_drag(
            surface,
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            start_pos,
            title,
        );
    }

    /// Arms a drag of the entire tab group from `start_pos`.
    pub fn arm_tabs_group_drag(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.arm_drag(surface, DragSource::Tabs(tabs_node), start_pos, title);
    }

    /// Arms a bare-pane drag gesture from `start_pos` so custom pane headers can start drags.
    pub fn arm_pane_drag(
        &mut self,
        surface: SurfaceId,
        pane_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.arm_drag(surface, DragSource::Pane(pane_node), start_pos, title);
    }

    fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        start_pos: Point<Pixels>,
        title: SharedString,
    ) {
        let items = match source {
            DragSource::Tab { key, .. } => self.close_scope_items(tab_close_scope(key)),
            DragSource::Tabs(node) | DragSource::Pane(node) => self.dockspace.items_in_node(node),
            DragSource::Root(_) | DragSource::Floating(_) => return,
        };
        if !self.can_drag_items(&items) {
            return;
        }
        self.pending_drag = Some(PendingDrag {
            surface,
            source,
            start_pos,
            title,
        });
        invalidate_monitor_cache();
        self.active_gesture_surface = Some(surface);
        self.last_pointer_state = Some((surface, start_pos, true));
    }

    /// Starts resizing a split or grid divider at `window_pos`.
    pub fn begin_splitter_drag(
        &mut self,
        surface: SurfaceId,
        splitter: SplitterId,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let axis = self
            .last_layouts
            .get(&surface)
            .and_then(|l| l.all_splitters().find(|s| s.id == splitter))
            .map(|s| s.axis);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        if self
            .dockspace
            .begin_splitter_resize(surface, splitter, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = axis.map(|a| match a {
                Axis::Horizontal => CursorStyle::ResizeLeftRight,
                Axis::Vertical => CursorStyle::ResizeUpDown,
            });
        }
        self.sync_and_notify(cx);
    }

    /// Starts moving a contained floating frame (or docking it immediately when `modifiers.alt` is held).
    pub fn begin_floating_move_or_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let _ = self.dockspace.bring_floating_to_front(surface, floating);
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        if modifiers.alt {
            let (grab_offset, size) =
                self.drag_geometry_for_source(surface, DragSource::Floating(floating), local);
            self.active_drag_title = self.title_for_floating(floating, cx);
            if self
                .dockspace
                .begin_drag(
                    DragSource::Floating(floating),
                    surface,
                    grab_offset,
                    Some(size),
                )
                .is_ok()
            {
                self.active_gesture_surface = Some(surface);
                self.active_floating_move = None;
                self.active_resize_cursor = None;
            }
        } else if self
            .dockspace
            .begin_floating_move(surface, floating, local)
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            self.active_floating_move = Some((surface, floating));
            self.active_resize_cursor = Some(CursorStyle::ClosedHand);
            self.last_pointer_state = Some((surface, window_pos, true));
        }
        self.sync_and_notify(cx);
    }

    /// Cancels any active drag, resize, or armed tab/pane gesture cleanly.
    ///
    /// Returns `true` if any active gesture was cancelled.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) -> bool {
        let mut cancelled = self.pending_drag.take().is_some();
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
            self.active_drag_title = SharedString::default();
            self.sync_and_notify(cx);
        }
        cancelled
    }

    // -------------------------------------------------------------------------
    // Internal coordination used by `DockspaceElement` and `DockSurfaceView`
    // -------------------------------------------------------------------------

    fn now(&self, cx: &App) -> Duration {
        cx.background_executor()
            .now()
            .saturating_duration_since(self.epoch)
    }

    pub(crate) fn overlay_drag(
        &self,
        surface: SurfaceId,
        cx: &App,
    ) -> (
        Option<DragSource>,
        SharedString,
        Option<Point<Pixels>>,
        DragModifiers,
    ) {
        let pointer = self
            .drag_pointer
            .and_then(|(target, point)| (target == surface).then_some(point));
        let source = self.dockspace.active_drag_source();
        let title = if self.active_drag_title.is_empty() {
            match source {
                Some(DragSource::Tab {
                    key: TabKey::Item(item_id),
                    ..
                }) => self
                    .panels
                    .get(&item_id)
                    .map_or_else(SharedString::default, |p| p.title_text(cx)),
                Some(DragSource::Floating(fl_id)) => self.title_for_floating(fl_id, cx),
                _ => SharedString::default(),
            }
        } else {
            self.active_drag_title.clone()
        };
        (source, title, pointer, self.active_drag_modifiers)
    }

    pub(crate) fn active_gesture_cursor(&self) -> Option<CursorStyle> {
        if self.dockspace.is_dragging() {
            Some(CursorStyle::ClosedHand)
        } else if self.dockspace.is_resizing() {
            self.active_resize_cursor
        } else {
            None
        }
    }

    pub(crate) fn focused_node(&self, surface: SurfaceId) -> Option<NodeId> {
        self.focused_nodes.get(&surface).copied()
    }

    pub(crate) const fn hovered_tab(&self) -> Option<(NodeId, TabKey)> {
        self.hovered_tab
    }

    pub(crate) fn set_hovered_tab(
        &mut self,
        node: NodeId,
        key: TabKey,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let target = Some((node, key));
        if hovered {
            if self.hovered_tab != target {
                self.hovered_tab = target;
                cx.notify();
            }
        } else if self.hovered_tab == target {
            self.hovered_tab = None;
            cx.notify();
        }
    }

    pub(crate) fn tab_scroll_handle(&mut self, node: NodeId) -> ScrollHandle {
        self.tab_scroll_handles.entry(node).or_default().clone()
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

    pub(crate) fn gesture_belongs_to(&self, surface: SurfaceId) -> bool {
        self.active_gesture_surface
            .is_none_or(|owner| owner == surface)
    }

    pub(crate) fn hovered_splitter(&self) -> Option<SplitterId> {
        self.hovered_splitter
    }

    pub(crate) fn hovered_junction(&self) -> Option<JunctionId> {
        self.hovered_junction.clone()
    }

    pub(crate) fn hovered_edge_dock(&self, surface: SurfaceId) -> Option<DockSide> {
        self.hovered_edge_dock
            .and_then(|(s, side)| (s == surface).then_some(side))
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.dockspace.is_resizing()
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.dockspace.is_dragging()
    }

    pub(crate) fn record_surface_hitboxes(
        &mut self,
        surface: SurfaceId,
        drop_hitbox: Hitbox,
        bars: Vec<MeasuredTabBar>,
    ) {
        if let Some(record) = self.windows.windows.get_mut(&surface) {
            record.drop_hitbox = Some(drop_hitbox);
        }
        self.measured_tab_bars.insert(surface, bars);
    }

    pub(crate) fn handle_window_deactivated(&mut self, surface: SurfaceId, cx: &mut Context<Self>) {
        let owns_gesture = self.active_gesture_surface == Some(surface)
            || self
                .pending_drag
                .as_ref()
                .is_some_and(|p| p.surface == surface);
        if owns_gesture && self.has_active_gesture() {
            let _ = self.cancel_active_gestures(cx);
        }
    }

    /// Closes all open pop-out and provisional OS windows owned by this workspace (for example
    /// from a main-window `on_window_should_close` hook in single-main-window desktop apps).
    ///
    /// Durable pop-out surfaces remain alive when only the main window closes unless the host
    /// explicitly invokes this method.
    pub fn close_all_pop_out_windows(&mut self, cx: &mut Context<Self>) {
        let _ = self.cancel_active_gestures(cx);
        let primary = self.dockspace.primary_surface();
        self.pending_surface_opens.retain(|&s, _| s == primary);
        let handles = self.windows.drain_non_primary_handles(primary);
        self.last_layouts.retain(|&s, _| s == primary);
        self.surface_geometries.retain(|&s, _| s == primary);
        self.measured_tab_bars.retain(|&s, _| s == primary);
        if !handles.is_empty() {
            cx.defer(move |cx| {
                for handle in handles {
                    let _ = handle.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                }
            });
        }
    }

    fn handle_window_closed(&mut self, window_id: WindowId, cx: &mut Context<Self>) {
        let removed_surfaces = self.windows.remove_by_window_id(window_id);
        let primary = self.dockspace.primary_surface();
        let primary_open = self.windows.get(primary).is_some();
        let mut cancel_needed = false;
        let mut recovered_orphan = false;
        for surface in removed_surfaces {
            self.last_layouts.remove(&surface);
            self.surface_geometries.remove(&surface);
            self.measured_tab_bars.remove(&surface);
            if self.active_gesture_surface == Some(surface)
                || self
                    .pending_drag
                    .as_ref()
                    .is_some_and(|p| p.surface == surface)
            {
                cancel_needed = true;
            }
            if surface != primary
                && primary_open
                && self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut)
            {
                // The OS pop-out window disappeared without `dockspace` closing the surface
                // (e.g., WM force-close or custom `PopOutWindowFactory` omitting `on_window_should_close`).
                // Recover its panels back to the open primary surface so no items are ever orphaned.
                if self.dockspace.recover_surface_to_primary(surface).is_ok() {
                    recovered_orphan = true;
                }
            }
        }
        if cancel_needed {
            let _ = self.cancel_active_gestures(cx);
        }
        if recovered_orphan {
            self.sync_and_notify(cx);
        }
    }

    pub(crate) fn solve_for_prepaint(
        &mut self,
        surface: SurfaceId,
        element_bounds: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Result<SurfaceLayout, DockError> {
        self.windows
            .register_from_window(surface, window, element_bounds);
        let current_geom = (element_bounds, window.scale_factor());
        if let Some(prev_geom) = self.surface_geometries.insert(surface, current_geom)
            && prev_geom != current_geom
            && self.dockspace.is_resizing()
            && self.active_floating_move.is_none()
            && self.gesture_belongs_to(surface)
        {
            // Cancel stale splitter/junction/edge-dock resize whose allocation froze against an old
            // surface geometry or DPI scale factor (e.g. window resized or dragged across monitors).
            let _ = self.dockspace.cancel_resize();
            self.active_gesture_surface = None;
            self.active_resize_cursor = None;
        }

        let logical_bounds = LogicalRect::new(
            0.0,
            0.0,
            f64::from(element_bounds.size.width).max(0.0),
            f64::from(element_bounds.size.height).max(0.0),
        )
        .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 1.0, 1.0).expect("valid"));

        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };

        #[cfg(feature = "motion")]
        let solved = self.dockspace.solve_frame(
            surface,
            logical_bounds,
            self.direction,
            &metrics,
            Some(MotionFrame {
                now: self.now(cx),
                settings: self.motion_settings,
                preference: self.effective_motion_preference(cx),
            }),
        )?;
        #[cfg(not(feature = "motion"))]
        let solved =
            self.dockspace
                .solve_frame(surface, logical_bounds, self.direction, &metrics)?;

        self.last_layouts.insert(surface, solved.clone());
        // Sync focused container from live GPUI focus handles when any panel inside this surface holds focus.
        for pane in solved.all_panes() {
            if let Some(panel) = self.panels.get(&pane.item)
                && let Some(fh) = panel.focus_handle(cx)
                && fh.contains_focused(window, cx)
            {
                self.focused_nodes
                    .insert(surface, pane.tabs_node.unwrap_or(pane.node));
                break;
            }
        }
        // Keep scroll handle map pruned to live tab containers across surfaces.
        if self.tab_scroll_handles.len() > 64 {
            let live_tabs: std::collections::BTreeSet<NodeId> = self
                .last_layouts
                .values()
                .flat_map(SurfaceLayout::all_tabs)
                .map(|t| t.node)
                .collect();
            self.tab_scroll_handles
                .retain(|node, _| live_tabs.contains(node));
        }
        if let Some(handler) = &self.layout_solved_handler {
            handler(surface, &solved, element_bounds);
        }
        Ok(solved)
    }

    pub(crate) fn equalize_splitter(
        &mut self,
        surface: SurfaceId,
        splitter: SplitterId,
        cx: &mut Context<Self>,
    ) {
        let (bounds, _) = self.surface_logical_bounds(surface);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        let _ = self.dockspace.adjust_splitter(
            surface,
            splitter,
            SplitterAdjustment::Equalize { all: false },
            bounds,
            self.direction,
            &metrics,
        );
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_junction_drag(
        &mut self,
        surface: SurfaceId,
        junction: JunctionId,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        if self
            .dockspace
            .begin_junction_resize(surface, junction, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(CursorStyle::Crosshair);
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_edge_dock_drag(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        if self
            .dockspace
            .begin_edge_dock_resize(surface, side, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(match side.physical(self.direction) {
                DockSide::Left | DockSide::Right => CursorStyle::ResizeLeftRight,
                DockSide::Top | DockSide::Bottom => CursorStyle::ResizeUpDown,
            });
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_floating_resize_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        edge: ResizeEdge,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        if self
            .dockspace
            .begin_floating_resize(surface, floating, edge, local)
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(match edge {
                ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            });
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn bring_floating_to_front(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        cx: &mut Context<Self>,
    ) {
        if self
            .dockspace
            .bring_floating_to_front(surface, floating)
            .unwrap_or(false)
        {
            self.sync_and_notify(cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_pointer_move(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        hovered_splitter: Option<SplitterId>,
        hovered_junction: Option<JunctionId>,
        hovered_edge: Option<DockSide>,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_state = Some((surface, window_pos, surface_unoccluded));

        // 1. Active resize gesture (with mid-drag Alt transition for floating moves!).
        if self.dockspace.is_resizing() {
            if modifiers.alt
                && let Some((fl_surface, floating)) = self.active_floating_move
                && fl_surface == surface
            {
                self.transition_floating_move_to_dock_drag(
                    surface,
                    floating,
                    window_pos,
                    modifiers,
                    surface_unoccluded,
                    window,
                    cx,
                );
                return;
            }
            let (_, origin) = self.surface_logical_bounds(surface);
            let local = point_to_logical(window_pos, origin);
            let metrics = WorkspaceMetrics {
                panels: &self.panels,
                skin: &self.skin,
                cx,
            };
            if self
                .dockspace
                .update_resize(local, &metrics)
                .unwrap_or(false)
            {
                self.sync_and_notify(cx);
            }
            return;
        }

        // 2. Promote armed tab/pane press into active docking drag once past threshold.
        if let Some(pending) = &self.pending_drag {
            let dx = f32::from(window_pos.x - pending.start_pos.x);
            let dy = f32::from(window_pos.y - pending.start_pos.y);
            if dx.hypot(dy) >= DRAG_THRESHOLD_PX {
                let pending = self.pending_drag.take().expect("pending");
                let (_, origin) = self.surface_logical_bounds(pending.surface);
                let start_local = point_to_logical(pending.start_pos, origin);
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
                }
            }
        }

        // 3. Active docking drag.
        if self.dockspace.is_dragging() {
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            self.sync_and_notify(cx);
            return;
        }

        // 4. Idle hover feedback (repaint only on state transition).
        let next_edge = hovered_edge.map(|side| (surface, side));
        if self.hovered_splitter != hovered_splitter
            || self.hovered_junction != hovered_junction
            || self.hovered_edge_dock != next_edge
        {
            self.hovered_splitter = hovered_splitter;
            self.hovered_junction = hovered_junction;
            self.hovered_edge_dock = next_edge;
            cx.notify();
        }
    }

    pub(crate) fn handle_modifiers_changed(
        &mut self,
        surface: SurfaceId,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.gesture_belongs_to(surface) {
            return;
        }
        let Some((last_surface, window_pos, surface_unoccluded)) = self.last_pointer_state else {
            return;
        };
        if last_surface != surface {
            return;
        }
        if modifiers.alt
            && self.dockspace.is_resizing()
            && let Some((fl_surface, floating)) = self.active_floating_move
            && fl_surface == surface
        {
            self.transition_floating_move_to_dock_drag(
                surface,
                floating,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            return;
        }
        if self.dockspace.is_dragging() {
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            self.sync_and_notify(cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_floating_move_to_dock_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dockspace.policy().allow_docking {
            return;
        }
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let (grab_offset, size) =
            self.drag_geometry_for_source(surface, DragSource::Floating(floating), local);
        // Commit current moved floating position first, then enter docking drag seamlessly.
        let _ = self.dockspace.commit_resize();
        self.active_floating_move = None;
        self.active_resize_cursor = None;
        self.active_drag_title = self.title_for_floating(floating, cx);
        if self
            .dockspace
            .begin_drag(
                DragSource::Floating(floating),
                surface,
                grab_offset,
                Some(size),
            )
            .is_ok()
        {
            self.active_gesture_surface = Some(surface);
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn handle_pointer_up(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_drag = None;
        if self.dockspace.is_resizing() {
            let (_, origin) = self.surface_logical_bounds(surface);
            let local = point_to_logical(window_pos, origin);
            let metrics = WorkspaceMetrics {
                panels: &self.panels,
                skin: &self.skin,
                cx,
            };
            let _ = self.dockspace.update_resize(local, &metrics);
            let _ = self.dockspace.commit_resize();
            self.active_gesture_surface = None;
            self.active_floating_move = None;
            self.active_resize_cursor = None;
            self.sync_and_notify(cx);
            return;
        }
        if self.dockspace.is_dragging() {
            let updated = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            if updated.is_ok() {
                let _ = self.dockspace.commit_drag();
            } else {
                self.dockspace.cancel_drag();
            }
            self.drag_pointer = None;
            self.active_drag_modifiers = DragModifiers::default();
            invalidate_monitor_cache();
            self.sync_and_notify(cx);
            self.active_drag_title = SharedString::default();
        }
        self.active_gesture_surface = None;
        self.active_floating_move = None;
        self.active_resize_cursor = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_drag_update(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<DragStatus, DockError> {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let mut desktop = self.sample_desktop(window, cx);
        let desktop_target = desktop.as_ref().and_then(|d| {
            (!d.over_foreign_window)
                .then_some(d.hovered_surface.zip(d.hovered_local_pos))
                .flatten()
        });
        let desktop_occluded = desktop_target
            .is_some_and(|(target, pos)| !self.surface_is_unoccluded(target, pos, window, cx));
        let local_target = (!desktop_occluded && surface_unoccluded && desktop.is_none())
            .then_some((surface, local));
        let target = if desktop_occluded {
            // A modal covers this host window. Clear the target and hide any preview.
            desktop = None;
            None
        } else {
            desktop_target.or(local_target)
        };
        let drag_modifiers = DragModifiers {
            suppress_docking: if self.docking_with_shift {
                !modifiers.shift
            } else {
                modifiers.shift
            },
            preserve_group_as_layout_tab: modifiers.alt,
        };
        self.active_drag_modifiers = drag_modifiers;
        self.drag_pointer =
            target.map(|(surface, pos)| (surface, point(px(pos.x() as f32), px(pos.y() as f32))));
        let tab_slot = target.and_then(|(s, pos)| {
            let slot = self.tab_slot_at(s, pos);
            if let Some(slot) = slot {
                self.auto_scroll_tab_bar_at(s, slot.tabs_node, pos);
            }
            slot
        });
        let update = DragUpdate {
            surface: local_target.map(|(surface, _)| surface),
            local_pos: local_target.map(|(_, point)| point),
            surface_bounds: local_target.map(|_| bounds),
            direction: self.direction,
            tab_slot,
            modifiers: drag_modifiers,
            now: self.now(cx),
            desktop,
        };
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
        };
        self.dockspace.update_drag(&update, &metrics)
    }

    fn auto_scroll_tab_bar_at(&self, surface: SurfaceId, node: NodeId, local: LogicalPoint) {
        let Some(handle) = self.tab_scroll_handles.get(&node) else {
            return;
        };
        let max_scroll = handle.max_offset().x;
        if max_scroll <= px(0.5) {
            return;
        }
        let Some(bar) = self
            .measured_tab_bars
            .get(&surface)
            .and_then(|bars| bars.iter().find(|b| b.node == node))
        else {
            return;
        };
        let (min_x, max_x) = bar.tab_viewport_x_range();
        let edge_zone = 28.0_f64.min((max_x - min_x) * 0.25);
        if edge_zone <= 2.0 {
            return;
        }
        let cur = handle.offset();
        let step = px(16.0);
        if local.x() < min_x + edge_zone {
            let next_x = (cur.x + step).min(px(0.0));
            if next_x != cur.x {
                handle.set_offset(point(next_x, cur.y));
            }
        } else if local.x() > max_x - edge_zone {
            let next_x = (cur.x - step).max(-max_scroll);
            if next_x != cur.x {
                handle.set_offset(point(next_x, cur.y));
            }
        }
    }

    #[cfg_attr(
        not(any(test, feature = "test-support", feature = "native-multiview")),
        allow(clippy::unused_self)
    )]
    fn sample_desktop(&mut self, window: &Window, cx: &mut App) -> Option<DesktopDragInput> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            return sampler();
        }
        #[cfg(feature = "native-multiview")]
        {
            sample_desktop_drag(&self.windows.snapshot_for_drag(), window, cx)
        }
        #[cfg(not(feature = "native-multiview"))]
        {
            let _ = (window, cx);
            None
        }
    }

    fn surface_is_unoccluded(
        &self,
        surface: SurfaceId,
        local: LogicalPoint,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        let Some(record) = self.windows.get(surface) else {
            return false;
        };
        let Some(hitbox) = &record.drop_hitbox else {
            return false;
        };
        let origin = record.element_bounds.origin;
        let pos = point(
            origin.x + px(local.x() as f32),
            origin.y + px(local.y() as f32),
        );
        if record.window_id == window.window_handle().window_id() {
            hitbox.is_hovered_at(pos, window)
        } else {
            record
                .handle
                .update(cx, |_, window, _| hitbox.is_hovered_at(pos, window))
                .unwrap_or(false)
        }
    }

    fn tab_slot_at(&self, surface: SurfaceId, local: LogicalPoint) -> Option<TabDropSlot> {
        let floating = self
            .last_layouts
            .get(&surface)?
            .contained
            .iter()
            .rev()
            .find(|frame| frame.clip_bounds.contains(local))
            .map(|frame| frame.id);
        resolve_tab_slot_in_bars(
            surface,
            local,
            floating,
            self.measured_tab_bars.get(&surface)?,
        )
    }

    fn schedule_hover_timer(&mut self, cx: &Context<Self>) {
        let deadline = self.dockspace.next_timer_deadline();
        if self.hover_timer.as_ref().map(|(deadline, _)| *deadline) == deadline {
            return;
        }
        self.hover_timer = deadline.map(|deadline| {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            let task = cx.spawn(async move |ws, cx| {
                timer.await;
                let _ = ws.update(cx, |ws, cx| {
                    ws.hover_timer = None;
                    if ws.dockspace.poll_timers(ws.now(cx)) {
                        ws.sync_and_notify(cx);
                    } else {
                        ws.schedule_hover_timer(cx);
                    }
                });
            });
            (deadline, task)
        });
    }

    fn surface_logical_bounds(&self, surface: SurfaceId) -> (LogicalRect, Point<Pixels>) {
        if let Some(rec) = self.windows.get(surface) {
            let bounds = LogicalRect::new(
                0.0,
                0.0,
                f64::from(rec.element_bounds.size.width).max(1.0),
                f64::from(rec.element_bounds.size.height).max(1.0),
            )
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));
            (bounds, rec.element_bounds.origin)
        } else {
            (
                LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"),
                Point::default(),
            )
        }
    }

    fn title_for_tab_key(&self, key: TabKey, cx: &App) -> SharedString {
        match key {
            TabKey::Item(id) => self.panels.get(&id).map_or_else(
                || SharedString::from(format!("Panel {}", id.get())),
                |h| h.title_text(cx),
            ),
            TabKey::Layout(node) => SharedString::from(format!("Group {}", node.get())),
        }
    }

    fn title_for_floating(&self, floating: FloatingId, cx: &App) -> SharedString {
        for layout in self.last_layouts.values() {
            if let Some(fl) = layout.contained.iter().find(|f| f.id == floating) {
                if let Some(title) = fl.title.as_deref().filter(|t| !t.is_empty()) {
                    return SharedString::from(title.to_owned());
                }
                if let Some(pane) = fl.tree.panes.first()
                    && let Some(panel) = self.panels.get(&pane.item)
                {
                    return panel.title_text(cx);
                }
            }
        }
        SharedString::from(format!("Floating #{}", floating.get()))
    }

    fn recover_failed_pop_out(&mut self, failed_surface: SurfaceId, cx: &mut Context<Self>) {
        if self
            .dockspace
            .recover_surface_to_primary(failed_surface)
            .is_err()
        {
            return;
        }
        self.last_layouts.remove(&failed_surface);
        self.surface_geometries.remove(&failed_surface);
        self.measured_tab_bars.remove(&failed_surface);
        self.sync_and_notify(cx);
    }

    /// Drains `dockspace` events + effects, emits `DockEvent`s, schedules deferred OS window effects,
    /// and notifies mounted surface views (avoiding redundant full-window refreshes on single-window drags).
    fn sync_and_notify(&mut self, cx: &mut Context<Self>) {
        self.schedule_hover_timer(cx);
        for event in self.dockspace.drain_events() {
            cx.emit(event);
        }
        let effects = self.dockspace.drain_effects();
        if !effects.is_empty() {
            let weak: WeakEntity<Self> = cx.weak_entity();
            let drag_title = self.active_drag_title.clone();
            let drag_source = self.dockspace.active_drag_source();
            let panel = drag_source.and_then(|source| match source {
                DragSource::Tab {
                    key: TabKey::Item(item),
                    ..
                } => self.panel(item),
                DragSource::Pane(node) | DragSource::Tabs(node) => {
                    let items = self.dockspace.items_in_node(node);
                    (items.len() == 1)
                        .then(|| items[0])
                        .and_then(|item| self.panel(item))
                }
                _ => None,
            });
            cx.defer(move |cx| {
                execute_deferred_effects(
                    &weak,
                    effects,
                    &drag_title,
                    drag_source,
                    panel.as_ref(),
                    cx,
                );
            });
        }
        cx.notify();

        // Only fan out explicit `window.refresh()` across sibling windows when multiple windows are open;
        // single-window updates are already driven directly by `cx.notify()` on `DockSurfaceView`.
        if self.windows.len() > 1 {
            let handles_weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(ws) = handles_weak.upgrade() {
                    let handles = ws.read(cx).windows.all_window_handles();
                    for handle in handles {
                        let _ = handle.update(cx, |_, window, _| {
                            window.refresh();
                        });
                    }
                }
            });
        }
    }
}

pub(crate) const fn tab_close_scope(key: TabKey) -> CloseScope {
    match key {
        TabKey::Item(item) => CloseScope::Item(item),
        TabKey::Layout(node) => CloseScope::Node(node),
    }
}

fn execute_deferred_effects(
    weak_ws: &WeakEntity<DockWorkspace>,
    effects: Vec<DockEffect>,
    drag_title: &SharedString,
    drag_source: Option<DragSource>,
    drag_panel: Option<&DockPanelHandle>,
    cx: &mut App,
) {
    let Some(workspace) = weak_ws.upgrade() else {
        return;
    };

    for effect in effects {
        match effect {
            DockEffect::OpenSurface {
                surface,
                placement,
                title,
            } => {
                // Guard against stale OpenSurface effects when the surface was already retired
                // (for example pop-out followed immediately by dock-back in the same turn).
                if workspace.read(cx).dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut) {
                    continue;
                }
                // Idempotency: if a live GPUI window already hosts `surface`, reuse & sync it
                // instead of spawning a duplicate OS window!
                if let Some(existing) = workspace.read(cx).windows.get(surface).cloned() {
                    let still_alive = existing
                        .handle
                        .update(cx, |_, window, cx| {
                            window.activate_window();
                            if let Some(placement) = placement {
                                apply_window_placement(window, placement, cx);
                            }
                        })
                        .is_ok();
                    if still_alive {
                        if let Some(placement) = placement {
                            workspace.update(cx, |ws, _| {
                                ws.windows.set_last_applied_placement(surface, placement);
                            });
                        }
                        continue;
                    }
                    workspace.update(cx, |ws, _| {
                        let _ = ws.windows.remove_by_window_id(existing.window_id);
                    });
                }

                // Coalesce duplicate OpenSurface effects while an async open_window task is in flight.
                if let Some(pending) = workspace.update(cx, |ws, _| {
                    if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                        if placement.is_some() {
                            p.placement = placement;
                        }
                        p.activate = true;
                        Some(())
                    } else {
                        None
                    }
                }) {
                    let () = pending;
                    continue;
                }

                let options = pop_out_window_options(placement, title.as_deref(), cx);
                let custom_factory = workspace.read(cx).pop_out_window_factory.clone();
                if let Some(factory) = custom_factory {
                    match factory(surface, options, workspace.clone(), cx) {
                        Ok(handle) => {
                            workspace.update(cx, |ws, cx| {
                                ws.windows.insert_opened(surface, handle, None, cx);
                                if let Some(placement) = placement {
                                    ws.windows.set_last_applied_placement(surface, placement);
                                }
                            });
                        }
                        Err(err_msg) => {
                            let error_handler =
                                workspace.read(cx).surface_open_error_handler.clone();
                            workspace.update(cx, |ws, cx| {
                                ws.recover_failed_pop_out(surface, cx);
                            });
                            if let Some(handler) = error_handler {
                                handler(surface, err_msg, cx);
                            }
                        }
                    }
                } else {
                    let ws_for_view = workspace.clone();
                    let ws_for_close = workspace.downgrade();
                    // gpui-kit mounts the view inside a Base Root with the component overlays.
                    let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
                        window.on_window_should_close(cx, move |window, cx| {
                            ws_for_close
                                .update(cx, |ws, cx| ws.request_close_surface(surface, window, cx))
                                .unwrap_or(true)
                        });
                        cx.new(|cx| DockSurfaceView::new(ws_for_view, surface, cx))
                    });
                    let open_gen = workspace.update(cx, |ws, _| {
                        let open_gen = ws.next_open_gen;
                        ws.next_open_gen = ws.next_open_gen.wrapping_add(1);
                        ws.pending_surface_opens.insert(
                            surface,
                            PendingSurfaceOpen {
                                open_gen,
                                placement,
                                provisional_bounds: None,
                                provisional_visible: None,
                                provisional_passthrough: None,
                                activate: false,
                                focus_item: None,
                            },
                        );
                        open_gen
                    });
                    let weak_open = workspace.downgrade();
                    let initial_placement = placement;
                    cx.spawn(async move |cx| {
                        let result = open_task.await;
                        cx.update(|cx| {
                            let Some(workspace) = weak_open.upgrade() else {
                                if let Ok((handle, _)) = result {
                                    let _ = handle.update(cx, |_, window, _| {
                                        window.remove_window();
                                    });
                                }
                                return;
                            };
                            let pending = workspace.update(cx, |ws, _| {
                                ws.pending_surface_opens
                                    .get(&surface)
                                    .is_some_and(|p| p.open_gen == open_gen)
                                    .then(|| ws.pending_surface_opens.remove(&surface))
                                    .flatten()
                            });
                            let is_live_pop_out =
                                workspace.read(cx).dockspace.surface_kind(surface)
                                    == Some(SurfaceKind::PopOut);
                            match result {
                                Ok((handle, _)) => {
                                    let Some(pending) = pending else {
                                        let _ = handle.update(cx, |_, window, _| {
                                            window.remove_window();
                                        });
                                        return;
                                    };
                                    if !is_live_pop_out {
                                        let _ = handle.update(cx, |_, window, _| {
                                            window.remove_window();
                                        });
                                        return;
                                    }
                                    let final_placement = pending.placement.or(initial_placement);
                                    let should_activate = pending.activate;
                                    let pending_focus_item = pending.focus_item;
                                    workspace.update(cx, |ws, cx| {
                                        ws.windows.insert_opened(surface, handle, None, cx);
                                        if let Some(p) = final_placement {
                                            ws.windows.set_last_applied_placement(surface, p);
                                        }
                                    });
                                    let focus_handle = pending_focus_item.and_then(|item| {
                                        workspace
                                            .read(cx)
                                            .panels
                                            .get(&item)
                                            .and_then(|h| h.focus_handle(cx))
                                    });
                                    let _ = handle.update(cx, |_, window, cx| {
                                        if let Some(p) = final_placement
                                            && Some(p) != initial_placement
                                        {
                                            apply_window_placement(window, p, cx);
                                        }
                                        if should_activate || focus_handle.is_some() {
                                            window.activate_window();
                                        }
                                        if let Some(fh) = focus_handle {
                                            window.focus(&fh, cx);
                                            if !fh.is_focused(window) {
                                                let deferred_fh = fh.clone();
                                                window.defer(cx, move |window, cx| {
                                                    if window.focused(cx).is_none() {
                                                        window.focus(&deferred_fh, cx);
                                                    }
                                                });
                                            }
                                        }
                                    });
                                }
                                Err(err) => {
                                    if pending.is_none() || !is_live_pop_out {
                                        return;
                                    }
                                    let error_handler =
                                        workspace.read(cx).surface_open_error_handler.clone();
                                    workspace.update(cx, |ws, cx| {
                                        ws.recover_failed_pop_out(surface, cx);
                                    });
                                    if let Some(handler) = error_handler {
                                        handler(surface, err.to_string(), cx);
                                    }
                                }
                            }
                        });
                    })
                    .detach();
                }
            }
            DockEffect::CloseSurface { surface } => {
                let removed = workspace.update(cx, |ws, _| {
                    ws.pending_surface_opens.remove(&surface);
                    ws.last_layouts.remove(&surface);
                    ws.surface_geometries.remove(&surface);
                    ws.measured_tab_bars.remove(&surface);
                    ws.windows.remove(surface)
                });
                if let Some(rec) = removed {
                    let _ = rec.handle.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                }
            }
            DockEffect::CreateProvisionalSurface {
                surface,
                bounds,
                title,
            } => {
                // A final mouse-up can create and retire a preview in the same update.
                if workspace.read(cx).dockspace.surface_kind(surface)
                    != Some(SurfaceKind::Provisional)
                {
                    continue;
                }
                if update_provisional(&workspace, surface, cx, |view, window, _| {
                    view.move_to(bounds, window);
                }) {
                    continue;
                }
                let already_opening = workspace.update(cx, |ws, _| {
                    if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                        p.provisional_bounds = Some(bounds);
                        true
                    } else {
                        false
                    }
                });
                if already_opening {
                    continue;
                }
                let options = provisional_window_options(bounds, cx);
                let title = title.map_or_else(|| drag_title.clone(), SharedString::from);
                let panel = drag_panel.cloned();
                let ws_for_view = workspace.clone();
                let open_task = gpui_kit::open_window(options, cx, move |_, cx| {
                    cx.new(|_| {
                        ProvisionalDragView::new(
                            ws_for_view,
                            surface,
                            bounds,
                            title,
                            drag_source,
                            panel,
                        )
                    })
                });
                let open_gen = workspace.update(cx, |ws, _| {
                    let open_gen = ws.next_open_gen;
                    ws.next_open_gen = ws.next_open_gen.wrapping_add(1);
                    ws.pending_surface_opens.insert(
                        surface,
                        PendingSurfaceOpen {
                            open_gen,
                            placement: None,
                            provisional_bounds: Some(bounds),
                            provisional_visible: None,
                            provisional_passthrough: None,
                            activate: false,
                            focus_item: None,
                        },
                    );
                    open_gen
                });
                let weak_open = workspace.downgrade();
                cx.spawn(async move |cx| {
                    let result = open_task.await;
                    cx.update(|cx| {
                        let Some(workspace) = weak_open.upgrade() else {
                            if let Ok((handle, _)) = result {
                                let _ = handle.update(cx, |_, window, _| {
                                    window.remove_window();
                                });
                            }
                            return;
                        };
                        let pending = workspace.update(cx, |ws, _| {
                            ws.pending_surface_opens
                                .get(&surface)
                                .is_some_and(|p| p.open_gen == open_gen)
                                .then(|| ws.pending_surface_opens.remove(&surface))
                                .flatten()
                        });
                        let Ok((handle, view)) = result else {
                            return;
                        };
                        let Some(pending) = pending else {
                            let _ = handle.update(cx, |_, window, _| {
                                window.remove_window();
                            });
                            return;
                        };
                        if workspace.read(cx).dockspace.surface_kind(surface)
                            != Some(SurfaceKind::Provisional)
                        {
                            let _ = handle.update(cx, |_, window, _| {
                                window.remove_window();
                            });
                            return;
                        }
                        workspace.update(cx, |ws, cx| {
                            ws.windows
                                .insert_opened(surface, handle, Some(view.downgrade()), cx);
                        });
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |v, cx| {
                                if let Some(latest_bounds) = pending.provisional_bounds {
                                    v.move_to(latest_bounds, window);
                                }
                                if let Some(visible) = pending.provisional_visible {
                                    v.set_visible(visible, window, cx);
                                }
                                if let Some(passthrough) = pending.provisional_passthrough {
                                    v.set_passthrough(passthrough, window, cx);
                                }
                            });
                        });
                    });
                })
                .detach();
            }
            DockEffect::MoveSurface { surface, bounds } => {
                if !update_provisional(&workspace, surface, cx, |view, window, _| {
                    view.move_to(bounds, window);
                }) {
                    if let Some(rec) = workspace.read(cx).windows.get(surface).cloned() {
                        let placement = ViewportPlacement::physical(bounds);
                        if rec
                            .handle
                            .update(cx, |_, window, cx| {
                                apply_window_placement(window, placement, cx);
                            })
                            .is_ok()
                        {
                            workspace.update(cx, |ws, _| {
                                ws.windows.set_last_applied_placement(surface, placement);
                            });
                        }
                    } else {
                        workspace.update(cx, |ws, _| {
                            if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                                p.provisional_bounds = Some(bounds);
                                p.placement = Some(ViewportPlacement::physical(bounds));
                            }
                        });
                    }
                }
            }
            DockEffect::UpdateSurfacePlacement { surface, placement } => {
                if let Some(rec) = workspace.read(cx).windows.get(surface).cloned() {
                    if rec
                        .handle
                        .update(cx, |_, window, cx| {
                            apply_window_placement(window, placement, cx);
                        })
                        .is_ok()
                    {
                        workspace.update(cx, |ws, _| {
                            ws.windows.set_last_applied_placement(surface, placement);
                        });
                    }
                } else {
                    workspace.update(cx, |ws, _| {
                        if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                            p.placement = Some(placement);
                        }
                    });
                }
            }
            DockEffect::SetSurfaceVisible { surface, visible } => {
                if !update_provisional(&workspace, surface, cx, |view, window, cx| {
                    view.set_visible(visible, window, cx);
                }) {
                    workspace.update(cx, |ws, _| {
                        if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                            p.provisional_visible = Some(visible);
                        }
                    });
                }
            }
            DockEffect::SetSurfacePassthrough {
                surface,
                passthrough,
            } => {
                if !update_provisional(&workspace, surface, cx, |view, window, cx| {
                    view.set_passthrough(passthrough, window, cx);
                }) {
                    workspace.update(cx, |ws, _| {
                        if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                            p.provisional_passthrough = Some(passthrough);
                        }
                    });
                }
            }
            DockEffect::ActivateSurface { surface } => {
                if let Some(rec) = workspace.read(cx).windows.get(surface).cloned() {
                    let _ = rec.handle.update(cx, |_, window, _| {
                        window.activate_window();
                    });
                } else {
                    workspace.update(cx, |ws, _| {
                        if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                            p.activate = true;
                        }
                    });
                }
            }
            DockEffect::FocusItem { surface, item } => {
                let (opt_rec, opt_focus) = {
                    let ws = workspace.read(cx);
                    let rec = ws.windows.get(surface).cloned();
                    let fh = ws.panels.get(&item).and_then(|h| h.focus_handle(cx));
                    (rec, fh)
                };
                if let Some(rec) = opt_rec {
                    let _ = rec.handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        if let Some(fh) = opt_focus {
                            window.focus(&fh, cx);
                            // Only defer focus when the panel's view wasn't mounted yet; never
                            // steal focus from a modal or input explicitly focused later this frame.
                            if !fh.is_focused(window) {
                                let deferred_fh = fh.clone();
                                window.defer(cx, move |window, cx| {
                                    if window.focused(cx).is_none() {
                                        window.focus(&deferred_fh, cx);
                                    }
                                });
                            }
                        }
                    });
                } else {
                    workspace.update(cx, |ws, _| {
                        if let Some(p) = ws.pending_surface_opens.get_mut(&surface) {
                            p.focus_item = Some(item);
                        }
                    });
                }
            }
        }
    }
}

fn update_provisional(
    workspace: &Entity<DockWorkspace>,
    surface: SurfaceId,
    cx: &mut App,
    update: impl FnOnce(&mut ProvisionalDragView, &Window, &mut Context<ProvisionalDragView>),
) -> bool {
    let Some(record) = workspace.read(cx).windows.get(surface) else {
        return false;
    };
    let Some(view) = record.provisional.as_ref().and_then(WeakEntity::upgrade) else {
        return false;
    };
    record
        .handle
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| update(view, window, cx));
        })
        .is_ok()
}

/// Computes structural occlusion rectangles in window coordinates directly from a solved
/// [`SurfaceLayout`] and its surface `origin` (contained floating frames, open/collapsed edge
/// docks, active drag overlays, and operable splitters/junctions).
///
/// Pure function safe to invoke directly inside [`DockWorkspace::on_layout_solved`] callbacks
/// without re-borrowing [`DockWorkspace`].
#[must_use]
pub fn compute_occlusion_bounds(
    layout: &SurfaceLayout,
    origin: Point<Pixels>,
) -> Vec<Bounds<Pixels>> {
    let mut rects = Vec::new();

    for fl in &layout.contained {
        rects.push(logical_to_bounds(fl.clip_bounds, origin));
    }
    for dock in &layout.edge_docks {
        if dock.open {
            rects.push(logical_to_bounds(dock.bounds, origin));
        } else if let Some(strip) = dock.collapsed_strip_bounds {
            rects.push(logical_to_bounds(strip, origin));
        }
        if let Some(handle) = dock.resize_handle {
            rects.push(logical_to_bounds(handle, origin));
        }
    }
    if layout.overlay.is_some() {
        rects.push(logical_to_bounds(layout.bounds, origin));
    }
    for sp in layout.all_splitters() {
        if sp.operable {
            rects.push(logical_to_bounds(sp.hit_bounds, origin));
        }
    }
    for j in layout.all_junctions() {
        if j.operable {
            rects.push(logical_to_bounds(j.hit_bounds, origin));
        }
    }

    rects
}

/// Convenience helper returning the primary surface ID ([`MAIN_SURFACE`]).
#[must_use]
pub const fn main_surface() -> SurfaceId {
    MAIN_SURFACE
}
