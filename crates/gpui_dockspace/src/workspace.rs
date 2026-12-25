use dockspace_host::{
    SurfaceUnzoomFallbackPolicy,
    actions::TabCloseCandidates,
    close::{
        CloseAuthority, CloseConflictPolicy, CloseCoordinator, ExplicitMainRootClosePolicy,
        PopOutCloseBehavior,
    },
    gesture::GestureCoordinator,
    session::{ReconcilePlan, SessionState},
    windows::{prune_node_map, prune_surface_map},
};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::{Duration, Instant};

use dockspace::{
    ChromeInsets, CloseOutcome, ClosePlan, CloseScope, ContainerChromeKind, ContainerChromeQuery,
    DesktopDragInput, DockError, DockEvent, DockLayout, Dockspace, DragSource, FloatingChromeQuery,
    FloatingId, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect,
    NodeId, PaneSizing, SurfaceId, SurfaceKind, SurfaceLayout, TabKey, TabMemberInfo, TabSelection,
    ZoomTarget,
};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, EventEmitter, Pixels, Point, SharedString,
    Subscription, Task, WeakEntity, Window,
};

use crate::element::{FrameGeometry, Menu, intercept_menu_key};
use crate::multiview_bridge::{Stamp, WindowRegistry, WindowSlot, relative_pop_out};
use crate::{
    AnyDockPanel, DefaultGpuiDockSkin, DesiredPlacement, DockChromeMetrics, DockChromeSkin,
    DockPanel, DockSkinLabels, DockStyle, DockStylePatch, DockTheme, DockThemePatch,
    PopOutWindowCustomizer, ResolvedMetrics, SurfaceInstanceId,
};

mod gesture;
mod navigation;
use gesture::{ChromeHover, DragHover, HoverTimer};
pub(crate) use gesture::{Gesture, ResizeControl, ResizeHover, TabPressPart, TabTarget};

pub(crate) type CloseHandler = Rc<dyn Fn(ClosePlan, &mut Window, &mut App)>;
pub(crate) type ExternalDropHandler =
    Rc<dyn Fn(dockspace::ExternalDropTarget, &mut Window, &mut App)>;
pub(crate) type WindowErrorHandler = Rc<dyn Fn(SurfaceId, SharedString, &mut App)>;
pub(crate) type SurfaceUnzoomHandler = Rc<dyn Fn(SurfaceId, &mut Window, &mut App)>;
pub(crate) type DesktopSampler = Rc<dyn Fn(&Window, &App) -> Option<DesktopDragInput>>;

pub(crate) struct Metrics<'a> {
    chrome: &'a DockChromeMetrics,
    panels: &'a BTreeMap<ItemId, AnyDockPanel>,
    cx: &'a App,
}

impl LayoutMetrics for Metrics<'_> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.panels
            .get(&item)
            .map_or_else(PaneSizing::default, |p| p.sizing(self.cx))
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, config: &LayoutConfig) -> ChromeInsets {
        if query.kind == ContainerChromeKind::TabsWithBar {
            ChromeInsets {
                header_height: f64::from(self.chrome.tab_bar_height),
                ..config.tabs_chrome
            }
        } else {
            ChromeInsets::ZERO
        }
    }

    fn floating_title_height(
        &self,
        _query: FloatingChromeQuery<'_>,
        _config: &LayoutConfig,
    ) -> f64 {
        f64::from(self.chrome.floating_title_height)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PanelIdentity {
    pub(crate) item: ItemId,
    generation: u64,
    entity: Option<gpui::EntityId>,
}

#[derive(Default)]
struct TabScroll {
    offset: f64,
    selection: Option<(TabKey, usize)>,
}

/// The GPUI host for a single [`Dockspace`], shared by its primary and pop-out surfaces.
///
/// Subscribe to [`DockEvent`] to observe layout edits and recorded native viewport changes.
/// Use [`Self::edit`] for core operations without a dedicated GPUI method.
pub struct DockWorkspace {
    weak: WeakEntity<Self>,
    pub(crate) core: Dockspace,
    pub(crate) session: SessionState,
    pub(crate) gestures: GestureCoordinator,
    pub(crate) close: CloseCoordinator,
    pub(crate) windows: WindowRegistry,
    pub(crate) panels: BTreeMap<ItemId, AnyDockPanel>,
    pub(crate) skin: Rc<dyn DockChromeSkin>,
    pub(crate) style: Rc<DockStyle>,
    focused_panes: BTreeMap<SurfaceId, ItemId>,
    pub(crate) direction: LayoutDirection,
    pub(crate) docking_with_shift: bool,
    pub(crate) customizer: Option<Rc<dyn PopOutWindowCustomizer>>,
    pub(crate) desktop_sampler: Option<DesktopSampler>,
    pub(crate) on_window_error: Option<WindowErrorHandler>,
    pub(crate) gesture: Option<Gesture>,
    pub(crate) menu: Option<Menu>,
    last_geometry_version: u64,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    pub(crate) press: dockspace_host::press::PressTracker<gesture::Press>,
    resample: Option<Stamp>,
    panel_observations: BTreeMap<ItemId, Subscription>,
    chrome_hover: ChromeHover,
    pub(crate) chrome_pointer: Option<Stamp>,
    hover: Option<DragHover>,
    hover_timer: Option<HoverTimer>,
    drag_scroll_task: Option<Task<()>>,
    pub(crate) close_handler: Option<CloseHandler>,
    external_drop_handler: Option<ExternalDropHandler>,
    surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy,
    pub(crate) surface_unzoom_handler: Option<SurfaceUnzoomHandler>,
    scroll: BTreeMap<NodeId, TabScroll>,
    started_at: Instant,
    #[cfg(feature = "motion")]
    motion: Option<(dockspace::MotionSettings, dockspace::MotionPreference)>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<DockEvent> for DockWorkspace {}

impl DockWorkspace {
    /// Hosts the supplied layout controller. Saved pop-outs open on the next app effect cycle.
    pub fn new(core: Dockspace, cx: &mut Context<Self>) -> Self {
        Self::new_with_close_behavior(core, PopOutCloseBehavior::CloseWithMain, cx)
    }

    pub(crate) fn close_coordinator(behavior: PopOutCloseBehavior) -> CloseCoordinator {
        CloseCoordinator::new(
            behavior,
            CloseConflictPolicy::BlockAll,
            ExplicitMainRootClosePolicy::Forbid,
        )
    }

    /// Chooses whether closing the primary window includes durable pop-outs.
    pub fn new_with_close_behavior(
        mut core: Dockspace,
        behavior: PopOutCloseBehavior,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak = cx.weak_entity();
        let keyboard = cx.intercept_keystrokes(move |event, window, cx| {
            if let Some(workspace) = weak.upgrade()
                && intercept_menu_key(&workspace, &event.keystroke, window, cx)
            {
                cx.stop_propagation();
            }
        });
        let quit = cx.on_app_quit(|ws, cx| {
            ws.shutdown_pop_out_windows(cx);
            std::future::ready(())
        });
        let style = DockStyle::default();
        core.config_mut().floating_title_height = f64::from(style.metrics.floating_title_height);
        core.emit_open_pop_out_effects();
        let workspace = Self {
            weak: cx.weak_entity(),
            windows: WindowRegistry::new(core.primary_surface()),
            session: SessionState::new(&core),
            gestures: GestureCoordinator::default(),
            close: Self::close_coordinator(behavior),
            last_geometry_version: core.geometry_version(),
            core,
            panels: BTreeMap::new(),
            skin: Rc::new(DefaultGpuiDockSkin),
            style: Rc::new(style),
            focused_panes: BTreeMap::new(),
            direction: LayoutDirection::Ltr,
            docking_with_shift: false,
            customizer: None,
            desktop_sampler: None,
            on_window_error: None,
            gesture: None,
            menu: None,
            focused_nodes: BTreeMap::new(),
            press: gesture::tracker(),
            resample: None,
            panel_observations: BTreeMap::new(),
            chrome_hover: ChromeHover::default(),
            chrome_pointer: None,
            hover: None,
            hover_timer: None,
            drag_scroll_task: None,
            close_handler: None,
            external_drop_handler: None,
            surface_unzoom_fallback_policy: SurfaceUnzoomFallbackPolicy::Builtin,
            surface_unzoom_handler: None,
            scroll: BTreeMap::new(),
            started_at: cx.background_executor().now(),
            #[cfg(feature = "motion")]
            motion: Some((
                dockspace::MotionSettings::default(),
                dockspace::MotionPreference::Unknown,
            )),
            _subscriptions: [keyboard, quit],
        };
        if let Some(stamp) = workspace.stamp_for(workspace.core.primary_surface()) {
            workspace.defer_flush(stamp, cx);
        }
        workspace
    }

    fn defer_flush(&self, stamp: Stamp, cx: &mut Context<Self>) {
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |ws, cx| {
                if session.current(ws) {
                    ws.flush_effects(cx);
                }
            });
        });
    }

    /// Reads the authoritative layout controller.
    pub const fn dockspace(&self) -> &Dockspace {
        &self.core
    }

    /// Replaces the controller while keeping the mounted primary window and registered panels.
    /// Returns [`DockError::InvalidLayout`] if the primary surface IDs differ.
    pub fn replace_dockspace(
        &mut self,
        mut core: Dockspace,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        if core.primary_surface() != self.windows.primary {
            return Err(DockError::InvalidLayout("primary surface mismatch"));
        }
        let slots: Vec<_> = self.windows.existing().collect();
        let plan = if let Ok(plan) = self.session.replace(
            &mut self.core,
            &mut core,
            &mut self.close,
            slots.iter().copied(),
        ) {
            plan
        } else {
            self.close.cancel_primary(&mut self.core);
            let ((), plan) = self
                .session
                .run_workspace_transition::<(), (), std::convert::Infallible>(
                    &mut self.core,
                    &mut self.close,
                    &slots,
                    None,
                    |current| {
                        *current = core;
                        Ok(())
                    },
                )
                .unwrap_or_else(|err| match err {});
            plan
        };
        self.apply_rebind(plan, cx);
        self.flush_effects(cx);
        Ok(())
    }

    /// Edits the layout and dispatches its committed events and window effects.
    pub fn edit<T>(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Dockspace) -> T) -> T {
        let result = edit(&mut self.core);
        self.flush_effects(cx);
        result
    }

    fn apply_rebind(&mut self, plan: ReconcilePlan, cx: &mut Context<Self>) {
        self.menu = None;
        self.clear_interaction(cx);
        self.scroll.clear();
        self.focused_nodes.clear();
        self.focused_panes.clear();
        self.last_geometry_version = self.core.geometry_version();
        self.reconcile_windows(plan, cx);
    }

    /// Distributes pending core effects and refreshes all mounted surfaces.
    pub fn flush_effects(&mut self, cx: &mut Context<Self>) {
        if !self.session.is_current(&self.core) {
            // A raw edit can swap out the batch owner or primary surface.
            let slots: Vec<_> = self.windows.existing().collect();
            let plan = if let Ok(plan) =
                self.session
                    .install(&mut self.core, &mut self.close, slots.iter().copied())
            {
                plan
            } else {
                let ((), plan) = self
                    .session
                    .run_workspace_transition::<(), (), std::convert::Infallible>(
                        &mut self.core,
                        &mut self.close,
                        &slots,
                        None,
                        |_| Ok(()),
                    )
                    .unwrap_or_else(|err| match err {});
                plan
            };
            self.apply_rebind(plan, cx);
        }
        self.cancel_stale_primary_close();
        for surface in self.core.surfaces() {
            // An empty Central anchor stays valid in core even after its last tab leaves.
            if self.core.can_unzoom(surface) && self.core.first_active_item(surface).is_none() {
                let _ = self.core.unzoom(surface);
            }
        }
        for effect in self.core.drain_effects() {
            self.apply_effect(effect, cx);
        }
        let events = self.core.drain_events();
        let saw_layout_changed = events
            .iter()
            .any(|event| matches!(event, DockEvent::LayoutChanged { .. }));
        let pure_floating_raise = events
            .iter()
            .any(|event| matches!(event, DockEvent::FloatingRaised { .. }))
            && events.iter().all(|event| {
                matches!(
                    event,
                    DockEvent::FloatingRaised { .. } | DockEvent::LayoutChanged { .. }
                )
            });
        for event in events {
            cx.emit(event);
        }
        if self.core.geometry_version() != self.last_geometry_version
            || (saw_layout_changed && !pure_floating_raise)
        {
            self.last_geometry_version = self.core.geometry_version();
            prune_node_map(&self.core, &mut self.scroll);
            prune_surface_map(&self.core, &mut self.focused_nodes);
            prune_surface_map(&self.core, &mut self.focused_panes);
            self.refresh_derived_titles(cx);
        }
        self.schedule_timer(cx);
        self.schedule_drag_scroll(cx);
        cx.notify();
    }

    pub(crate) fn contains_item(&self, node: NodeId, item: ItemId) -> bool {
        self.core
            .any_in_scope(CloseScope::Node(node), |id| id == item)
            .unwrap_or(false)
    }

    fn invalidate_panel_input(&mut self, item: ItemId, cx: &mut Context<Self>) {
        if self
            .press
            .captured()
            .into_iter()
            .chain(self.press.last_click())
            .any(|press| press.tab.is_some_and(|tab| tab.covers(self, item)))
        {
            self.press.cancel();
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.covers(self, item))
        {
            self.clear_menu(cx);
        }
    }

    /// Registers a panel at its stable layout item ID.
    pub fn register_panel<P: DockPanel>(
        &mut self,
        item: ItemId,
        view: Entity<P>,
        cx: &mut Context<Self>,
    ) {
        self.register_panel_handle(item, AnyDockPanel::new(view), cx);
    }

    /// Registers an erased panel. Registering an entity again moves its registration to `item`.
    /// Replacing or relocating an existing entity renews the affected slot's close instance so
    /// pending approvals from the previous panel cannot close the new occupant.
    pub fn register_panel_handle(
        &mut self,
        item: ItemId,
        panel: AnyDockPanel,
        cx: &mut Context<Self>,
    ) {
        let entity = panel.view().entity_id();
        let previous = self.panels.get(&item).map(|old| old.view().entity_id());
        let mut renewed = false;
        if previous != Some(entity) {
            self.invalidate_panel_input(item, cx);
            if previous.is_some() {
                renewed = self.core.renew_item_instance(item);
            }
        }
        if let Some(moved_from) = self.panels.iter().find_map(|(&id, current)| {
            (id != item && current.view().entity_id() == entity).then_some(id)
        }) {
            self.invalidate_panel_input(moved_from, cx);
            self.panels.remove(&moved_from);
            renewed |= self.core.renew_item_instance(moved_from);
        }
        self.panel_observations
            .retain(|item, _| self.panels.contains_key(item));
        self.panel_observations.insert(item, panel.observe(cx));
        self.panels.insert(item, panel);
        self.refresh_derived_titles(cx);
        if renewed && self.cancel_stale_primary_close() {
            self.flush_effects(cx);
        } else {
            cx.notify();
        }
    }

    /// Removes a view registration, leaving its layout slot intact and revoking any pending close
    /// approvals tied to the previous panel instance.
    pub fn unregister_panel(
        &mut self,
        item: ItemId,
        cx: &mut Context<Self>,
    ) -> Option<AnyDockPanel> {
        let panel = self.panels.remove(&item);
        self.panel_observations.remove(&item);
        if panel.is_some() {
            self.invalidate_panel_input(item, cx);
            self.refresh_derived_titles(cx);
            self.core.renew_item_instance(item);
            if self.cancel_stale_primary_close() {
                self.flush_effects(cx);
                return panel;
            }
        }
        cx.notify();
        panel
    }

    /// Looks up the view registered at `item`.
    pub fn panel(&self, item: ItemId) -> Option<AnyDockPanel> {
        self.panels.get(&item).cloned()
    }

    /// Current resolved style shared by all windows.
    pub fn style(&self) -> &DockStyle {
        &self.style
    }
    /// Current semantic colors.
    pub fn theme(&self) -> &DockTheme {
        &self.style.theme
    }
    /// Resolved geometry used by both gestures and rendering.
    pub fn metrics(&self) -> &DockChromeMetrics {
        &self.style.metrics
    }
    /// Localized built-in labels.
    pub fn labels(&self) -> &DockSkinLabels {
        &self.style.labels
    }

    /// Installs a style. Geometry changes cancel pending drops and invalidate every surface.
    pub fn set_style(&mut self, style: DockStyle, cx: &mut Context<Self>) {
        let style = ResolvedMetrics::resolve(style);
        let geometry_changed = self.style.metrics != style.metrics;
        let labels_changed = self.style.labels != style.labels;
        #[cfg(feature = "native-multiview")]
        let appearance_changed = self.theme().is_dark() != style.theme.is_dark();
        self.style = Rc::new(style);
        if labels_changed {
            self.refresh_derived_titles(cx);
        }
        if geometry_changed {
            self.clear_interaction(cx);
            self.scroll.clear();
            self.core.config_mut().floating_title_height =
                f64::from(self.style.metrics.floating_title_height);
            for slot in self.windows.slots.values_mut() {
                slot.clear_geometry();
            }
            self.flush_effects(cx);
        } else {
            cx.notify();
        }
        #[cfg(feature = "native-multiview")]
        if appearance_changed {
            self.sync_native_theme(cx);
        }
    }

    /// Edits a copy of the current style and installs it atomically.
    pub fn customize_style(&mut self, edit: impl FnOnce(&mut DockStyle), cx: &mut Context<Self>) {
        self.set_style(self.style.as_ref().clone().customize(edit), cx);
    }
    /// Replaces the workspace colors and redraws open pop-outs.
    pub fn set_theme(&mut self, theme: DockTheme, cx: &mut Context<Self>) {
        self.customize_style(|style| style.theme = theme, cx);
    }
    /// Updates component colors during interaction.
    pub fn customize_theme(&mut self, edit: impl FnOnce(&mut DockTheme), cx: &mut Context<Self>) {
        self.customize_style(|style| edit(&mut style.theme), cx);
    }
    /// Replaces chrome dimensions and typography.
    pub fn set_metrics(&mut self, metrics: DockChromeMetrics, cx: &mut Context<Self>) {
        self.customize_style(|style| style.metrics = metrics, cx);
    }
    /// Replaces all built-in chrome labels.
    pub fn set_labels(&mut self, labels: DockSkinLabels, cx: &mut Context<Self>) {
        self.customize_style(|style| style.labels = labels, cx);
    }
    /// Applies overrides to the current style.
    pub fn apply_style_patch(&mut self, patch: &DockStylePatch, cx: &mut Context<Self>) {
        self.customize_style(|style| style.apply_patch(patch), cx);
    }
    /// Applies color overrides during interaction.
    pub fn apply_theme_patch(&mut self, patch: &DockThemePatch, cx: &mut Context<Self>) {
        self.customize_theme(|theme| theme.apply_patch(patch), cx);
    }

    /// Replaces the chrome renderer.
    pub fn set_skin(&mut self, skin: impl DockChromeSkin, cx: &mut Context<Self>) {
        self.clear_interaction(cx);
        self.skin = Rc::new(skin);
        self.flush_effects(cx);
    }

    /// Sets the layout and tab strip direction for every surface.
    pub fn set_direction(&mut self, direction: LayoutDirection, cx: &mut Context<Self>) {
        if self.direction != direction {
            self.clear_interaction(cx);
            self.direction = direction;
            self.scroll.clear();
            self.flush_effects(cx);
        }
    }

    /// Sets whether holding Shift enables docking instead of requesting a float.
    pub fn set_docking_with_shift(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.docking_with_shift != enabled {
            self.docking_with_shift = enabled;
            self.cancel_active_gestures(cx);
        }
    }

    /// Returns whether docking requires Shift during a drag.
    pub const fn docking_with_shift(&self) -> bool {
        self.docking_with_shift
    }

    /// Configures layout animation. `None` yields immediate, unanimated geometry.
    #[cfg(feature = "motion")]
    pub fn set_motion(
        &mut self,
        motion: Option<(dockspace::MotionSettings, dockspace::MotionPreference)>,
        cx: &mut Context<Self>,
    ) {
        self.motion = motion;
        self.core.settle_motion();
        cx.notify();
    }

    #[cfg(feature = "motion")]
    fn resolved_motion(
        &self,
        cx: &App,
    ) -> Option<(dockspace::MotionSettings, dockspace::MotionPreference)> {
        let (settings, preference) = self.motion?;
        let preference = if cx.reduce_motion() {
            dockspace::MotionPreference::Reduced
        } else {
            preference
        };
        Some((settings, preference))
    }

    /// Returns whether layout and overlay motion are enabled under the current settings and host preference.
    #[cfg(feature = "motion")]
    pub fn effective_motion_enabled(&self, cx: &App) -> bool {
        let (settings, preference) = match self.resolved_motion(cx) {
            Some((settings, preference)) => (Some(settings), preference),
            None => (None, dockspace::MotionPreference::Unknown),
        };
        self.core.effective_motion_enabled(settings, preference)
    }

    /// Customizes newly opened durable pop-outs.
    pub fn set_pop_out_window_customizer(&mut self, customizer: impl PopOutWindowCustomizer) {
        self.customizer = Some(Rc::new(customizer));
    }

    /// Reports failure to open or configure a workspace window.
    pub fn on_window_error(
        &mut self,
        handler: impl Fn(SurfaceId, SharedString, &mut App) + 'static,
    ) {
        self.on_window_error = Some(Rc::new(handler));
    }

    /// Returns the active [`SurfaceUnzoomFallbackPolicy`] for headerless zoomed surfaces.
    #[must_use]
    pub const fn surface_unzoom_fallback_policy(&self) -> SurfaceUnzoomFallbackPolicy {
        self.surface_unzoom_fallback_policy
    }

    /// Controls whether this workspace automatically renders a corner Unzoom pill when a surface
    /// is zoomed with no visible tab headers (`layout.needs_surface_unzoom_fallback()`).
    pub fn set_surface_unzoom_fallback_policy(
        &mut self,
        policy: SurfaceUnzoomFallbackPolicy,
        cx: &mut Context<Self>,
    ) {
        if self.surface_unzoom_fallback_policy != policy {
            self.surface_unzoom_fallback_policy = policy;
            cx.notify();
        }
    }

    /// Installs a custom callback invoked (outside any [`DockWorkspace`] borrow) when the built-in
    /// headerless Unzoom fallback pill is clicked, replacing the default `core.unzoom(surface)`.
    pub fn on_surface_unzoom(
        &mut self,
        handler: impl Fn(SurfaceId, &mut Window, &mut App) + 'static,
    ) {
        self.surface_unzoom_handler = Some(Rc::new(handler));
    }

    /// Clears any custom [`Self::on_surface_unzoom`] callback, restoring default unzoom behavior.
    pub fn clear_surface_unzoom_handler(&mut self) {
        self.surface_unzoom_handler = None;
    }

    /// Supplies desktop cursor samples for hosts with their own desktop integration.
    pub fn set_desktop_drag_sampler(
        &mut self,
        sampler: impl Fn(&Window, &App) -> Option<DesktopDragInput> + 'static,
    ) {
        self.desktop_sampler = Some(Rc::new(sampler));
    }

    /// Reports whether the current window supports live OS tear-off sampling.
    pub fn supports_live_tear_off(&self, window: &Window) -> bool {
        self.desktop_sampler.is_some() || crate::multiview_bridge::native_tear_off(window)
    }

    fn live_slot(&self, surface: SurfaceId) -> Option<&WindowSlot> {
        if !self.session.is_current(&self.core) {
            return None;
        }
        self.windows
            .slots
            .get(&surface)
            .filter(|slot| !slot.closing())
    }

    /// Returns the newest successfully solved frame for an open, non-closing surface in the
    /// current workspace session.
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        self.live_slot(surface)?.layout.as_deref()
    }

    /// Returns the window-local origin published with the latest solved layout, even during prepaint.
    #[must_use]
    pub fn surface_origin(&self, surface: SurfaceId) -> Option<gpui::Point<Pixels>> {
        let slot = self.live_slot(surface)?;
        slot.layout.as_ref().map(|_| slot.origin)
    }

    pub(crate) fn can_restore_fallback(&self, surface: SurfaceId, target: ZoomTarget) -> bool {
        self.surface_unzoom_fallback_policy == SurfaceUnzoomFallbackPolicy::Builtin
            && self.core.zoomed(surface) == Some(target)
            && self.core.can_unzoom(surface)
            && self.last_layout(surface).is_some_and(|layout| {
                layout.zoomed == Some(target)
                    && layout.needs_surface_unzoom_fallback()
                    && layout.surface_unzoom_fallback_bounds().is_some()
            })
    }

    /// Returns the window-space bounds of the built-in Restore button, excluding Dock Back,
    /// for `surface`, if mounted in the current solved frame.
    #[must_use]
    pub fn surface_unzoom_fallback_bounds(&self, surface: SurfaceId) -> Option<Bounds<Pixels>> {
        let slot = self.live_slot(surface)?;
        let rect = slot.layout.as_ref()?.surface_unzoom_fallback_bounds()?;
        Some(crate::element::bounds_at(rect, slot.origin))
    }

    /// Returns the pane or tab container that owns docking commands on this surface.
    pub fn focused_node(&self, surface: SurfaceId) -> Option<NodeId> {
        self.focused_nodes.get(&surface).copied()
    }

    /// Returns the current GPUI window for `surface`, if opened.
    pub fn surface_window_handle(&self, surface: SurfaceId) -> Option<AnyWindowHandle> {
        self.windows.slots.get(&surface)?.handle
    }

    /// Returns the instance reserved for an opening or live surface.
    pub fn surface_instance_id(&self, surface: SurfaceId) -> Option<SurfaceInstanceId> {
        Some(self.windows.slots.get(&surface)?.instance)
    }

    /// Returns the latest tracked placement and its request version.
    pub fn desired_placement(&self, surface: SurfaceId) -> Option<DesiredPlacement> {
        self.windows.slots.get(&surface)?.desired()
    }

    /// Returns the version applied to the current window, if one has been applied.
    pub fn applied_placement_version(&self, surface: SurfaceId) -> Option<u64> {
        self.windows.slots.get(&surface)?.applied_version
    }

    /// Returns the live provisional preview's logical surface ID, if one has been requested.
    pub fn provisional_surface(&self) -> Option<SurfaceId> {
        self.windows
            .slots
            .iter()
            .find_map(|(surface, slot)| slot.ghost.as_ref().map(|_| *surface))
    }

    /// Returns current visible tab bounds in window coordinates, including clipping and scrolling.
    pub fn tab_bounds(&self, surface: SurfaceId, key: TabKey) -> Option<Bounds<Pixels>> {
        let frame = self.live_slot(surface)?.frame.as_ref()?;
        frame.tabs.iter().find_map(|bar| {
            frame
                .chrome
                .strip(bar.node)?
                .tabs
                .iter()
                .find(|tab| tab.key == key)
                .and_then(|tab| tab.visible_bounds.intersect(bar.clip))
                .map(|bounds| crate::element::bounds_at(bounds, frame.bounds.origin))
        })
    }

    /// Replaces the layout and clears both armed and active pointer gestures on success.
    pub fn reset_layout(
        &mut self,
        layout: DockLayout,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        let slots: Vec<_> = self.windows.existing().collect();
        let ((), plan) = self.session.run_workspace_transition(
            &mut self.core,
            &mut self.close,
            &slots,
            None,
            |core| core.reset_layout(layout),
        )?;
        self.apply_rebind(plan, cx);
        self.flush_effects(cx);
        Ok(())
    }

    /// Captures a durable Schema v4 document using stable item keys.
    #[cfg(feature = "serde")]
    pub fn save_document(
        &self,
        keys: &dockspace::ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<dockspace::DockDocument, DockError> {
        self.core.save_document(keys, app_version)
    }

    /// Loads a Schema v4 document and leaves unknown panel slots visible.
    #[cfg(feature = "serde")]
    pub fn load_document(
        &mut self,
        document: dockspace::DockDocument,
        keys: &mut dockspace::ItemKeyMap,
        is_known: impl FnMut(&dockspace::ExternalKey) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<dockspace::RestoreReport, DockError> {
        self.load_document_with_policy(
            document,
            keys,
            dockspace::UnknownKeyPolicy::KeepVisible,
            is_known,
            cx,
        )
    }

    /// Loads a Schema v4 document with the supplied policy for unknown panels.
    #[cfg(feature = "serde")]
    pub fn load_document_with_policy(
        &mut self,
        document: dockspace::DockDocument,
        keys: &mut dockspace::ItemKeyMap,
        policy: dockspace::UnknownKeyPolicy,
        is_known: impl FnMut(&dockspace::ExternalKey) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<dockspace::RestoreReport, DockError> {
        let slots: Vec<_> = self.windows.existing().collect();
        let (report, plan) = self.session.run_workspace_transition(
            &mut self.core,
            &mut self.close,
            &slots,
            None,
            |core| core.load_document_with_policy(document, keys, policy, is_known),
        )?;
        self.apply_rebind(plan, cx);
        self.flush_effects(cx);
        Ok(report)
    }

    /// Selects a tab and reveals it in an overflowed tab strip.
    pub fn select_tab(
        &mut self,
        node: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        let changed = self.core.select_tab(node, key)?;
        self.reveal_selected_tab(node);
        self.flush_effects(cx);
        if let Some(surface) = self.surface_for_tabs(node, key) {
            self.focus_node(surface, node, cx);
        }
        Ok(changed)
    }

    /// Activates a panel and permits the core to request keyboard focus for it.
    pub fn activate_item(
        &mut self,
        item: ItemId,
        cx: &mut Context<Self>,
    ) -> Result<bool, DockError> {
        self.edit(cx, |core| core.activate_item(item))
    }

    /// Floats a drag source within `surface` when both panel and core policy allow it.
    pub fn float_source(
        &mut self,
        source: DragSource,
        surface: SurfaceId,
        bounds: LogicalRect,
        cx: &mut Context<Self>,
    ) -> Result<FloatingId, DockError> {
        self.require_floatable(source, cx)?;
        let title = self.source_title(source, cx).to_string();
        self.edit(cx, |core| {
            core.float_source(source, surface, bounds, Some(title))
        })
    }

    /// Pops a tab, group, or frame out to a native GPUI window.
    pub fn pop_out(
        &mut self,
        source: DragSource,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<SurfaceId, DockError> {
        self.require_floatable(source, cx)?;
        let title = self.source_title(source, cx).to_string();
        let placement = relative_pop_out(window);
        self.edit(cx, |core| {
            core.pop_out_with_placement(source, placement, Some(title))
        })
    }

    pub(crate) fn can_dock_surface_back(&self, surface: SurfaceId) -> bool {
        self.has_live_primary_window() && self.core.can_dock_back(surface).is_ok()
    }

    /// Returns a durable pop-out's content to the primary surface.
    /// Fails if the primary window has closed or has not been mounted yet.
    pub fn dock_surface_back_to_primary(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        if !self.has_live_primary_window() {
            return Err(DockError::PolicyRejected("primary window is unavailable"));
        }
        let returning: BTreeSet<_> = self
            .core
            .main_root(surface)
            .map(DragSource::Root)
            .into_iter()
            .flat_map(|source| self.source_items(source))
            .collect();
        self.core.dock_back_to_primary(surface)?;
        let primary = self.core.primary_surface();
        let active_return = |core: &Dockspace| {
            core.active_items(primary)
                .into_iter()
                .find(|item| returning.contains(item))
        };
        let item = match active_return(&self.core) {
            None if self.core.can_unzoom(primary) => {
                let _ = self.core.unzoom(primary);
                active_return(&self.core)
            }
            item => item,
        };
        if let Some(item) = item {
            let _ = self.core.activate_item(item);
        }
        self.flush_effects(cx);
        self.activate_surface_window(primary, cx);
        Ok(())
    }

    /// Docks a contained frame back into its surface's main tree.
    pub fn dock_floating_back(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.edit(cx, |core| core.dock_floating_back(surface, floating, None))
    }

    /// Receives confirmation plans whose panel hooks leave tokens unresolved.
    pub fn on_close_plan(&mut self, handler: impl Fn(ClosePlan, &mut Window, &mut App) + 'static) {
        self.close_handler = Some(Rc::new(handler));
    }

    /// Requests a close against current panel and core policy.
    ///
    /// This reads panel entities synchronously. Inside a panel's own update or `cx.listener`,
    /// use [`Self::defer_request_close`] or defer the call until the panel borrow ends.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.close_scope(scope, CloseAuthority::Explicit, window, cx)
    }

    /// Defers a close until the current GPUI entity update has ended.
    ///
    /// The request is discarded when the document, window slot, item generation, or registered
    /// panel entity has changed before dispatch. Close policy and panel hooks are then evaluated
    /// again by [`Self::request_close`].
    pub fn defer_request_close(&self, scope: CloseScope, window: &mut Window, cx: &mut App) {
        let Some(stamp) = self.window_stamp(window) else {
            return;
        };
        let Some(snapshot) = self.close_members(scope) else {
            return;
        };
        let session = self.window_session(stamp);
        let weak = self.weak.clone();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                if session.matches(ws, window)
                    && ws.close_members(scope).as_ref() == Some(&snapshot)
                {
                    let _ = ws.request_close(scope, window, cx);
                }
            });
        });
    }

    pub(crate) fn close_members(&self, scope: CloseScope) -> Option<Vec<PanelIdentity>> {
        self.core
            .close_scope_items(scope)
            .ok()?
            .into_iter()
            .map(|item| self.panel_identity(item))
            .collect()
    }

    pub(crate) fn panel_identity(&self, item: ItemId) -> Option<PanelIdentity> {
        Some(PanelIdentity {
            item,
            generation: self.core.item_generation(item)?,
            entity: self.panels.get(&item).map(|panel| panel.view().entity_id()),
        })
    }

    pub(crate) fn interactive_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.close_scope(scope, CloseAuthority::Interactive, window, cx)
    }

    fn close_scope(
        &mut self,
        scope: CloseScope,
        authority: CloseAuthority,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.cancel_stale_primary_close();
        let allowed = self.can_close_plan(scope, cx);
        let result = self
            .close
            .request(&mut self.core, scope, authority, allowed)?;
        self.flush_effects(cx);
        let outcome = result.outcome;
        if let CloseOutcome::Pending(plan) = &outcome
            && result.pending_origin == Some(dockspace::PendingOrigin::Created)
        {
            self.dispatch_close_plan(plan.clone(), window, cx);
        }
        Ok(outcome)
    }

    /// Requests closing each other visible member of the tab group.
    pub fn close_other_tabs(
        &mut self,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.close_tabs(node, TabSelection::Others(key), window, cx)
    }

    /// Requests closing visible members physically to the right of `key` in the current direction.
    pub fn close_tabs_to_right(
        &mut self,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.close_tabs(node, TabSelection::RightOf(key), window, cx)
    }

    /// Requests closing all visible members of a tab group.
    pub fn close_all_tabs(
        &mut self,
        node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.close_tabs(node, TabSelection::All, window, cx)
    }

    pub(crate) fn close_tabs(
        &mut self,
        node: NodeId,
        selection: TabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        TabCloseCandidates::capture(&self.core, node, selection, self.direction)
            .keys
            .into_iter()
            .map(|key| self.interactive_close(key.close_scope(), window, cx))
            .collect()
    }

    /// Receives an accepted application data drop after the workspace borrow ends.
    pub fn on_external_drop(
        &mut self,
        handler: impl Fn(dockspace::ExternalDropTarget, &mut Window, &mut App) + 'static,
    ) {
        self.external_drop_handler = Some(Rc::new(handler));
    }

    // Explicit surface requests and shutdown batches can close all primary items
    // while retaining the surface itself. Interactive close excludes this scope.
    pub(crate) fn can_close_plan(&self, scope: CloseScope, cx: &App) -> bool {
        if scope != CloseScope::Surface(self.core.primary_surface()) {
            return self.can_close_scope(scope, cx);
        }
        self.core.can_close_for_shutdown(scope).is_ok() && self.members_closable(scope, cx)
    }

    pub(crate) fn can_close_scope(&self, scope: CloseScope, cx: &App) -> bool {
        if let CloseScope::Item(item) = scope {
            return self.core.can_close_item(item).is_ok()
                && self
                    .panels
                    .get(&item)
                    .is_none_or(|panel| panel.closable(cx));
        }
        self.core.can_close_scope(scope).is_ok() && self.members_closable(scope, cx)
    }

    pub(crate) fn members_closable(&self, scope: CloseScope, cx: &App) -> bool {
        self.core
            .all_in_scope(scope, |item| {
                self.panels
                    .get(&item)
                    .is_none_or(|panel| panel.closable(cx))
            })
            .unwrap_or(false)
    }

    pub(crate) fn source_items(&self, source: DragSource) -> Vec<ItemId> {
        self.core.items_in_drag_source(source).unwrap_or_default()
    }

    pub(crate) fn source_title(&self, source: DragSource, cx: &App) -> SharedString {
        if let DragSource::Tab {
            tabs,
            key: TabKey::Layout(node),
        } = source
            && let Some(title) = self.core.tabs_members(tabs).and_then(|members| {
                members
                    .into_iter()
                    .find(|member| member.key == TabKey::Layout(node))?
                    .layout_title
            })
        {
            return title.into();
        }
        self.source_items(source)
            .first()
            .and_then(|&item| self.panel(item))
            .map_or_else(
                || self.style.labels.floating.clone(),
                |panel| panel.title(cx),
            )
    }

    pub(crate) fn require_floatable(&self, source: DragSource, cx: &App) -> Result<(), DockError> {
        if self
            .core
            .visit_drag_source_items(source, |item| {
                if self
                    .panels
                    .get(&item)
                    .is_none_or(|panel| panel.floatable(cx))
                {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            })?
            .is_continue()
        {
            Ok(())
        } else {
            Err(DockError::PolicyRejected("panel cannot float"))
        }
    }

    pub(crate) fn can_zoom(&self, surface: SurfaceId, node: NodeId, cx: &App) -> bool {
        self.can_zoom_target(surface, ZoomTarget::Node(node), cx)
    }

    pub(crate) fn can_zoom_tab(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
        cx: &App,
    ) -> bool {
        self.core
            .can_zoom_tab_with(surface, tabs, key, |item| {
                self.panels
                    .get(&item)
                    .is_none_or(|panel| panel.zoomable(cx))
            })
            .is_ok()
    }

    pub(crate) fn zoom_tab(
        &mut self,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) {
        if self.can_zoom_tab(surface, tabs, key, cx)
            && self.core.zoom_tab(surface, tabs, key).is_ok()
        {
            self.reveal_selected_tab(tabs);
            self.flush_effects(cx);
            self.focus_node(surface, tabs, cx);
        }
    }

    pub(crate) fn toggle_zoom(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        if self.core.can_unzoom(surface) {
            let _ = self.edit(cx, |core| core.unzoom(surface));
        } else if self.can_zoom(surface, node, cx) {
            let _ = self.edit(cx, |core| core.zoom(surface, ZoomTarget::Node(node)));
        }
    }

    fn surface_for_tabs(&self, node: NodeId, key: TabKey) -> Option<SurfaceId> {
        self.core
            .drag_source_surface(DragSource::Tab { tabs: node, key })
            .ok()
    }

    pub(crate) fn focus_node(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        if self.focused_nodes.insert(surface, node) != Some(node)
            || self.focused_panes.contains_key(&surface)
        {
            self.focused_panes.remove(&surface);
            cx.notify();
        }
    }

    pub(crate) fn focus_pane(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        item: ItemId,
        cx: &mut Context<Self>,
    ) {
        let changed = self.focused_nodes.insert(surface, node) != Some(node);
        if self.focused_panes.insert(surface, item) != Some(item) || changed {
            cx.notify();
        }
    }

    pub(crate) fn focused_pane(&self, surface: SurfaceId) -> Option<ItemId> {
        self.focused_panes.get(&surface).copied()
    }

    pub(crate) fn now(&self, cx: &App) -> Duration {
        cx.background_executor()
            .now()
            .saturating_duration_since(self.started_at)
    }

    pub(crate) fn scroll_tabs(
        &mut self,
        node: NodeId,
        delta: f64,
        limit: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        let current = &mut self.scroll.entry(node).or_default().offset;
        let offset = (*current + delta).clamp(0.0, limit);
        if (*current - offset).abs() <= f64::EPSILON {
            return false;
        }
        *current = offset;
        cx.notify();
        true
    }

    pub(crate) fn tab_scroll(
        &self,
        node: NodeId,
        members: &[TabMemberInfo],
    ) -> (f64, Option<(TabKey, usize)>, bool) {
        // Closing or reordering preceding tabs can move a selection without changing its key.
        let selection = members
            .iter()
            .filter(|tab| tab.visible)
            .enumerate()
            .find_map(|(index, tab)| tab.selected.then_some((tab.key, index)));
        let scroll = self.scroll.get(&node);
        (
            scroll.map_or(0.0, |s| s.offset),
            selection,
            scroll.and_then(|s| s.selection) != selection,
        )
    }

    pub(crate) fn sync_scroll(
        &mut self,
        node: NodeId,
        offset: f64,
        selection: Option<(TabKey, usize)>,
    ) {
        self.scroll.insert(node, TabScroll { offset, selection });
    }

    pub(crate) fn reveal_selected_tab(&mut self, node: NodeId) {
        self.scroll.entry(node).or_default().selection = None;
    }

    pub(crate) fn frame(&self, stamp: Stamp) -> Option<&FrameGeometry> {
        self.windows.get(stamp)?.frame.as_ref()
    }

    pub(crate) fn solve(
        &mut self,
        stamp: Stamp,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<crate::element::SolvedFrame> {
        self.clear_ended_external_drag(stamp, cx);
        let slot = self.windows.get(stamp)?;
        if slot.closing() || slot.handle != Some(window.window_handle()) {
            return None;
        }
        if slot.frame.as_ref().is_some_and(|frame| {
            frame.bounds != bounds || (frame.scale - window.scale_factor()).abs() > f32::EPSILON
        }) && (self.pressed(stamp)
            || self.gesture.is_some_and(|gesture| gesture.stamp() == stamp))
        {
            self.clear_interaction(cx);
            self.defer_flush(stamp, cx);
        }
        let rect = LogicalRect::new(
            0.0,
            0.0,
            f64::from(bounds.size.width),
            f64::from(bounds.size.height),
        )
        .ok()
        .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0);
        let Some(mut layout) = rect.and_then(|rect| self.solve_layout(stamp, rect, cx)) else {
            self.windows.get_mut(stamp)?.clear_geometry();
            return None;
        };
        let fallback = crate::element::surface_fallback(self, &layout);
        layout.set_surface_unzoom_fallback_bounds(
            fallback.as_ref().and_then(|pill| pill.unzoom_bounds),
        );
        self.reconcile_focus(&layout);
        let layout = Rc::new(layout);
        let slot = self.windows.get_mut(stamp)?;
        slot.origin = bounds.origin;
        slot.layout = Some(Rc::clone(&layout));
        Some(crate::element::SolvedFrame { layout, fallback })
    }

    fn solve_layout(&mut self, stamp: Stamp, rect: LogicalRect, cx: &App) -> Option<SurfaceLayout> {
        #[cfg(feature = "motion")]
        let motion = self
            .resolved_motion(cx)
            .filter(|&(settings, preference)| settings.is_motion_enabled(preference))
            .map(|(settings, preference)| dockspace::MotionFrame {
                now: self.now(cx),
                settings,
                preference,
            });
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let slot = self.windows.get_mut(stamp)?;
        if let Some(prev) = slot.layout.take().and_then(Rc::into_inner) {
            slot.buffers.recycle_layout(prev);
        }
        #[cfg(feature = "motion")]
        let result = if let Some(frame) = motion {
            self.core.solve_frame_animated_into(
                stamp.surface,
                rect,
                self.direction,
                &metrics,
                frame,
                &mut slot.buffers,
            )
        } else {
            self.core.solve_frame_into(
                stamp.surface,
                rect,
                self.direction,
                &metrics,
                &mut slot.buffers,
            )
        };
        #[cfg(not(feature = "motion"))]
        let result = self.core.solve_frame_into(
            stamp.surface,
            rect,
            self.direction,
            &metrics,
            &mut slot.buffers,
        );
        result.ok()?;
        slot.buffers.take_layout()
    }

    pub(crate) fn record_frame(
        &mut self,
        stamp: Stamp,
        frame: FrameGeometry,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_drag_after_scroll(stamp, &frame, window, cx);
        let mut first_pop_out_frame = false;
        let released = self
            .windows
            .get(stamp)
            .and_then(|slot| slot.frame.as_ref())
            .is_some_and(|old| {
                self.windows
                    .slots
                    .values()
                    .filter_map(|slot| slot.ghost.as_ref())
                    .filter_map(|ghost| ghost.mount.borrow().omit_source())
                    .any(|item| old.mounted.contains(&item) && !frame.mounted.contains(&item))
            });
        if self.menu.as_ref().is_some_and(|menu| {
            menu.session.stamp == stamp
                && (!menu.is_focused(window)
                    || !menu.is_live(self)
                    || menu.anchor(&frame).is_none())
        }) {
            self.clear_menu(cx);
        }
        if let Some(slot) = self.windows.get_mut(stamp) {
            first_pop_out_frame =
                slot.frame.is_none() && stamp.surface != self.core.primary_surface();
            slot.frame = Some(frame);
            if let Some(item) = slot.pending_focus.take() {
                self.defer_focus(stamp, item, cx);
            }
        }
        if self.resample == Some(stamp) {
            self.resample = None;
        }
        if self
            .press
            .captured()
            .or_else(|| self.press.last_click())
            .and_then(|p| p.tab)
            .is_some_and(|t| t.stamp == stamp && !t.is_live(self, window))
        {
            self.press.cancel();
        }
        if released || first_pop_out_frame {
            cx.notify();
        }
    }

    pub(crate) fn mounted_frame(&self, stamp: Stamp, window: &Window) -> Option<&FrameGeometry> {
        let slot = self.windows.get(stamp)?;
        let frame = slot.frame.as_ref()?;
        (!slot.closing()
            && slot.handle == Some(window.window_handle())
            && frame.focus.is_rendered(window))
        .then_some(frame)
    }

    pub(crate) fn focused_within_surface(&self, stamp: Stamp, window: &Window, cx: &App) -> bool {
        self.mounted_frame(stamp, window).is_some_and(|frame| {
            window
                .focused(cx)
                .is_none_or(|focused| frame.focus.contains(&focused, window))
        })
    }

    /// Returns the mounted panel on this window's focus path, if it declares a focus handle.
    pub fn focused_item(&self, window: &Window, cx: &App) -> Option<ItemId> {
        let stamp = self.window_stamp(window)?;
        let frame = self.mounted_frame(stamp, window)?;
        let focused = window
            .focused(cx)
            .filter(|focus| frame.focus.contains(focus, window))?;
        frame.mounted.iter().copied().find(|item| {
            self.panels
                .get(item)
                .and_then(|panel| panel.focus_handle(cx))
                .is_some_and(|handle| handle.contains(&focused, window))
        })
    }

    pub(crate) fn window_stamp(&self, window: &Window) -> Option<Stamp> {
        self.windows.lookup(window.window_handle().window_id())
    }

    pub(crate) fn tab_is_dirty(&self, key: TabKey, cx: &App) -> bool {
        let dirty = |item| {
            self.panels
                .get(&item)
                .is_some_and(|panel| panel.is_dirty(cx))
        };
        match key {
            TabKey::Item(item) => dirty(item),
            TabKey::Layout(node) => self
                .core
                .visit_scope_items(CloseScope::Node(node), |item| {
                    if dirty(item) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                })
                .is_ok_and(|flow| flow.is_break()),
        }
    }

    pub(crate) fn float_bounds(
        &self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
    ) -> Option<LogicalRect> {
        let origin = self
            .windows
            .slots
            .get(&surface)?
            .frame
            .as_ref()?
            .bounds
            .origin;
        let position = crate::element::local_point(window_pos, origin)?;
        LogicalRect::new(position.x() - 100.0, position.y() - 14.0, 420.0, 290.0).ok()
    }

    pub(crate) fn is_pop_out(&self, surface: SurfaceId) -> bool {
        self.core.surface_kind(surface) == Some(SurfaceKind::PopOut)
    }
}

pub(crate) fn offset_in(rect: LogicalRect, at: LogicalPoint) -> LogicalPoint {
    LogicalPoint::new(at.x() - rect.x(), at.y() - rect.y()).unwrap_or(LogicalPoint::ZERO)
}

#[cfg(test)]
mod revision_tests {
    use super::*;
    use dockspace::{DockNode, DockPolicy, MAIN_SURFACE};
    use gpui::{AppContext as _, TestAppContext};
    #[gpui::test]
    fn explicit_replacement_always_starts_a_new_session(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let core = || Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core(), cx));
        workspace.update(cx, |ws, cx| {
            let node = ws.core.item_location(item).unwrap().node;
            ws.focus_node(MAIN_SURFACE, node, cx);
            let session = ws.window_session(ws.stamp_for(MAIN_SURFACE).unwrap());
            let original = std::mem::replace(&mut ws.core, core());
            ws.replace_dockspace(original, cx).unwrap();
            assert!(!session.current(ws));
            assert!(ws.focused_nodes.is_empty());
        });
    }

    #[gpui::test]
    fn direct_reset_and_replacement_clear_reused_node_state(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let core = || Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core(), cx));
        workspace.update(cx, |ws, cx| {
            let node = ws.core.item_location(item).unwrap().node;
            ws.sync_scroll(node, 42., Some((item.into(), 0)));
            ws.focus_node(MAIN_SURFACE, node, cx);
            let session = ws.session.session().generation();
            ws.replace_dockspace(core(), cx).unwrap();
            assert_eq!(ws.core.item_location(item).unwrap().node, node);
            assert!(ws.scroll.is_empty());
            assert!(ws.focused_nodes.is_empty());
            assert_eq!(ws.session.session().generation(), session + 1);
            ws.edit(cx, |core| core.reset_layout(layout.clone()))
                .unwrap();
            assert_eq!(ws.session.session().generation(), session + 2);
            ws.flush_effects(cx);
            assert_eq!(ws.session.session().generation(), session + 2);
        });
    }

    #[gpui::test]
    fn replacing_core_at_same_revision_prunes_scroll_and_focus(cx: &mut TestAppContext) {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let layout = DockLayout::single(DockNode::tabs([a, b]));
        let mut previous = Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let surface = previous
            .pop_out(
                DragSource::Tab {
                    tabs: previous.item_location(a).unwrap().node,
                    key: b.into(),
                },
                None,
                None,
            )
            .unwrap();
        let stale = previous.item_location(b).unwrap().node;
        previous.drain_effects();
        previous.drain_events();
        let workspace = cx.new(|cx| DockWorkspace::new(previous, cx));
        let mut replacement = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        replacement.activate_item(b).unwrap();
        assert!(replacement.tabs_members(stale).is_none());
        workspace.update(cx, |ws, cx| {
            assert_eq!(ws.last_geometry_version, replacement.geometry_version());
            ws.focus_node(surface, stale, cx);
            ws.sync_scroll(stale, 42.0, None);
            assert_eq!(ws.focused_node(surface), Some(stale));
            ws.edit(cx, |core| *core = replacement);
            assert!(!ws.scroll.contains_key(&stale));
            assert_eq!(ws.focused_node(surface), None);
            assert!(ws.dockspace().main_root(MAIN_SURFACE).is_some());
        });
    }

    #[gpui::test]
    fn failed_reset_preserves_session_and_gesture_state(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let core = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        workspace.update(cx, |ws, cx| {
            let session = ws.session.session().generation();
            let invalid = DockLayout::single(DockNode::tabs([item, item]));
            assert!(ws.reset_layout(invalid, cx).is_err());
            assert_eq!(ws.session.session().generation(), session);
        });
    }

    #[cfg(feature = "motion")]
    #[gpui::test]
    fn effective_motion_enabled_tracks_settings_and_host_reduce_motion(cx: &mut TestAppContext) {
        use dockspace::{MotionMode, MotionPreference, MotionSettings, Transition};

        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let core = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        workspace.update(cx, |ws, cx| {
            assert!(ws.effective_motion_enabled(cx));

            ws.set_motion(None, cx);
            assert!(!ws.effective_motion_enabled(cx));

            ws.set_motion(
                Some((
                    MotionSettings {
                        mode: MotionMode::Off,
                        ..MotionSettings::default()
                    },
                    MotionPreference::Full,
                )),
                cx,
            );
            assert!(!ws.effective_motion_enabled(cx));

            ws.set_motion(
                Some((
                    MotionSettings {
                        unknown_prefers_reduced_motion: true,
                        ..MotionSettings::default()
                    },
                    MotionPreference::Unknown,
                )),
                cx,
            );
            assert!(!ws.effective_motion_enabled(cx));

            ws.set_motion(
                Some((
                    MotionSettings {
                        layout: Transition::Instant,
                        drop_preview: Transition::Instant,
                        ..MotionSettings::default()
                    },
                    MotionPreference::Full,
                )),
                cx,
            );
            assert!(ws.effective_motion_enabled(cx));

            cx.set_reduce_motion(true);
            assert!(!ws.effective_motion_enabled(cx));
        });
    }

    #[gpui::test]
    fn gesture_coordinator_tracks_external_drag_and_cancels_cleanly(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let core = Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        workspace.update(cx, |ws, cx| {
            assert!(!ws.has_active_gesture());
            ws.gestures.begin_external_drag(&mut ws.core);
            assert!(ws.has_active_gesture());

            ws.clear_external_drag(cx);
            assert!(!ws.has_active_gesture());

            ws.gestures.begin_external_drag(&mut ws.core);
            assert!(ws.has_active_gesture());
            ws.reset_layout(layout, cx).unwrap();
            assert!(!ws.has_active_gesture());
        });
    }
}
