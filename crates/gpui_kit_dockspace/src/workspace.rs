//! Central GPUI [`DockWorkspace`] entity coordinating `dockspace` core, panels, and multi-window surfaces.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dockspace::{
    ActiveResizeTarget, Axis, ChromeInsets, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy,
    CloseResolution, CloseScope, CloseToken, ContainerChromeQuery, DesktopDragInput, DockEffect,
    DockError, DockEvent, DockLayout, DockPolicy, DockSide, Dockspace, DragCommitOutcome,
    DragModifiers, DragSource, DragStatus, DragTarget, DragUpdate, DropZone, EdgeDockSpec,
    ExternalDragPreview, ExternalDropTarget, FloatingChromeQuery, FloatingId, GuideClusterScope,
    ItemId, JunctionId, LayoutConfig, LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect,
    MAIN_SURFACE, NodeId, PaneSizing, PhysicalRect, ResizeEdge, RootId, SolvedOverlay, SolvedPane,
    SolvedTabs, SplitterAdjustment, SplitterId, SurfaceId, SurfaceKind, SurfaceLayout, TabDropSlot,
    TabKey, ViewportPlacement, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionMode, MotionPreference, MotionSettings};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, ClickEvent, Context, CursorStyle, Entity,
    EventEmitter, FocusHandle, Hitbox, HitboxId, Modifiers, Pixels, Point, ScrollHandle,
    SharedString, Subscription, Task, Window, point, px,
};

#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::sample_desktop_drag;
use crate::multiview_bridge::{
    SurfaceWindowRegistry, invalidate_monitor_cache, logical_to_bounds, point_to_logical,
    programmatic_pop_out_placement,
};
use crate::panel::{DockPanel, DockPanelHandle};
use crate::skin::{DockChromeSkin, GpuiKitDockSkin, OverlayRenderContext};
#[path = "surface_windows.rs"]
mod surface_windows;
pub use surface_windows::PopOutWindowCustomizer;
pub(crate) use surface_windows::SurfaceInstance;
use surface_windows::{LivePreviewMount, SurfaceWindowState};

/// Minimum pointer travel in logical pixels before a tab or pane press becomes a docking drag.
const DRAG_THRESHOLD_PX: f32 = 5.0;
const RESIZE_HOVER_DELAY: Duration = Duration::from_millis(130);

#[derive(Default)]
struct SurfaceFocus {
    node: Option<NodeId>,
    handles: BTreeMap<FocusOwner, FocusHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FocusOwner {
    Pane(ItemId),
    TabBar(NodeId),
}

struct ResizeHover {
    instance: SurfaceInstance,
    target: ActiveResizeTarget,
    timer: Option<Task<()>>,
}

#[derive(Clone)]
struct PendingDrag {
    surface: SurfaceId,
    source: DragSource,
    start_pos: Point<Pixels>,
    title: SharedString,
}

#[derive(Clone, Copy, PartialEq)]
struct ExternalDragPointer {
    instance: SurfaceInstance,
    position: Point<Pixels>,
    tab_slot: Option<TabDropSlot>,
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
    pub(crate) selected: Option<TabKey>,
    pub(crate) floating_owner: Option<FloatingId>,
    pub(crate) header_local: LogicalRect,
    pub(crate) suffix_local: Option<LogicalRect>,
    pub(crate) tabs: Vec<MeasuredLocalTab>,
    pub(crate) visible_ordinals: Vec<usize>,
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

        // The fallback estimates a gap in visible screen order, then translates it back to
        // the model's full member indices. Hidden tabs still occupy their original indices.
        let last = *self.visible_ordinals.last()?;
        let (min_x, max_x) = self.tab_viewport_x_range();
        let available = max_x - min_x;
        let width = if self.suffix_local.is_none() {
            available * 0.75
        } else {
            available
        };
        let tab_width = (width / self.visible_ordinals.len() as f64).clamp(48.0, 180.0);
        let distance = if self.physically_rtl() {
            max_x - local_pos.x()
        } else {
            local_pos.x() - min_x
        };
        let gap = (distance.max(0.0) / tab_width).round() as usize;
        let index = self.visible_ordinals.get(gap).copied().unwrap_or(last + 1);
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
    detached: Option<&'a LivePreviewMount>,
}

impl LayoutMetrics for WorkspaceMetrics<'_> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        if let Some(detached) = self.detached.filter(|detached| detached.item == item) {
            return detached.sizing;
        }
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

/// Callback invoked when a pop-out fails to open or its tear-off preview fails.
pub type SurfaceOpenErrorHandler = Rc<dyn Fn(SurfaceId, String, &mut App)>;

#[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
type DesktopDragSampler = Box<dyn FnMut() -> Option<DesktopDragInput>>;

/// Shared GPUI entity owning a `dockspace` workspace, registered [`DockPanel`] views,
/// chrome skin, active gestures, and all open OS windows (main + pop-outs).
pub struct DockWorkspace {
    dockspace: Dockspace,
    panels: BTreeMap<ItemId, DockPanelHandle>,
    skin: Arc<dyn DockChromeSkin>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    desktop_drag_enabled: bool,
    epoch: Instant,
    hover_timer: Option<(Duration, Task<()>)>,
    #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
    desktop_drag_sampler: Option<DesktopDragSampler>,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference_override: Option<MotionPreference>,
    windows: SurfaceWindowRegistry,
    surface_windows: BTreeMap<SurfaceId, SurfaceWindowState>,
    next_surface_instance: u64,
    shutting_down: bool,
    live_preview_mount: Option<LivePreviewMount>,
    last_layouts: BTreeMap<SurfaceId, SurfaceLayout>,
    surface_geometries: BTreeMap<SurfaceId, (Bounds<Pixels>, f32)>,
    measured_tab_bars: BTreeMap<SurfaceId, Vec<MeasuredTabBar>>,
    focused_nodes: BTreeMap<SurfaceId, SurfaceFocus>,
    hovered_tab: Option<(NodeId, TabKey)>,
    tab_scroll_handles: BTreeMap<NodeId, ScrollHandle>,
    pending_drag: Option<PendingDrag>,
    tab_body_click: Option<(SurfaceId, NodeId, TabKey)>,
    active_gesture_surface: Option<SurfaceInstance>,
    gesture_capture: Option<(SurfaceInstance, AnyWindowHandle, HitboxId)>,
    active_floating_move: Option<(SurfaceId, FloatingId)>,
    active_resize_cursor: Option<CursorStyle>,
    active_drag_title: SharedString,
    active_drag_modifiers: DragModifiers,
    drag_pointer: Option<(SurfaceId, Point<Pixels>)>,
    drag_drop_allowed: bool,
    last_pointer_state: Option<(SurfaceInstance, Point<Pixels>)>,
    resize_hover: Option<ResizeHover>,
    close_plan_handler: Option<ClosePlanHandler>,
    external_drop_handler: Option<ExternalDropHandler>,
    external_drag_pointer: Option<ExternalDragPointer>,
    external_drop_allowed: bool,
    layout_solved_handler: Option<LayoutSolvedHandler>,
    pop_out_window_customizer: PopOutWindowCustomizer,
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
                        read.windows
                            .instance_for_window(window_id)
                            .is_some_and(|instance| read.matches_window(instance, window)),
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
                    if let Some(instance) = ws.read(cx).windows.instance_for_window(window_id) {
                        let mods = window.modifiers();
                        ws.update(cx, |ws, cx| {
                            ws.handle_modifiers_changed(instance.surface, mods, window, cx);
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
                direction: component_direction(cx),
                docking_with_shift: false,
                desktop_drag_enabled: true,
                epoch: cx.background_executor().now(),
                hover_timer: None,
                #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
                desktop_drag_sampler: None,
                #[cfg(feature = "motion")]
                motion_settings: MotionSettings::default(),
                #[cfg(feature = "motion")]
                motion_preference_override: None,
                windows: SurfaceWindowRegistry::default(),
                surface_windows: BTreeMap::new(),
                next_surface_instance: 1,
                shutting_down: false,
                live_preview_mount: None,
                last_layouts: BTreeMap::new(),
                surface_geometries: BTreeMap::new(),
                measured_tab_bars: BTreeMap::new(),
                focused_nodes: BTreeMap::new(),
                hovered_tab: None,
                tab_scroll_handles: BTreeMap::new(),
                pending_drag: None,
                tab_body_click: None,
                active_gesture_surface: None,
                gesture_capture: None,
                active_floating_move: None,
                active_resize_cursor: None,
                active_drag_title: SharedString::default(),
                active_drag_modifiers: DragModifiers::default(),
                drag_pointer: None,
                drag_drop_allowed: true,
                last_pointer_state: None,
                resize_hover: None,
                close_plan_handler: None,
                external_drop_handler: None,
                external_drag_pointer: None,
                external_drop_allowed: false,
                layout_solved_handler: None,
                pop_out_window_customizer: PopOutWindowCustomizer::default(),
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

    /// Sets gpui-kit's application-wide layout direction, including all dock surfaces.
    pub fn set_direction(&mut self, direction: LayoutDirection, cx: &mut Context<Self>) {
        self.update_direction(direction);
        match direction {
            LayoutDirection::Ltr => gpui_kit::base::LayoutDirection::Ltr,
            LayoutDirection::Rtl => gpui_kit::base::LayoutDirection::Rtl,
        }
        .set_global(cx);
        self.sync_and_notify(cx);
    }

    fn update_direction(&mut self, direction: LayoutDirection) -> bool {
        if self.direction == direction {
            return false;
        }
        self.direction = direction;
        self.tab_body_click = None;
        self.cancel_gestures()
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

    /// Installs an error observer invoked if opening a pop-out OS window fails.
    pub fn on_surface_open_error(
        &mut self,
        handler: impl Fn(SurfaceId, String, &mut App) + 'static,
    ) {
        self.surface_open_error_handler = Some(Rc::new(handler));
    }

    /// Supplies desktop drag input for a host that provides its own desktop coordinates.
    /// Returning `None` falls back to the local gesture.
    #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
    pub fn set_desktop_drag_sampler(
        &mut self,
        sampler: impl FnMut() -> Option<DesktopDragInput> + 'static,
    ) {
        self.desktop_drag_sampler = Some(Box::new(sampler));
    }

    /// Returns the open tear-off preview's window and its requested visibility and click-through state.
    #[cfg(any(feature = "test-support", feature = "native-multiview"))]
    #[must_use]
    pub fn provisional_window_state(&self, _cx: &App) -> Option<(AnyWindowHandle, bool, bool)> {
        self.ghost_window_state()
    }

    /// Returns the most recent programmatic placement applied to the current window instance.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn last_applied_surface_placement(&self, surface: SurfaceId) -> Option<ViewportPlacement> {
        self.applied_placement(surface)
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
        self.window_record(surface).map(|r| r.element_bounds.origin)
    }

    /// Returns the currently registered GPUI [`AnyWindowHandle`] hosting `surface`, if open.
    #[must_use]
    pub fn surface_window_handle(&self, surface: SurfaceId) -> Option<AnyWindowHandle> {
        self.window_record(surface).map(|r| r.handle)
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
        self.can_close_scope_with(scope, |item| {
            self.panels
                .get(&item)
                .is_none_or(|panel| panel.closable(cx))
        })
    }

    pub(crate) fn can_close_scope_in_chrome(&self, scope: CloseScope, cx: &App) -> bool {
        self.can_close_scope_with(scope, |item| {
            self.detached_panel(item).map_or_else(
                || {
                    self.panels
                        .get(&item)
                        .is_none_or(|panel| panel.closable(cx))
                },
                |detached| detached.closable,
            )
        })
    }

    fn can_close_scope_with(&self, scope: CloseScope, closable: impl Fn(ItemId) -> bool) -> bool {
        let policy = self.dockspace.policy();
        !policy.locked
            && self
                .close_scope_items(scope)
                .into_iter()
                .all(|item| policy.effective_close(item) != ClosePolicy::Disabled && closable(item))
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

    /// Returns whether the live container and its selected panel allow zooming.
    #[must_use]
    pub fn can_zoom_tabs(&self, tabs: &SolvedTabs, cx: &App) -> bool {
        self.dockspace
            .surfaces()
            .into_iter()
            .any(|surface| self.can_zoom_tabs_in_chrome(surface, tabs.node, cx))
    }

    pub(crate) fn can_zoom_tabs_in_chrome(
        &self,
        surface: SurfaceId,
        node: NodeId,
        cx: &App,
    ) -> bool {
        self.dockspace
            .can_zoom(surface, ZoomTarget::Node(node))
            .is_ok()
            && self.zoom_panels_allow(ZoomTarget::Node(node), cx)
    }

    pub(crate) fn can_zoom_tab_key(
        &self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        cx: &App,
    ) -> bool {
        self.dockspace
            .can_zoom(surface, ZoomTarget::Node(node))
            .is_ok()
            && self
                .visible_items_in_tab(key)
                .all(|item| self.panel_allows_zoom(item, cx))
    }

    fn panel_allows_zoom(&self, item: ItemId, cx: &App) -> bool {
        self.detached_panel(item).map_or_else(
            || {
                self.panels
                    .get(&item)
                    .is_none_or(|panel| panel.zoomable(cx))
            },
            |detached| detached.zoomable,
        )
    }

    fn zoom_panels_allow(&self, target: ZoomTarget, cx: &App) -> bool {
        let items = match target {
            ZoomTarget::Item(item) => return self.panel_allows_zoom(item, cx),
            ZoomTarget::Root(root) => self.dockspace.items_in_root(root),
            ZoomTarget::Node(node) => {
                if let Some(members) = self.dockspace.tabs_members(node) {
                    return members
                        .into_iter()
                        .find(|member| member.visible && member.selected)
                        .is_none_or(|member| {
                            self.visible_items_in_tab(member.key)
                                .all(|item| self.panel_allows_zoom(item, cx))
                        });
                }
                self.dockspace.items_in_node(node)
            }
        };
        items
            .into_iter()
            .filter(|&item| self.dockspace.is_item_open(item))
            .all(|item| self.panel_allows_zoom(item, cx))
    }

    fn detached_panel(&self, item: ItemId) -> Option<&LivePreviewMount> {
        self.live_preview_mount
            .as_ref()
            .filter(|detached| detached.item == item)
    }

    pub(crate) fn detached_panel_title(&self, item: ItemId) -> Option<SharedString> {
        Some(self.detached_panel(item)?.title.clone())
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

    pub(crate) fn handle_tab_body_click(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_tab = self.take_double_click_origin(surface, node, event);
        let selected = first_tab.unwrap_or(key);
        if self.select_tab(node, selected, window, cx).is_err() {
            return;
        }
        if first_tab.is_some() || matches!(event, ClickEvent::Touch(_) if event.click_count() == 2)
        {
            self.zoom_from_tab_click(surface, node, selected, window, cx);
        } else if matches!(event, ClickEvent::Mouse(_) if event.click_count() == 1) {
            self.tab_body_click = Some((surface, node, key));
        }
    }

    pub(crate) fn handle_tab_close_click(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(first_tab) = self.take_double_click_origin(surface, node, event) {
            self.zoom_from_tab_click(surface, node, first_tab, window, cx);
        } else {
            self.request_close_tab_key(key, window, cx);
        }
    }

    fn take_double_click_origin(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        event: &ClickEvent,
    ) -> Option<TabKey> {
        if matches!(event, ClickEvent::Mouse(_) if event.click_count() == 2) {
            let (first_surface, first_node, key) = self.tab_body_click.take()?;
            return ((first_surface, first_node) == (surface, node)).then_some(key);
        }
        None
    }

    fn zoom_from_tab_click(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dockspace.can_unzoom(surface) || self.can_zoom_tab_key(surface, node, key, cx) {
            let _ = self.toggle_zoom(surface, ZoomTarget::Node(node), window, cx);
        }
    }

    pub(crate) fn clear_tab_body_click(&mut self, _: &mut Context<Self>) {
        self.tab_body_click = None;
    }

    pub(crate) const fn has_tab_body_click(&self) -> bool {
        self.tab_body_click.is_some()
    }

    /// Activates `item`, selecting all ancestor tabs (including nested layout tabs) and emitting [`DockEffect::FocusItem`].
    pub fn activate_item(
        &mut self,
        item: ItemId,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.dockspace.activate_item(item)?;
        if let Some(loc) = self.dockspace.item_location(item) {
            self.focused_nodes.entry(loc.surface).or_default().node = Some(loc.node);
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
            self.focused_nodes.entry(surface).or_default().node = Some(tabs_node);
        }
    }

    pub(crate) fn cycle_focused_tab(
        &mut self,
        surface: SurfaceId,
        delta: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(node) = self.focused_tabs_node(surface, window, cx) else {
            return false;
        };
        let previous = self.dockspace.tabs_members(node).and_then(|members| {
            members
                .into_iter()
                .find(|member| member.selected)
                .map(|member| member.key)
        });
        let Ok(Some(key)) = self.dockspace.cycle_tab(node, delta) else {
            return false;
        };
        if Some(key) == previous {
            return false;
        }
        self.focused_nodes.entry(surface).or_default().node = Some(node);
        self.reveal_tab_in_scroll(node, key);
        self.sync_and_notify(cx);
        true
    }

    pub(crate) fn close_focused_tab(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((node, member)) = self
            .focused_tabs_node(surface, window, cx)
            .and_then(|node| {
                self.dockspace
                    .tabs_members(node)?
                    .into_iter()
                    .find(|member| member.visible && member.selected)
                    .map(|member| (node, member))
            })
        else {
            return false;
        };
        let executed = match self.request_close(tab_close_scope(member.key), window, cx) {
            Ok(CloseOutcome::Pending(_)) => true,
            Ok(CloseOutcome::Closed { items }) => !items.is_empty(),
            _ => false,
        };
        if executed {
            self.focused_nodes.entry(surface).or_default().node = Some(node);
        }
        executed
    }

    /// Moves a tab into a new container in `zone` and requests focus for the moved tab.
    pub fn split_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        zone: DropZone,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let layout_items = match key {
            TabKey::Item(_) => Vec::new(),
            TabKey::Layout(node) => self.dockspace.items_in_node(node),
        };
        let active_item = |dockspace: &Dockspace| {
            key.item().or_else(|| {
                layout_items
                    .iter()
                    .copied()
                    .find(|&item| dockspace.item_location(item).is_some_and(|loc| loc.active))
            })
        };
        let item = active_item(&self.dockspace);
        let changed = self.dockspace.split_tab(tabs_node, key, zone)?;
        if changed {
            if let Some(loc) = item
                .or_else(|| active_item(&self.dockspace))
                .and_then(|item| self.dockspace.item_location(item))
            {
                self.focused_nodes.entry(loc.surface).or_default().node = Some(loc.node);
            }
            self.sync_and_notify(cx);
        }
        Ok(changed)
    }

    /// Returns whether live cross-window OS tear-off is supported on the current runtime platform.
    #[must_use]
    pub fn supports_live_tear_off(&self) -> bool {
        #[cfg(feature = "native-multiview")]
        {
            self.desktop_drag_enabled && dockspace_os::capabilities().supports_live_tear_off()
        }
        #[cfg(not(feature = "native-multiview"))]
        {
            false
        }
    }

    /// Enables native desktop cursor sampling during docking drags (the default).
    ///
    /// Disable this for hosts that supply their own window-local pointer events, such as
    /// automated demonstrations. Local docking and explicit pop-out actions remain available.
    pub fn set_desktop_drag_enabled(&mut self, enabled: bool) {
        self.desktop_drag_enabled = enabled;
    }

    fn reveal_tab_in_scroll(&self, tabs_node: NodeId, key: TabKey) {
        let Some((surface, tabs)) = self.last_layouts.iter().find_map(|(&surface, frame)| {
            frame
                .all_tabs()
                .find(|tabs| tabs.node == tabs_node)
                .map(|tabs| (surface, tabs))
        }) else {
            return;
        };
        let order = self
            .measured_tab_bar(surface, tabs_node)
            .map(|bar| (bar.physically_rtl(), bar.rtl_leading_children));
        self.scroll_to_tab(tabs, key, order);
    }

    fn measured_tab_bar(&self, surface: SurfaceId, node: NodeId) -> Option<&MeasuredTabBar> {
        self.measured_tab_bars
            .get(&surface)?
            .iter()
            .find(|bar| bar.node == node)
    }

    pub(crate) fn reveal_selected_tab_for_prepaint(
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        new_order: Option<(bool, usize)>,
    ) {
        let previous = self.measured_tab_bar(surface, tabs.node);
        let old_order = previous.map(|bar| (bar.physically_rtl(), bar.rtl_leading_children));
        if let Some(key) = tabs.selected
            && previous.is_none_or(|bar| {
                bar.selected != Some(key)
                    || bar.direction != self.direction
                    || (new_order.is_some() && new_order != old_order)
                    || tabs
                        .header_bounds
                        .is_some_and(|bounds| bounds.width() + 0.5 < bar.header_local.width())
            })
        {
            self.scroll_to_tab(tabs, key, new_order.or(old_order));
        }
    }

    fn scroll_to_tab(&self, tabs: &SolvedTabs, key: TabKey, order: Option<(bool, usize)>) {
        let Some(handle) = self.tab_scroll_handles.get(&tabs.node) else {
            return;
        };
        let mut visible = tabs.members.iter().filter(|member| member.visible);
        if let Some(index) = visible.position(|member| member.key == key) {
            let child = match order {
                Some((true, leading)) => leading.saturating_add(visible.count()),
                _ => index,
            };
            handle.scroll_to_item(child);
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
        if !self.zoom_panels_allow(target, cx) {
            return Err(DockError::PolicyRejected("panel cannot be zoomed"));
        }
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
        self.reset_interaction_state();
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
        if self.dockspace.can_unzoom(surface) {
            self.unzoom(surface, cx)?;
            return Ok(false);
        }
        self.zoom(surface, target, cx)?;
        Ok(true)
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
        self.close_tab_batch(tabs_node, keep, false, window, cx);
    }

    /// Requests closing every visible closable tab physically to the right of `anchor`.
    pub fn close_tabs_to_right(
        &mut self,
        tabs_node: NodeId,
        anchor: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_batch(tabs_node, anchor, true, window, cx);
    }

    /// Requests closing every visible closable tab in `tabs_node`.
    pub fn close_all_tabs(
        &mut self,
        tabs_node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self
            .dockspace
            .tabs_members(tabs_node)
            .unwrap_or_default()
            .into_iter()
            .filter(|member| member.visible)
            .map(|member| member.key);
        self.close_visible_tab_items(keys, window, cx);
    }

    fn close_tab_batch(
        &mut self,
        tabs_node: NodeId,
        anchor: TabKey,
        right_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(members) = self.dockspace.tabs_members(tabs_node) else {
            return;
        };
        let Some(anchor_index) = members.iter().position(|member| member.key == anchor) else {
            return;
        };
        let rtl = self.tab_bar_is_rtl(tabs_node, cx);
        let keys = members
            .into_iter()
            .enumerate()
            .filter_map(|(index, member)| {
                (member.visible
                    && index != anchor_index
                    && (!right_only
                        || if rtl {
                            index < anchor_index
                        } else {
                            index > anchor_index
                        }))
                .then_some(member.key)
            });
        self.close_visible_tab_items(keys, window, cx);
    }

    pub(crate) fn tab_bar_is_rtl(&self, tabs_node: NodeId, cx: &App) -> bool {
        self.measured_tab_bars
            .values()
            .flatten()
            .find(|bar| bar.node == tabs_node)
            .map_or_else(
                || {
                    self.direction == LayoutDirection::Rtl
                        || gpui_kit::base::LayoutDirection::global(cx).is_rtl()
                },
                MeasuredTabBar::physically_rtl,
            )
    }

    fn visible_items_in_tab(&self, key: TabKey) -> impl Iterator<Item = ItemId> + '_ {
        self.close_scope_items(tab_close_scope(key))
            .into_iter()
            .filter(|&item| self.dockspace.is_item_open(item))
    }

    pub(crate) fn can_batch_close_tab(&self, key: TabKey, cx: &App) -> bool {
        self.visible_items_in_tab(key)
            .any(|item| self.can_close_scope_in_chrome(CloseScope::Item(item), cx))
    }

    fn close_visible_tab_items(
        &mut self,
        keys: impl Iterator<Item = TabKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot: Vec<_> = keys
            .flat_map(|key| self.visible_items_in_tab(key))
            .map(CloseScope::Item)
            .filter(|&scope| self.can_close_scope(scope, cx))
            .collect();
        for scope in snapshot {
            let _ = self.request_close(scope, window, cx);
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
        let already_pending = self
            .dockspace
            .pending_close_plans()
            .iter()
            .any(|plan| plan.scope == scope);
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(plan) = &outcome
            && !already_pending
        {
            let plan = plan.clone();
            let weak = cx.weak_entity();
            // Hooks may synchronously edit the workspace or invalidate sibling tokens.
            window.defer(cx, move |window, cx| {
                let Some(workspace) = weak.upgrade() else {
                    return;
                };
                for approval in &plan.pending_items {
                    if !workspace
                        .read(cx)
                        .dockspace
                        .is_close_token_valid(approval.token)
                    {
                        continue;
                    }
                    if !workspace.read(cx).can_close_scope(plan.scope, cx) {
                        workspace.update(cx, |ws, cx| {
                            ws.resolve_close(approval.token, CloseDecision::Veto, cx)
                        });
                        return;
                    }
                    let panel = workspace.read(cx).panel(approval.item);
                    if let Some(decision) =
                        panel.and_then(|panel| panel.on_close_request(approval.token, window, cx))
                    {
                        workspace
                            .update(cx, |ws, cx| ws.resolve_close(approval.token, decision, cx));
                    }
                }
                let live_plan = workspace
                    .read(cx)
                    .dockspace
                    .pending_close_plans()
                    .into_iter()
                    .find(|pending| pending.request_id == plan.request_id);
                if let Some(live_plan) = live_plan {
                    if !workspace.read(cx).can_close_scope(live_plan.scope, cx) {
                        if let Some(approval) = live_plan.pending_items.first() {
                            workspace.update(cx, |ws, cx| {
                                ws.resolve_close(approval.token, CloseDecision::Veto, cx)
                            });
                        }
                    } else if let Some(handler) = workspace.read(cx).close_plan_handler.clone() {
                        handler(live_plan, window, cx);
                    }
                }
            });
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
        if !self.dockspace.is_close_token_valid(token) {
            return CloseResolution::Stale;
        }
        let decision = if decision == CloseDecision::Approve {
            let scope = self
                .dockspace
                .pending_close_plans()
                .into_iter()
                .find(|plan| {
                    plan.pending_items
                        .iter()
                        .any(|approval| approval.token == token)
                })
                .map(|plan| plan.scope);
            let Some(scope) = scope else {
                return CloseResolution::Stale;
            };
            if self.can_close_scope(scope, cx) {
                decision
            } else {
                CloseDecision::Veto
            }
        } else {
            decision
        };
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
        let instance = self
            .current_surface_instance(surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let pointer = ExternalDragPointer {
            instance,
            position: window_pos,
            tab_slot,
        };
        self.external_drag_pointer = Some(pointer);
        let hit = self.surface_hit_at(instance, window_pos, None, cx);
        if hit.is_none() {
            // The common caller is already inside a window update. Re-sample once both borrows
            // have ended, while preserving synchronous previews for callers in that update.
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |ws, cx| {
                    if ws.external_drag_pointer == Some(pointer) {
                        let hit = ws.surface_hit_at(pointer.instance, pointer.position, None, cx)
                            == Some(true);
                        let _ = ws.refresh_external_drag(pointer, hit, cx);
                        ws.sync_and_notify(cx);
                    }
                });
            });
        }
        let preview = self.refresh_external_drag(pointer, hit.unwrap_or(true), cx)?;
        self.sync_and_notify(cx);
        Ok(preview)
    }

    fn refresh_external_drag(
        &mut self,
        pointer: ExternalDragPointer,
        hit: bool,
        cx: &App,
    ) -> Result<ExternalDragPreview, DockError> {
        self.external_drop_allowed = false;
        if !hit {
            self.dockspace.clear_external_drag();
            return Ok(ExternalDragPreview {
                target: None,
                overlay: SolvedOverlay {
                    guide_clusters: Vec::new(),
                    drop_preview: None,
                    floating_preview: None,
                    tab_gap: None,
                    is_external_drag: true,
                    drop_allowed: false,
                    ..SolvedOverlay::default()
                },
                next_timer: None,
            });
        }
        let surface = pointer.instance.surface;
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(pointer.position, origin);
        let slot = self.tab_slot_at(surface, local).or(pointer.tab_slot);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        let mut preview = self.dockspace.update_external_drag(
            surface,
            local,
            bounds,
            self.direction,
            slot,
            &metrics,
            self.now(cx),
        )?;
        if let Some(layout) = self.last_layouts.get(&surface) {
            clip_unreachable_guides(&mut preview.overlay, layout);
        }
        self.external_drop_allowed = preview.overlay.drop_allowed;
        Ok(preview)
    }

    /// Re-samples the last external drag position and commits only a currently reachable target.
    /// The external drop handler runs outside the workspace borrow.
    pub fn finish_external_drag(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDropTarget> {
        let pointer = self.external_drag_pointer.take();
        if commit {
            if let Some(pointer) = pointer {
                let hit = self.surface_hit_at(pointer.instance, pointer.position, Some(window), cx)
                    == Some(true);
                if self.refresh_external_drag(pointer, hit, cx).is_err() {
                    self.dockspace.clear_external_drag();
                }
            } else {
                self.dockspace.clear_external_drag();
            }
        }
        let target = self.dockspace.clear_external_drag();
        if commit
            && let (Some(pointer), Some(target), Some(handler)) =
                (pointer, target, self.external_drop_handler.clone())
        {
            let weak = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let Some(ws) = weak.upgrade() else {
                    return;
                };
                let live = ws.read(cx).live_surface_instance(pointer.instance);
                if live
                    && ws.update(cx, |ws, cx| {
                        ws.surface_hit_at(pointer.instance, pointer.position, Some(window), cx)
                    }) == Some(true)
                {
                    handler(target, window, cx);
                }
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
        self.reset_interaction_state();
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
        self.reset_interaction_state();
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
        window: &mut Window,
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
            window,
        );
    }

    /// Arms a drag of the entire tab group from `start_pos`.
    pub fn arm_tabs_group_drag(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.arm_drag(
            surface,
            DragSource::Tabs(tabs_node),
            start_pos,
            title,
            window,
        );
    }

    /// Arms a bare-pane drag gesture from `start_pos` so custom pane headers can start drags.
    pub fn arm_pane_drag(
        &mut self,
        surface: SurfaceId,
        pane_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.arm_drag(
            surface,
            DragSource::Pane(pane_node),
            start_pos,
            title,
            window,
        );
    }

    fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
    ) {
        let Some(instance) = self
            .current_surface_instance(surface)
            .filter(|&instance| self.matches_window(instance, window))
        else {
            return;
        };
        if self.has_active_gesture() || self.dockspace.can_drag(source).is_err() {
            return;
        }
        self.pending_drag = Some(PendingDrag {
            surface,
            source,
            start_pos,
            title,
        });
        invalidate_monitor_cache();
        self.active_gesture_surface = Some(instance);
        self.last_pointer_state = Some((instance, start_pos));
        self.claim_gesture_pointer(instance, window);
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
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_splitter_resize(surface, splitter, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = self.current_surface_instance(surface);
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
            if let Ok(source_surface) =
                self.dockspace
                    .begin_drag(DragSource::Floating(floating), grab_offset, Some(size))
            {
                self.active_gesture_surface = self.current_surface_instance(source_surface);
                self.active_floating_move = None;
                self.active_resize_cursor = None;
            }
        } else if self
            .dockspace
            .begin_floating_move(surface, floating, local)
            .is_ok()
        {
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = Some((surface, floating));
            self.active_resize_cursor = Some(CursorStyle::ClosedHand);
            self.last_pointer_state = self
                .active_gesture_surface
                .map(|instance| (instance, window_pos));
        }
        self.sync_and_notify(cx);
    }

    /// Cancels any active drag, resize, or armed tab/pane gesture cleanly.
    ///
    /// Returns `true` if any active gesture was cancelled.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) -> bool {
        let cancelled = self.cancel_gestures();
        if cancelled {
            self.sync_and_notify(cx);
        }
        cancelled
    }

    fn cancel_gestures(&mut self) -> bool {
        let cancelled = self.has_active_gesture() || self.external_drag_pointer.is_some();
        self.dockspace.cancel_all_gestures();
        self.clear_gesture_state();
        self.external_drag_pointer = None;
        cancelled
    }

    fn clear_gesture_state(&mut self) {
        invalidate_monitor_cache();
        self.pending_drag = None;
        self.active_gesture_surface = None;
        self.active_floating_move = None;
        self.active_resize_cursor = None;
        self.drag_pointer = None;
        self.drag_drop_allowed = true;
        self.last_pointer_state = None;
        self.active_drag_modifiers = DragModifiers::default();
        self.active_drag_title = SharedString::default();
    }

    fn reset_interaction_state(&mut self) {
        self.cancel_gestures();
        self.hovered_tab = None;
        self.tab_body_click = None;
        self.resize_hover = None;
        self.measured_tab_bars.clear();
    }

    // -------------------------------------------------------------------------
    // Internal coordination used by `DockspaceElement` and `DockSurfaceView`
    // -------------------------------------------------------------------------

    fn now(&self, cx: &App) -> Duration {
        cx.background_executor()
            .now()
            .saturating_duration_since(self.epoch)
    }

    pub(crate) fn overlay_context<'a>(
        &self,
        surface: SurfaceId,
        surface_bounds: Bounds<Pixels>,
        overlay: &'a SolvedOverlay,
        cx: &App,
    ) -> OverlayRenderContext<'a> {
        if overlay.is_external_drag {
            return OverlayRenderContext {
                surface,
                surface_bounds,
                drag_source: None,
                drag_title: SharedString::default(),
                pointer_pos: self
                    .external_drag_pointer
                    .filter(|pointer| pointer.instance.surface == surface)
                    .map(|pointer| pointer.position - surface_bounds.origin),
                drag_modifiers: DragModifiers::default(),
                docking_with_shift: self.docking_with_shift,
                can_float: false,
                overlay,
                measured_tab_gap_x: None,
            };
        }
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
                    .map_or_else(SharedString::default, |p| {
                        self.detached_panel_title(item_id)
                            .unwrap_or_else(|| p.title_text(cx))
                    }),
                Some(DragSource::Floating(fl_id)) => self.title_for_floating(fl_id, cx),
                _ => SharedString::default(),
            }
        } else {
            self.active_drag_title.clone()
        };
        OverlayRenderContext {
            surface,
            surface_bounds,
            drag_source: source,
            drag_title: title,
            pointer_pos: pointer,
            drag_modifiers: self.active_drag_modifiers,
            docking_with_shift: self.docking_with_shift,
            can_float: source.is_some_and(|source| self.dockspace.can_float(source).is_ok()),
            overlay,
            measured_tab_gap_x: None,
        }
    }

    pub(crate) fn active_gesture_cursor(&self, instance: SurfaceInstance) -> Option<CursorStyle> {
        let owns_gesture = self.owns_gesture(instance);
        if self.dockspace.is_dragging()
            && (owns_gesture
                || self
                    .drag_pointer
                    .is_some_and(|(surface, _)| surface == instance.surface))
        {
            Some(if self.drag_drop_allowed {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OperationNotAllowed
            })
        } else if owns_gesture && self.dockspace.is_resizing() {
            self.active_resize_cursor
        } else if self
            .external_drag_pointer
            .is_some_and(|pointer| pointer.instance == instance)
            && !self.external_drop_allowed
        {
            Some(CursorStyle::OperationNotAllowed)
        } else {
            None
        }
    }

    pub(crate) fn ownership_focus_handle(
        &mut self,
        surface: SurfaceId,
        owner: FocusOwner,
        cx: &App,
    ) -> FocusHandle {
        self.focused_nodes
            .entry(surface)
            .or_default()
            .handles
            .entry(owner)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn pane_focus_node(&self, layout: &SurfaceLayout, pane: &SolvedPane) -> NodeId {
        pane.tabs_node
            .or_else(|| {
                layout
                    .all_tabs()
                    .filter(|tabs| tabs.root == pane.root)
                    .filter_map(|tabs| match tabs.selected {
                        Some(TabKey::Layout(node))
                            if self.dockspace.items_in_node(node).contains(&pane.item) =>
                        {
                            Some(tabs.node)
                        }
                        _ => None,
                    })
                    .last()
            })
            .unwrap_or(pane.node)
    }

    pub(crate) fn pane_focus_node_on(&self, surface: SurfaceId, pane: &SolvedPane) -> NodeId {
        self.last_layouts
            .get(&surface)
            .map_or(pane.node, |layout| self.pane_focus_node(layout, pane))
    }

    /// Returns the visible node targeted by dockspace shortcuts in the given surface window.
    /// A focused pane inside a layout tab resolves to its enclosing tabs container.
    #[must_use]
    pub fn focused_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let layout = self.last_layouts.get(&surface)?;
        let focus = self.focused_nodes.get(&surface)?;
        if let Some(focused) = window.focused(cx) {
            for (owner, handle) in &focus.handles {
                if handle.contains(&focused, window) {
                    match *owner {
                        FocusOwner::Pane(item) => {
                            if let Some(pane) = layout
                                .all_panes()
                                .find(|pane| pane.item == item && has_focus_area(pane.clip_bounds))
                            {
                                return Some(self.pane_focus_node(layout, pane));
                            }
                        }
                        FocusOwner::TabBar(node) => {
                            if focus_node_is_visible(layout, node) {
                                return Some(node);
                            }
                        }
                    }
                }
            }
        }
        let node = focus
            .node
            .filter(|&node| focus_node_is_visible(layout, node))?;
        Some(
            layout
                .all_panes()
                .find(|pane| pane.node == node && pane.tabs_node.is_none())
                .map_or(node, |pane| self.pane_focus_node(layout, pane)),
        )
    }

    fn focused_tabs_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let node = self.focused_node(surface, window, cx)?;
        self.last_layouts
            .get(&surface)?
            .all_tabs()
            .any(|tabs| tabs.node == node)
            .then_some(node)
    }

    pub(crate) fn focus_pane(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        let focus = self.focused_nodes.entry(surface).or_default();
        if focus.node == Some(node) {
            return;
        }
        focus.node = Some(node);
        cx.notify();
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
            .is_none_or(|owner| self.current_surface_instance(surface) == Some(owner))
    }

    pub(crate) fn routes_gesture_to(&self, instance: SurfaceInstance) -> bool {
        self.has_active_gesture()
            && (self.active_gesture_surface == Some(instance) || self.is_dragging())
    }

    pub(crate) fn owns_gesture(&self, instance: SurfaceInstance) -> bool {
        self.has_active_gesture() && self.active_gesture_surface == Some(instance)
    }

    pub(crate) fn gesture_capture_lost(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.owns_gesture(instance)
            && self.gesture_capture.is_some_and(|(owner, _, hitbox)| {
                owner == instance && window.captured_hitbox() != Some(hitbox)
            })
    }

    fn claim_gesture_pointer(&mut self, instance: SurfaceInstance, window: &mut Window) {
        if self.owns_gesture(instance)
            && self.matches_window(instance, window)
            && self.gesture_capture.is_none()
            && let Some(hitbox) = self
                .windows
                .windows
                .get(&instance)
                .and_then(|record| record.drop_hitboxes.first())
        {
            window.capture_pointer(hitbox.id);
            self.gesture_capture = Some((instance, window.window_handle(), hitbox.id));
        }
    }

    fn sync_gesture_capture(&mut self, cx: &mut Context<Self>) {
        if let Some((instance, handle, hitbox)) = self.gesture_capture {
            if !self.owns_gesture(instance) {
                self.gesture_capture = None;
                let workspace = cx.weak_entity();
                cx.defer(move |cx| {
                    if workspace.upgrade().is_some_and(|ws| {
                        ws.read(cx)
                            .gesture_capture
                            .is_some_and(|(owner, _, current)| {
                                owner == instance && current == hitbox
                            })
                    }) {
                        return;
                    }
                    let _ = handle.update(cx, |_, window, _| {
                        if window.captured_hitbox() == Some(hitbox) {
                            window.release_pointer();
                        }
                    });
                });
            }
        } else if self.has_active_gesture()
            && let Some(instance) = self.active_gesture_surface
            && let Some(handle) = self
                .windows
                .windows
                .get(&instance)
                .map(|record| record.handle)
        {
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ =
                        workspace.update(cx, |ws, _| ws.claim_gesture_pointer(instance, window));
                });
            });
        }
    }

    pub(crate) fn resize_hover(&self, instance: SurfaceInstance) -> Option<&ActiveResizeTarget> {
        let hover = self.resize_hover.as_ref()?;
        (hover.instance == instance && hover.timer.is_none()).then_some(&hover.target)
    }

    pub(crate) fn resize_hover_target(
        &self,
        instance: SurfaceInstance,
    ) -> Option<&ActiveResizeTarget> {
        let hover = self.resize_hover.as_ref()?;
        (hover.instance == instance).then_some(&hover.target)
    }

    fn update_resize_hover(
        &mut self,
        instance: SurfaceInstance,
        target: Option<ActiveResizeTarget>,
        cx: &mut Context<Self>,
    ) {
        if self
            .resize_hover
            .as_ref()
            .map(|hover| (hover.instance, &hover.target))
            == target.as_ref().map(|target| (instance, target))
        {
            return;
        }
        let was_revealed = self
            .resize_hover
            .as_ref()
            .is_some_and(|hover| hover.timer.is_none());
        self.resize_hover = target.map(|target| {
            let expected = target.clone();
            let timer = cx.background_executor().timer(RESIZE_HOVER_DELAY);
            let task = cx.spawn(async move |ws, cx| {
                timer.await;
                let _ = ws.update(cx, |ws, cx| {
                    if ws.live_surface_instance(instance)
                        && let Some(hover) = &mut ws.resize_hover
                        && hover.instance == instance
                        && hover.target == expected
                    {
                        hover.timer = None;
                        cx.notify();
                    }
                });
            });
            ResizeHover {
                instance,
                target,
                timer: Some(task),
            }
        });
        if was_revealed {
            cx.notify();
        }
    }

    pub(crate) fn clear_resize_hover(&mut self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        if self
            .resize_hover
            .as_ref()
            .is_some_and(|hover| hover.instance == instance)
        {
            self.update_resize_hover(instance, None, cx);
        }
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.dockspace.is_resizing()
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.dockspace.is_dragging()
    }

    pub(crate) fn record_surface_hitboxes(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
        drop_hitboxes: Vec<Hitbox>,
        bars: Vec<MeasuredTabBar>,
    ) {
        if self.matches_window(instance, window)
            && let Some(record) = self.windows.windows.get_mut(&instance)
        {
            record.drop_hitboxes = drop_hitboxes;
            self.measured_tab_bars.insert(instance.surface, bars);
        }
    }

    pub(crate) fn handle_window_deactivated(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.matches_window(instance, window) {
            self.clear_resize_hover(instance, cx);
            if self
                .tab_body_click
                .is_some_and(|(surface, ..)| surface == instance.surface)
            {
                self.tab_body_click = None;
            }
            if self.active_gesture_surface == Some(instance) {
                self.cancel_active_gestures(cx);
            }
        }
    }

    pub(crate) fn solve_for_prepaint(
        &mut self,
        instance: SurfaceInstance,
        element_bounds: Bounds<Pixels>,
        focus_scope: Option<&FocusHandle>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<SurfaceLayout, DockError> {
        let surface = instance.surface;
        let record = self
            .register_from_window(instance, window)
            .ok_or(DockError::UnknownSurface(surface))?;
        record.element_bounds = element_bounds;
        record.focus_scope = focus_scope.cloned();
        if self.update_direction(component_direction(cx)) {
            self.sync_and_notify(cx);
        }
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
            self.clear_gesture_state();
            self.sync_gesture_capture(cx);
        }

        let logical_bounds = LogicalRect::new(
            0.0,
            0.0,
            f64::from(element_bounds.size.width).max(0.0),
            f64::from(element_bounds.size.height).max(0.0),
        )
        .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 1.0, 1.0).expect("valid"));

        let mut solved = self.solve_surface_frame(surface, logical_bounds, cx)?;
        if !self.has_active_gesture() && self.recover_floating_titlebars(&solved)? {
            // The first solve records the new viewport for the core's floating clamp. Paint
            // the corrected positions in this frame so the titlebars are immediately usable.
            #[cfg(feature = "motion")]
            self.dockspace.settle_surface_motion(surface);
            solved = self.solve_surface_frame(surface, logical_bounds, cx)?;
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = workspace.update(cx, Self::sync_and_notify);
            });
        }
        solved
            .contained
            .retain(|frame| !self.is_dragged_floating(frame.id));
        if let Some(mut overlay) = solved.overlay.take() {
            clip_unreachable_guides(&mut overlay, &solved);
            solved.overlay = Some(overlay);
        }

        self.last_layouts.insert(surface, solved.clone());
        if let Some(focus) = self.focused_nodes.get_mut(&surface) {
            if self.dockspace.active_drag_source().is_none() {
                focus.node = focus
                    .node
                    .filter(|&node| focus_node_is_visible(&solved, node));
            }
            focus.handles.retain(|owner, _| match *owner {
                FocusOwner::Pane(item) => solved
                    .all_panes()
                    .any(|pane| pane.item == item && has_focus_area(pane.clip_bounds)),
                FocusOwner::TabBar(node) => solved
                    .all_tabs()
                    .any(|tabs| tabs.node == node && tabs.header_bounds.is_some()),
            });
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

    fn solve_surface_frame(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        cx: &App,
    ) -> Result<SurfaceLayout, DockError> {
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        #[cfg(feature = "motion")]
        let motion = (self.motion_settings.mode != MotionMode::Off)
            .then(|| self.effective_motion_preference(cx))
            .filter(|preference| match preference {
                MotionPreference::Full => true,
                MotionPreference::Reduced => false,
                MotionPreference::Unknown => !self.motion_settings.unknown_prefers_reduced_motion,
            })
            .map(|preference| MotionFrame {
                now: self.now(cx),
                settings: self.motion_settings,
                preference,
            });
        #[cfg(feature = "motion")]
        let mut solved = self.dockspace.solve_frame_animated(
            surface,
            bounds,
            self.direction,
            &metrics,
            motion,
        )?;
        #[cfg(not(feature = "motion"))]
        let mut solved = self
            .dockspace
            .solve_frame(surface, bounds, self.direction, &metrics)?;
        if let Some(overlay) = &mut solved.overlay {
            #[cfg(feature = "motion")]
            if self.motion_settings.mode == MotionMode::Off {
                overlay.hovered_tab_dwell = None;
                return Ok(solved);
            }
            #[cfg(feature = "motion")]
            let snap_dwell = motion.is_none();
            #[cfg(not(feature = "motion"))]
            let snap_dwell = true;
            if snap_dwell && let Some(dwell) = &mut overlay.hovered_tab_dwell {
                dwell.progress = 1.0;
            }
        }
        Ok(solved)
    }

    fn recover_floating_titlebars(&mut self, frame: &SurfaceLayout) -> Result<bool, DockError> {
        let viewport = frame.bounds;
        if !has_focus_area(viewport) {
            return Ok(false);
        }
        let mut changed = false;
        for floating in &frame.contained {
            let outer = floating.outer_bounds;
            let title = floating.title_bounds;
            if title.width() <= 0.0 || title.height() <= 0.0 {
                continue;
            }
            let grab_width = 32.0_f64.min(title.width()).min(viewport.width() * 0.5);
            let title_offset = title.max().y() - outer.y();
            let bottom = (viewport.max().y() - title_offset).max(viewport.y());
            if (viewport.y()..=bottom).contains(&outer.y())
                && title
                    .intersect(viewport)
                    .is_some_and(|r| r.width() >= grab_width)
            {
                continue;
            }
            self.dockspace.set_floating_bounds(
                frame.surface,
                floating.id,
                LogicalRect::new(
                    outer.x(),
                    outer.y().clamp(viewport.y(), bottom),
                    outer.width(),
                    outer.height(),
                )?,
            )?;
            changed |= self.dockspace.floating_bounds(frame.surface, floating.id) != Some(outer);
        }
        Ok(changed)
    }

    pub(crate) fn equalize_splitters(
        &mut self,
        surface: SurfaceId,
        splitters: impl IntoIterator<Item = SplitterId>,
        cx: &mut Context<Self>,
    ) {
        let (bounds, _) = self.surface_logical_bounds(surface);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        for splitter in splitters {
            let _ = self.dockspace.adjust_splitter(
                surface,
                splitter,
                SplitterAdjustment::Equalize { all: false },
                bounds,
                self.direction,
                &metrics,
            );
        }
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
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_junction_resize(surface, junction, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = self.current_surface_instance(surface);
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
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_edge_dock_resize(surface, side, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.active_gesture_surface = self.current_surface_instance(surface);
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
            self.active_gesture_surface = self.current_surface_instance(surface);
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
        instance: SurfaceInstance,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        resize_hover: Option<ActiveResizeTarget>,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let surface = instance.surface;
        self.last_pointer_state = Some((instance, window_pos));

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
                detached: self.live_preview_mount.as_ref(),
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
                if let Ok(source_surface) =
                    self.dockspace
                        .begin_drag(pending.source, grab_offset, Some(size))
                {
                    self.active_gesture_surface = self.current_surface_instance(source_surface);
                    self.active_floating_move = None;
                    self.active_resize_cursor = None;
                } else {
                    self.clear_gesture_state();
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

        self.update_resize_hover(instance, resize_hover, cx);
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
        let Some((instance, window_pos)) = self.last_pointer_state else {
            return;
        };
        if instance.surface != surface || !self.matches_window(instance, window) {
            return;
        }
        let surface_unoccluded = self.window_record(surface).is_some_and(|rec| {
            rec.drop_hitboxes
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(window_pos, window))
        });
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
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let (grab_offset, size) =
            self.drag_geometry_for_source(surface, DragSource::Floating(floating), local);
        if let Ok(source_surface) = self
            .dockspace
            .transition_floating_move_to_drag(grab_offset, Some(size))
        {
            self.active_floating_move = None;
            self.active_resize_cursor = None;
            self.active_drag_title = self.title_for_floating(floating, cx);
            self.active_gesture_surface = self.current_surface_instance(source_surface);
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
                detached: self.live_preview_mount.as_ref(),
            };
            let _ = self.dockspace.update_resize(local, &metrics);
            let _ = self.dockspace.commit_resize();
            self.clear_gesture_state();
            self.sync_and_notify(cx);
            return;
        }
        if self.dockspace.is_dragging() {
            let origin = self.active_gesture_surface.map(|instance| instance.surface);
            let updated = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            let moved = self
                .dockspace
                .active_drag_source()
                .map_or_else(Vec::new, |source| self.drag_source_items(source, origin));
            match updated.and_then(|_| self.dockspace.commit_drag()) {
                Ok(DragCommitOutcome::NoOp) => {}
                Ok(_) => {
                    if let Some((item, location)) = moved.into_iter().find_map(|item| {
                        let location = self.dockspace.item_location(item)?;
                        (Some(location.surface) != origin && location.active)
                            .then_some((item, location))
                    }) {
                        self.focused_nodes.entry(location.surface).or_default().node =
                            Some(location.node);
                        let _ = self.dockspace.activate_item(item);
                    }
                }
                Err(_) => {
                    self.dockspace.cancel_drag();
                }
            }
        }
        self.clear_gesture_state();
        self.sync_and_notify(cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_drag_update(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut App,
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
        let tab_slot = target
            .filter(|_| !drag_modifiers.suppress_docking)
            .and_then(|(surface, pos)| self.tab_slot_at(surface, pos));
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
            detached: self.live_preview_mount.as_ref(),
        };
        let result = self.dockspace.update_drag(&update, &metrics);
        if let Ok(status) = &result
            && let Some(DragTarget::TabGap {
                surface, tabs_node, ..
            }) = status.target
            && let Some((_, pos)) = target.filter(|(target_surface, _)| *target_surface == surface)
        {
            self.auto_scroll_tab_bar_at(surface, tabs_node, pos);
        }
        self.drag_pointer =
            target.map(|(surface, pos)| (surface, point(px(pos.x() as f32), px(pos.y() as f32))));
        // Wave A reports a target whenever the surface overlay allows the drop. Keeping this
        // independently of the pill position also covers releasing over occluding host chrome.
        self.drag_drop_allowed = result.as_ref().is_ok_and(|status| status.target.is_some());
        result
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
        if !self.desktop_drag_enabled {
            return None;
        }
        #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            return sampler();
        }
        #[cfg(feature = "native-multiview")]
        {
            let snapshots = self.windows.snapshot_for_drag(|instance| {
                self.live_surface_instance(instance).then(|| {
                    self.dockspace.surface_kind(instance.surface) == Some(SurfaceKind::Provisional)
                })
            });
            sample_desktop_drag(&snapshots, window, cx)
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
        let Some(instance) = self.current_surface_instance(surface) else {
            return false;
        };
        let (_, origin) = self.surface_logical_bounds(surface);
        let pos = point(
            origin.x + px(local.x() as f32),
            origin.y + px(local.y() as f32),
        );
        self.surface_hit_at(instance, pos, Some(window), cx) == Some(true)
    }

    fn surface_hit_at(
        &self,
        instance: SurfaceInstance,
        pos: Point<Pixels>,
        current: Option<&Window>,
        cx: &mut App,
    ) -> Option<bool> {
        if !self.live_surface_instance(instance) {
            return Some(false);
        }
        let record = self.windows.windows.get(&instance)?;
        let hit = |window: &Window| {
            record
                .drop_hitboxes
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window))
        };
        if let Some(window) = current.filter(|window| self.matches_window(instance, window)) {
            Some(hit(window))
        } else {
            record.handle.update(cx, |_, window, _| hit(window)).ok()
        }
    }

    fn tab_slot_at(&self, surface: SurfaceId, local: LogicalPoint) -> Option<TabDropSlot> {
        let floating = self
            .last_layouts
            .get(&surface)?
            .contained
            .iter()
            .rev()
            .find(|frame| !self.is_dragged_floating(frame.id) && frame.clip_bounds.contains(local))
            .map(|frame| frame.id);
        resolve_tab_slot_in_bars(
            surface,
            local,
            floating,
            self.measured_tab_bars.get(&surface)?,
        )
    }

    fn is_dragged_floating(&self, floating: FloatingId) -> bool {
        self.dockspace.active_drag_source() == Some(DragSource::Floating(floating))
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
                    ws.resample_dwell_targets(cx);
                    ws.dockspace.poll_timers(ws.now(cx));
                    ws.sync_and_notify(cx);
                });
            });
            (deadline, task)
        });
    }

    fn resample_dwell_targets(&mut self, cx: &mut App) {
        if self.dockspace.is_dragging()
            && let Some((instance, position)) = self.last_pointer_state
        {
            let handle = self
                .window_record(instance.surface)
                .map(|record| record.handle);
            let sampled = self.live_surface_instance(instance)
                && handle.is_some_and(|handle| {
                    handle
                        .update(cx, |_, window, cx| {
                            if self.gesture_capture_lost(instance, window) {
                                self.cancel_gestures();
                                return;
                            }
                            let hit = self.surface_hit_at(instance, position, Some(window), cx)
                                == Some(true);
                            let _ = self.dispatch_drag_update(
                                instance.surface,
                                position,
                                window.modifiers(),
                                hit,
                                window,
                                cx,
                            );
                        })
                        .is_ok()
                });
            if !sampled {
                self.dockspace.cancel_drag();
                self.clear_gesture_state();
            }
        }
        if let Some(pointer) = self.external_drag_pointer {
            let hit =
                self.surface_hit_at(pointer.instance, pointer.position, None, cx) == Some(true);
            let _ = self.refresh_external_drag(pointer, hit, cx);
        }
    }

    fn surface_logical_bounds(&self, surface: SurfaceId) -> (LogicalRect, Point<Pixels>) {
        if let Some(rec) = self.window_record(surface) {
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
                    return self
                        .detached_panel_title(pane.item)
                        .unwrap_or_else(|| panel.title_text(cx));
                }
            }
        }
        SharedString::from(format!("Floating #{}", floating.get()))
    }

    /// Publishes semantic events and queues window effects against their exact surface instance.
    fn sync_and_notify(&mut self, cx: &mut Context<Self>) {
        if self.has_active_gesture() {
            self.resize_hover = None;
        }
        self.sync_gesture_capture(cx);
        self.schedule_hover_timer(cx);
        let effects = self.dockspace.drain_effects();
        self.queue_window_effects(effects, cx);
        for event in self.dockspace.drain_events() {
            if let DockEvent::ViewportPlacementChanged { surface, placement } = event {
                self.record_placement_event(surface, placement, cx);
            }
            cx.emit(event);
        }
        cx.notify();

        if self.windows.windows.len() > 1 {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(ws) = weak.upgrade() {
                    let handles: Vec<_> = ws
                        .read(cx)
                        .windows
                        .windows
                        .iter()
                        .filter(|(instance, _)| ws.read(cx).live_surface_instance(**instance))
                        .map(|(_, record)| record.handle)
                        .collect();
                    for handle in handles {
                        let _ = handle.update(cx, |_, window, _| window.refresh());
                    }
                }
            });
        }
    }
}

fn clip_unreachable_guides(overlay: &mut SolvedOverlay, layout: &SurfaceLayout) {
    overlay.guide_clusters.retain_mut(|cluster| {
        let covering_frames = layout
            .contained
            .iter()
            .rev()
            .take_while(|frame| Some(frame.root) != cluster.root);
        let layout_tab_content = match cluster.scope {
            GuideClusterScope::LocalNode(node) => layout
                .all_tabs()
                .find(|tabs| tabs.node == node && matches!(tabs.selected, Some(TabKey::Layout(_))))
                .map(|tabs| tabs.content_bounds),
            _ => None,
        };
        // Moving into the child layout or a higher float changes the drop target's owner.
        cluster.buttons.retain(|button| {
            layout_tab_content.is_none_or(|content| button.bounds.intersect(content).is_none())
                && covering_frames
                    .clone()
                    .all(|frame| button.bounds.intersect(frame.clip_bounds).is_none())
        });
        !cluster.buttons.is_empty()
    });
}

fn component_direction(cx: &App) -> LayoutDirection {
    if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    }
}

fn has_focus_area(rect: LogicalRect) -> bool {
    rect.width() > 0.5 && rect.height() > 0.5
}

fn focus_node_is_visible(layout: &SurfaceLayout, node: NodeId) -> bool {
    layout.all_tabs().any(|tabs| {
        tabs.node == node
            && (has_focus_area(tabs.content_clip)
                || tabs
                    .header_bounds
                    .and_then(|header| header.intersect(layout.bounds))
                    .is_some_and(has_focus_area))
    }) || layout
        .all_panes()
        .any(|pane| pane.node == node && has_focus_area(pane.clip_bounds))
}

pub(crate) const fn tab_close_scope(key: TabKey) -> CloseScope {
    match key {
        TabKey::Item(item) => CloseScope::Item(item),
        TabKey::Layout(node) => CloseScope::Node(node),
    }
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
