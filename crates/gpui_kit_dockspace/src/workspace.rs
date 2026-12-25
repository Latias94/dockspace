//! Central GPUI [`DockWorkspace`] entity coordinating `dockspace` core, panels, and multi-window surfaces.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
use dockspace::DesktopDragInput;
#[cfg(feature = "test-support")]
use dockspace::ViewportPlacement;
use dockspace::{
    ActiveResizeTarget, ChromeInsets, ClosePlan, ContainerChromeQuery, DockError, DockEvent,
    DockLayout, DockPolicy, Dockspace, DragModifiers, DragStatus, ExternalDropTarget,
    FloatingChromeQuery, FloatingId, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics,
    LogicalRect, MAIN_SURFACE, NodeId, PaneSizing, SolveBuffers, SurfaceHitOwner, SurfaceId,
    SurfaceKind, SurfaceLayout, TabDropSlot, TabKey, WorkspaceInstanceId,
};
#[cfg(feature = "motion")]
use dockspace::{MotionFrame, MotionMode, MotionPreference, MotionSettings};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, CursorStyle, Entity, EventEmitter,
    FocusHandle, HitboxId, Pixels, Point, ScrollHandle, SharedString, Subscription, Task, Window,
};

use crate::panel::DockPanelHandle;
use crate::skin::{DockChromeSkin, GpuiKitDockSkin};
use dockspace_host::SurfaceUnzoomFallbackPolicy;
use dockspace_host::close::{
    CloseConflictPolicy, CloseCoordinator, ExplicitMainRootClosePolicy, PopOutCloseBehavior,
};
use dockspace_host::gesture::GestureCoordinator;
use dockspace_host::session::{HostSession, ReconcilePlan, SessionState};
use dockspace_host::timing::{DEFAULT_HOVER_REVEAL_DELAY, HoverRevealTimer};

mod close;
mod drag_targets;
mod focus;
mod gestures;
mod mutations;
mod primary_close;
#[path = "surface_windows.rs"]
mod surface_windows;
mod tab_bars;
mod tab_context_menu;
mod tab_press;

use dockspace_host::press::PressTracker;
use drag_targets::clip_unreachable_guides;
pub(crate) use focus::FocusOwner;
use focus::{SurfaceFocus, has_focus_area};
use primary_close::PrimaryClose;
pub use surface_windows::PopOutWindowCustomizer;
pub(crate) use surface_windows::SurfaceInstance;
use surface_windows::{LivePreviewMount, SurfaceWindowState};
pub(crate) use tab_bars::MeasuredTabBar;
use tab_context_menu::TabContextMenu;
use tab_press::PressTarget;
pub(crate) use tab_press::TabPressPart;

struct ResizeHover {
    timer: HoverRevealTimer<(SurfaceInstance, ActiveResizeTarget)>,
    hovered: Option<(SurfaceInstance, ActiveResizeTarget)>,
    wake: Option<(Duration, Task<()>)>,
}

impl ResizeHover {
    const fn new() -> Self {
        Self {
            timer: HoverRevealTimer::new(DEFAULT_HOVER_REVEAL_DELAY),
            hovered: None,
            wake: None,
        }
    }

    fn reset(&mut self) -> bool {
        self.wake = None;
        self.hovered = None;
        self.timer.reset()
    }

    fn hovered_instance(&self) -> Option<SurfaceInstance> {
        self.hovered.as_ref().map(|(instance, _)| *instance)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct ExternalDragPointer {
    instance: SurfaceInstance,
    position: Point<Pixels>,
    tab_slot: Option<TabDropSlot>,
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
        let raw = self.skin.chrome_insets_for(query, config, self.cx);
        let finite = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
        ChromeInsets {
            header_height: finite(raw.header_height),
            top: finite(raw.top),
            bottom: finite(raw.bottom),
            left: finite(raw.left),
            right: finite(raw.right),
        }
    }

    fn floating_title_height(&self, query: FloatingChromeQuery<'_>, config: &LayoutConfig) -> f64 {
        let h = f64::from(self.skin.floating_title_bar_height_for(query, self.cx));
        if h.is_finite() {
            h.max(0.0)
        } else {
            config.floating_title_height.max(0.0)
        }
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

/// Callback invoked when the user activates the built-in headerless Restore/Unzoom fallback control.
///
/// Always invoked outside any [`DockWorkspace`] entity borrow so hosts can synchronize their own
/// maximize/zen/narrow-window state machines and optionally call `DockWorkspace::unzoom`.
pub type SurfaceUnzoomHandler = Rc<dyn Fn(SurfaceId, &mut Window, &mut App)>;

#[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
type DesktopDragSampler = Box<dyn FnMut() -> Option<DesktopDragInput>>;

/// Shared GPUI entity owning a `dockspace` workspace, registered [`DockPanel`](crate::DockPanel) views,
/// chrome skin, active gestures, and all open OS windows (main + pop-outs).
pub struct DockWorkspace {
    session: SessionState,
    bound_workspace: WorkspaceInstanceId,
    primary: SurfaceId,
    dockspace: Dockspace,
    panels: Rc<BTreeMap<ItemId, DockPanelHandle>>,
    skin: Arc<dyn DockChromeSkin>,
    direction: LayoutDirection,
    docking_with_shift: bool,
    desktop_drag_enabled: bool,
    epoch: Instant,
    scroll_demand: dockspace_host::timing::FrameDemand,
    scroll_sample: Option<(NodeId, Duration)>,
    hover_timer: Option<(Duration, Task<()>)>,
    #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
    desktop_drag_sampler: Option<DesktopDragSampler>,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference_override: Option<MotionPreference>,
    surface_windows: BTreeMap<SurfaceId, SurfaceWindowState>,
    next_surface_instance: u64,
    close: CloseCoordinator,
    gestures: GestureCoordinator,
    live_preview_mount: Option<LivePreviewMount>,
    solve_buffers: BTreeMap<SurfaceId, SolveBuffers>,
    last_layouts: BTreeMap<SurfaceId, Rc<SurfaceLayout>>,
    surface_geometries: BTreeMap<SurfaceId, (Bounds<Pixels>, f32)>,
    measured_tab_bars: BTreeMap<SurfaceId, Vec<MeasuredTabBar>>,
    focused_nodes: BTreeMap<SurfaceId, SurfaceFocus>,
    hovered_tab: Option<(SurfaceInstance, NodeId, TabKey)>,
    tab_scroll_handles: BTreeMap<NodeId, ScrollHandle>,
    rtl_initial_reveal: BTreeMap<NodeId, TabKey>,
    presses: PressTracker<PressTarget>,
    tab_context_menu: Option<TabContextMenu>,
    active_gesture_surface: Option<SurfaceInstance>,
    gesture_capture: Option<(SurfaceInstance, AnyWindowHandle, HitboxId)>,
    active_floating_move: Option<(SurfaceId, FloatingId)>,
    active_resize_cursor: Option<CursorStyle>,
    active_drag_title: SharedString,
    active_drag_modifiers: DragModifiers,
    active_drag_status: Option<DragStatus>,
    drag_pointer: Option<(SurfaceId, Point<Pixels>)>,
    last_pointer_state: Option<(SurfaceInstance, Point<Pixels>)>,
    resize_hover: ResizeHover,
    close_plan_handler: Option<ClosePlanHandler>,
    primary_close: Option<PrimaryClose>,
    external_drop_handler: Option<ExternalDropHandler>,
    external_drag_pointer: Option<ExternalDragPointer>,
    external_drop_allowed: bool,
    layout_solved_handler: Option<LayoutSolvedHandler>,
    pop_out_window_customizer: PopOutWindowCustomizer,
    surface_open_error_handler: Option<SurfaceOpenErrorHandler>,
    surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy,
    surface_unzoom_handler: Option<SurfaceUnzoomHandler>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DockEvent> for DockWorkspace {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PanelBinding {
    item: ItemId,
    generation: Option<u64>,
    entity: Option<gpui::EntityId>,
}

impl DockWorkspace {
    pub(crate) fn panel_binding(&self, item: ItemId) -> PanelBinding {
        PanelBinding {
            item,
            generation: self.dockspace.item_generation(item),
            entity: self.panels.get(&item).map(|panel| panel.view().entity_id()),
        }
    }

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
                        read.instance_for_window(window_id)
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
                    if let Some(instance) = ws.read(cx).instance_for_window(window_id) {
                        let mods = window.modifiers();
                        ws.update(cx, |ws, cx| {
                            ws.handle_modifiers_changed(instance.surface(), mods, window, cx);
                        });
                    }
                } else if is_active_drag_or_resize {
                    cx.stop_propagation();
                }
            });

            Self {
                session: SessionState::new(&dockspace),
                bound_workspace: dockspace.instance_id(),
                primary: dockspace.primary_surface(),
                dockspace,
                panels: Rc::new(BTreeMap::new()),
                skin: Arc::new(GpuiKitDockSkin::default()),
                direction: component_direction(cx),
                docking_with_shift: false,
                desktop_drag_enabled: true,
                epoch: cx.background_executor().now(),
                scroll_demand: dockspace_host::timing::FrameDemand::default(),
                scroll_sample: None,
                hover_timer: None,
                #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
                desktop_drag_sampler: None,
                #[cfg(feature = "motion")]
                motion_settings: MotionSettings::default(),
                #[cfg(feature = "motion")]
                motion_preference_override: None,
                surface_windows: BTreeMap::new(),
                next_surface_instance: 1,
                close: CloseCoordinator::new(
                    PopOutCloseBehavior::CloseWithMain,
                    CloseConflictPolicy::BlockAll,
                    ExplicitMainRootClosePolicy::Allow,
                ),
                gestures: GestureCoordinator::default(),
                live_preview_mount: None,
                solve_buffers: BTreeMap::new(),
                last_layouts: BTreeMap::new(),
                surface_geometries: BTreeMap::new(),
                measured_tab_bars: BTreeMap::new(),
                focused_nodes: BTreeMap::new(),
                hovered_tab: None,
                tab_scroll_handles: BTreeMap::new(),
                rtl_initial_reveal: BTreeMap::new(),
                presses: tab_press::tracker(),
                tab_context_menu: None,
                active_gesture_surface: None,
                gesture_capture: None,
                active_floating_move: None,
                active_resize_cursor: None,
                active_drag_title: SharedString::default(),
                active_drag_modifiers: DragModifiers::default(),
                active_drag_status: None,
                drag_pointer: None,
                last_pointer_state: None,
                resize_hover: ResizeHover::new(),
                close_plan_handler: None,
                primary_close: None,
                external_drop_handler: None,
                external_drag_pointer: None,
                external_drop_allowed: false,
                layout_solved_handler: None,
                pop_out_window_customizer: PopOutWindowCustomizer::default(),
                surface_open_error_handler: None,
                surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy::Builtin,
                surface_unzoom_handler: None,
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

    pub(crate) fn panel_snapshot(&self) -> Rc<BTreeMap<ItemId, DockPanelHandle>> {
        Rc::clone(&self.panels)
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

    /// Returns the active [`SurfaceUnzoomFallbackPolicy`] controlling the automatic corner
    /// Restore/Unzoom button shown when a surface is zoomed without any visible tab headers.
    #[must_use]
    pub const fn surface_unzoom_fallback_policy(&self) -> SurfaceUnzoomFallbackPolicy {
        self.surface_unzoom_fallback_policy
    }

    /// Sets how this workspace handles headerless zoomed surfaces
    /// (`layout.needs_surface_unzoom_fallback()`).
    ///
    /// Use [`SurfaceUnzoomFallbackPolicy::HostManaged`] when the host renders its own exit-zoom
    /// or top-right toolbar affordance and does not want the adapter to mount a built-in button.
    pub fn set_surface_unzoom_fallback_policy(
        &mut self,
        policy: SurfaceUnzoomFallbackPolicy,
        cx: &mut Context<Self>,
    ) {
        if self.surface_unzoom_fallback_policy != policy {
            self.surface_unzoom_fallback_policy = policy;
            self.sync_and_notify(cx);
        }
    }

    /// Installs a custom click handler invoked instead of calling `DockWorkspace::unzoom` directly
    /// when the built-in headerless Restore/Unzoom fallback control is activated.
    ///
    /// Always invoked outside any [`DockWorkspace`] entity borrow so the callback can drive the
    /// host's own maximize/narrow-window state machine and call `ws.unzoom(surface, cx)` safely.
    pub fn on_surface_unzoom(
        &mut self,
        handler: impl Fn(SurfaceId, &mut Window, &mut App) + 'static,
    ) {
        self.surface_unzoom_handler = Some(Rc::new(handler));
    }

    /// Removes any custom [`Self::on_surface_unzoom`] handler, restoring the default `unzoom` action.
    pub fn clear_surface_unzoom_handler(&mut self) {
        self.surface_unzoom_handler = None;
    }

    pub(crate) fn surface_unzoom_handler(&self) -> Option<SurfaceUnzoomHandler> {
        self.surface_unzoom_handler.clone()
    }

    /// Window-coordinate bounds currently reserved by the built-in headerless Restore/Unzoom
    /// fallback control on `surface`, if one is mounted this frame.
    ///
    /// Hosts can subtract or avoid this rectangle when positioning their own corner overlays.
    #[must_use]
    pub fn surface_unzoom_fallback_bounds(&self, surface: SurfaceId) -> Option<Bounds<Pixels>> {
        let rect = self
            .last_layout(surface)?
            .surface_unzoom_fallback_bounds()?;
        let origin = self.surface_origin(surface)?;
        Some(crate::multiview_bridge::logical_to_bounds(rect, origin))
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

    /// Returns the provisional surface ID associated with the current tear-off window.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn provisional_surface_id(&self) -> Option<SurfaceId> {
        let (handle, _, _) = self.ghost_window_state()?;
        Some(self.instance_for_window(handle.window_id())?.surface())
    }

    /// Returns the most recent programmatic placement sent to the current window instance.
    /// This diagnostic includes size-only writes. It does not confirm an OS move.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn last_applied_surface_placement(&self, surface: SurfaceId) -> Option<ViewportPlacement> {
        self.applied_placement(surface)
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

    /// Replaces the controller and reconciles mounted windows with the new layout.
    /// The replacement must have the same primary surface ID.
    pub fn replace_dockspace(
        &mut self,
        dockspace: Dockspace,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        if dockspace.primary_surface() != self.primary {
            return Err(DockError::InvalidLayout(
                "primary surface id does not match workspace main surface",
            ));
        }
        // The caller can take the bound controller with mem::replace and then
        // reinstall it. Cancel the batch on its owner, never on the placeholder.
        if self.dockspace.instance_id() == self.bound_workspace {
            self.cancel_primary_close();
        }
        self.dockspace = dockspace;
        self.begin_host_session(cx);
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Returns the current host session for lifecycle tests.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn host_session(&self) -> u64 {
        self.session.session().generation()
    }

    pub(super) fn current_session(&self) -> HostSession {
        self.session.session()
    }

    fn core_is_current(&self) -> bool {
        self.session.is_current(&self.dockspace)
    }

    pub(crate) fn ensure_bound_core(&mut self, cx: &mut Context<Self>) {
        if !self.core_is_current() {
            self.sync_and_notify(cx);
        }
    }

    /// Returns the latest solved [`SurfaceLayout`] for `surface` while its session is current
    /// and the owning window has not started closing.
    #[must_use]
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        if !self.core_is_current()
            || self
                .surface_windows
                .get(&surface)
                .is_some_and(|s| s.closing)
        {
            return None;
        }
        self.last_layouts.get(&surface).map(Rc::as_ref)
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

    /// Flushes any pending [`DockEvent`]s and [`DockEffect`](dockspace::DockEffect)s and notifies views.
    pub fn flush_effects(&mut self, cx: &mut Context<Self>) {
        self.sync_and_notify(cx);
    }

    pub(crate) fn can_dock_surface_back(&self, surface: SurfaceId) -> bool {
        self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut)
            && self.has_live_primary_window()
            && dockspace_host::actions::DockAction::DockPopOutBack(surface)
                .eligible(&self.dockspace, None)
    }

    fn solve_corner(
        &self,
        layout: &SurfaceLayout,
        cx: &App,
    ) -> Option<dockspace_chrome::SolvedSurfaceFallback> {
        let restore = self.surface_unzoom_fallback_policy == SurfaceUnzoomFallbackPolicy::Builtin
            && layout.needs_surface_unzoom_fallback();
        let back = self.can_dock_surface_back(layout.surface)
            && !layout.has_visible_non_floating_tab_header();
        if !restore && !back {
            return None;
        }
        let (width, height, margin) = self.skin.surface_unzoom_fallback_metrics(cx);
        let mut fallback = dockspace_chrome::SolvedSurfaceFallback::solve(
            layout,
            height.into(),
            width.into(),
            22.,
            back,
            restore,
        )?;
        // Keep the skin's inset, reducing it before sacrificing either action.
        let main = layout.main_bounds;
        let margin = f64::from(margin).max(0.);
        let dx = margin.min((main.width() - fallback.pill_bounds.width()).max(0.));
        let dx = if layout.direction == LayoutDirection::Rtl {
            dx
        } else {
            -dx
        };
        let dy = margin.min((main.height() - fallback.pill_bounds.height()).max(0.));
        for rect in [&mut fallback.unzoom_bounds, &mut fallback.dock_back_bounds]
            .into_iter()
            .flatten()
        {
            *rect = rect.translate(dx, dy).ok()?;
        }
        Some(fallback)
    }

    pub(crate) fn solve_for_prepaint(
        &mut self,
        instance: SurfaceInstance,
        element_bounds: Bounds<Pixels>,
        focus_scope: Option<&FocusHandle>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(Rc<SurfaceLayout>, Option<LogicalRect>), DockError> {
        let surface = instance.surface();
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

        let mut solved = match self.solve_surface_frame(surface, logical_bounds, cx) {
            Ok(solved) => solved,
            Err(err) => {
                self.measured_tab_bars.remove(&surface);
                return Err(err);
            }
        };
        // Core already projects titlebars into padded_bounds. Committing that temporary
        // projection here would overwrite the float's work rect during a window shrink.
        solved
            .contained
            .retain(|frame| !self.is_dragged_floating(frame.id));
        if let Some(mut overlay) = solved.overlay.take() {
            clip_unreachable_guides(&mut overlay, &solved, self.dockspace.active_drag_source());
            solved.overlay = Some(overlay);
        }
        let fallback = self.solve_corner(&solved, cx);
        solved.set_surface_unzoom_fallback_bounds(fallback.as_ref().and_then(|f| f.unzoom_bounds));
        let dock_back = fallback.and_then(|f| f.dock_back_bounds);

        let solved = Rc::new(solved);
        self.last_layouts.insert(surface, Rc::clone(&solved));
        self.prune_focus_for_layout(surface, &solved);
        self.resume_pending_focus(instance, cx);
        // Keep scroll handle map pruned to live tab containers across surfaces.
        if self.tab_scroll_handles.len() > 64 {
            dockspace_host::windows::prune_node_map(&self.dockspace, &mut self.tab_scroll_handles);
            dockspace_host::windows::prune_node_map(&self.dockspace, &mut self.rtl_initial_reveal);
        }
        if self.solve_buffers.len() > 8 {
            dockspace_host::windows::prune_surface_map(&self.dockspace, &mut self.solve_buffers);
        }
        if let Some(handler) = &self.layout_solved_handler {
            handler(surface, &solved, element_bounds);
        }
        Ok((solved, dock_back))
    }

    pub(crate) fn hit_owner_at(
        &self,
        surface: SurfaceId,
        position: Point<Pixels>,
    ) -> Option<SurfaceHitOwner> {
        let local =
            crate::multiview_bridge::point_to_logical(position, self.surface_origin(surface)?);
        self.last_layout(surface)?.topmost_hit_owner(local)
    }

    fn solve_surface_frame(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        cx: &App,
    ) -> Result<SurfaceLayout, DockError> {
        #[cfg(feature = "motion")]
        let motion = {
            let preference = self.effective_motion_preference(cx);
            self.dockspace
                .effective_motion_enabled(Some(self.motion_settings), preference)
                .then(|| MotionFrame {
                    now: self.now(cx),
                    settings: self.motion_settings,
                    preference,
                })
        };
        let buffers = self.solve_buffers.entry(surface).or_default();
        if let Some(prev) = self.last_layouts.remove(&surface).and_then(Rc::into_inner) {
            buffers.recycle_layout(prev);
        }
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        #[cfg(feature = "motion")]
        if let Some(frame) = motion {
            self.dockspace.solve_frame_animated_into(
                surface,
                bounds,
                self.direction,
                &metrics,
                frame,
                buffers,
            )?;
        } else {
            self.dockspace
                .solve_frame_into(surface, bounds, self.direction, &metrics, buffers)?;
        }
        #[cfg(not(feature = "motion"))]
        self.dockspace
            .solve_frame_into(surface, bounds, self.direction, &metrics, buffers)?;
        let mut solved = buffers
            .take_layout()
            .expect("solve_frame*_into populates output buffer on Ok");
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

    fn begin_host_session(&mut self, cx: &mut Context<Self>) {
        // Settle requests owned by a returning controller before rebinding its windows.
        self.close.cancel_detached_for(&mut self.dockspace);
        let slots = self.existing_window_slots();
        let ((), plan) = self
            .session
            .run_workspace_transition(&mut self.dockspace, &mut self.close, &slots, None, |_| {
                Ok::<(), std::convert::Infallible>(())
            })
            .expect("infallible host session install");
        self.finish_workspace_transition(plan, cx);
    }

    pub(super) fn finish_workspace_transition(
        &mut self,
        plan: ReconcilePlan<Option<AnyWindowHandle>>,
        cx: &mut Context<Self>,
    ) {
        self.primary = self.dockspace.primary_surface();
        self.bound_workspace = self.dockspace.instance_id();
        self.close.cancel_detached_for(&mut self.dockspace);
        self.primary_close = None;
        self.reset_interaction_state();
        self.sync_gesture_capture(cx);
        self.apply_reconcile_plan(plan, cx);
    }

    /// Publishes semantic events and queues window effects against their exact surface instance.
    fn sync_and_notify(&mut self, cx: &mut Context<Self>) {
        if !self.core_is_current() {
            self.begin_host_session(cx);
        }
        self.cancel_stale_primary_close();
        if self.has_active_gesture() {
            self.resize_hover.reset();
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

        if self.surface_windows.len() > 1 {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(ws) = weak.upgrade() {
                    let handles: Vec<_> = ws
                        .read(cx)
                        .window_records()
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

fn component_direction(cx: &App) -> LayoutDirection {
    if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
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
    focus::collect_occlusion_bounds(layout, origin)
}

/// Convenience helper returning the primary surface ID ([`MAIN_SURFACE`]).
#[must_use]
pub const fn main_surface() -> SurfaceId {
    MAIN_SURFACE
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{ClosePolicy, DockNode, DockSurface, RootId};
    use gpui::TestAppContext;

    #[gpui_kit::test]
    fn hover_leave_and_occlusion_require_the_original_mount(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let layout = DockLayout::single(
            DockNode::equal_split(
                dockspace::Axis::Horizontal,
                [DockNode::central_tabs([a]), DockNode::tabs([b])],
            )
            .unwrap(),
        );
        let ws = cx.update(|cx| DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap());
        let host = cx.add_window(|_, cx| crate::DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        host.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                let current = ws.current_surface_instance(MAIN_SURFACE).unwrap();
                let mut other = current;
                other.stamp.instance.1 += 1;
                let node = ws.dockspace.item_location(a).unwrap().node;
                ws.set_hovered_tab(current, node, a.into(), true, cx);
                assert!(!ws.matches_window(other, window));
                assert_eq!(ws.hovered_tab(other), None);
                ws.set_hovered_tab(other, node, a.into(), false, cx);
                assert_eq!(ws.hovered_tab(current), Some((node, a.into())));
                ws.set_hovered_tab(current, node, a.into(), false, cx);
                assert_eq!(ws.hovered_tab(current), None);
                assert_ne!(ws.occlusion_bounds(MAIN_SURFACE), Vec::new());
                let slot = ws.surface_windows.get_mut(&MAIN_SURFACE).unwrap();
                let record = slot.record.take().unwrap();
                assert!(ws.last_layout(MAIN_SURFACE).is_some());
                assert_eq!(ws.occlusion_bounds(MAIN_SURFACE), Vec::new());
                ws.surface_windows.get_mut(&MAIN_SURFACE).unwrap().record = Some(record);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn failed_reset_layout_keeps_pending_close_and_session_intact(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
        let ws = cx.update(|cx| DockWorkspace::new(layout, policy, cx).unwrap());
        let window =
            cx.add_window(|_, cx| crate::DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();

        window
            .update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    assert!(!ws.request_primary_window_close(window, cx));
                    let token = ws.pending_close_plans()[0].pending_items[0].token;
                    let session_before = ws.current_session();

                    let mut invalid = DockLayout::new([DockSurface::new(
                        SurfaceId::const_new::<99>(),
                        dockspace::DockRoot::new(
                            RootId::const_new::<1>(),
                            DockNode::central_tabs([item]),
                        ),
                    )])
                    .unwrap();
                    invalid.surfaces[0].id = SurfaceId::const_new::<99>();

                    assert!(matches!(
                        ws.reset_layout(invalid, cx),
                        Err(DockError::InvalidLayout(_))
                    ));
                    assert_eq!(ws.current_session(), session_before);
                    assert!(ws.dockspace().is_close_token_valid(token));
                });
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn external_drag_tracks_active_gesture_via_coordinator(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let ws = cx.update(|cx| DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap());
        let window =
            cx.add_window(|_, cx| crate::DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();

        window
            .update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    assert!(!ws.has_active_gesture());
                    let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
                    let pos = gpui::point(origin.x + gpui::px(80.0), origin.y + gpui::px(80.0));
                    let _ = ws
                        .update_external_drag(MAIN_SURFACE, pos, None, window, cx)
                        .unwrap();
                    assert!(ws.has_active_gesture());
                    assert!(ws.cancel_active_gestures(cx));
                    assert!(!ws.has_active_gesture());

                    let _ = ws
                        .update_external_drag(MAIN_SURFACE, pos, None, window, cx)
                        .unwrap();
                    assert!(ws.has_active_gesture());
                    let _ = ws.finish_external_drag(false, window, cx);
                    assert!(!ws.has_active_gesture());
                });
            })
            .unwrap();
    }
}
