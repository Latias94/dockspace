use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dockspace::{
    ChromeInsets, CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseResolution, CloseScope,
    CloseToken, ContainerChromeKind, ContainerChromeQuery, DesktopDragInput, DockError, DockEvent,
    DockLayout, Dockspace, DragSource, FloatingChromeQuery, FloatingId, ItemId, LayoutConfig,
    LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect, NodeId, PaneSizing, SurfaceId,
    SurfaceKind, SurfaceLayout, TabKey, TabMemberInfo, ZoomTarget,
};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, EventEmitter, FocusHandle, Keystroke, Pixels,
    Point, SharedString, Subscription, Task, Window,
};

use crate::element::{FrameGeometry, Menu, intercept_menu_key};
use crate::multiview_bridge::{Stamp, WindowRegistry, relative_pop_out};
use crate::{
    AnyDockPanel, DefaultGpuiDockSkin, DesiredPlacement, DockChromeSkin, DockPanel, DockSkinLabels,
    DockTheme, PopOutWindowCustomizer, SurfaceInstanceId,
};

mod gesture;
use gesture::{ChromeHover, DragHover, HoverTimer};
pub(crate) use gesture::{Gesture, ResizeControl, ResizeHover, TabPress, TabPressPart, TabTarget};

pub(crate) type CloseHandler = Rc<dyn Fn(ClosePlan, &mut Window, &mut App)>;
pub(crate) type ExternalDropHandler =
    Rc<dyn Fn(dockspace::ExternalDropTarget, &mut Window, &mut App)>;
pub(crate) type WindowErrorHandler = Rc<dyn Fn(SurfaceId, SharedString, &mut App)>;
pub(crate) type DesktopSampler = Rc<dyn Fn(&Window, &App) -> Option<DesktopDragInput>>;

pub(crate) struct Metrics<'a> {
    skin: &'a dyn DockChromeSkin,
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
                header_height: f64::from(self.skin.tab_bar_height()),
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
        f64::from(self.skin.floating_title_height())
    }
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
    pub(crate) core: Dockspace,
    pub(crate) windows: WindowRegistry,
    pub(crate) panels: BTreeMap<ItemId, AnyDockPanel>,
    pub(crate) skin: Rc<dyn DockChromeSkin>,
    pub(crate) theme: DockTheme,
    pub(crate) labels: DockSkinLabels,
    pub(crate) direction: LayoutDirection,
    pub(crate) docking_with_shift: bool,
    pub(crate) customizer: Option<Rc<dyn PopOutWindowCustomizer>>,
    pub(crate) desktop_sampler: Option<DesktopSampler>,
    pub(crate) on_window_error: Option<WindowErrorHandler>,
    pub(crate) gesture: Option<Gesture>,
    pub(crate) menu: Option<Menu>,
    focused_nodes: BTreeMap<SurfaceId, NodeId>,
    pub(crate) tab_press: Option<TabPress>,
    pub(crate) last_tab_click: Option<TabPress>,
    panel_observations: BTreeMap<ItemId, Subscription>,
    chrome_hover: Option<ChromeHover>,
    pub(crate) chrome_pointer: Option<Stamp>,
    hover: Option<DragHover>,
    hover_timer: Option<HoverTimer>,
    drag_scroll_task: Option<Task<()>>,
    pub(crate) close_handler: Option<CloseHandler>,
    external_drop_handler: Option<ExternalDropHandler>,
    scroll: BTreeMap<NodeId, TabScroll>,
    started_at: Instant,
    #[cfg(feature = "motion")]
    motion: Option<(dockspace::MotionSettings, dockspace::MotionPreference)>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<DockEvent> for DockWorkspace {}

impl DockWorkspace {
    /// Hosts the supplied layout controller. Saved pop-outs open on the next app effect cycle.
    pub fn new(mut core: Dockspace, cx: &mut Context<Self>) -> Self {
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
        core.emit_open_pop_out_effects();
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, Self::flush_effects);
        });
        Self {
            windows: WindowRegistry::new(core.primary_surface()),
            core,
            panels: BTreeMap::new(),
            skin: Rc::new(DefaultGpuiDockSkin),
            theme: DockTheme::default(),
            labels: DockSkinLabels::default(),
            direction: LayoutDirection::Ltr,
            docking_with_shift: false,
            customizer: None,
            desktop_sampler: None,
            on_window_error: None,
            gesture: None,
            menu: None,
            focused_nodes: BTreeMap::new(),
            tab_press: None,
            last_tab_click: None,
            panel_observations: BTreeMap::new(),
            chrome_hover: None,
            chrome_pointer: None,
            hover: None,
            hover_timer: None,
            drag_scroll_task: None,
            close_handler: None,
            external_drop_handler: None,
            scroll: BTreeMap::new(),
            started_at: cx.background_executor().now(),
            #[cfg(feature = "motion")]
            motion: Some((
                dockspace::MotionSettings::default(),
                dockspace::MotionPreference::Unknown,
            )),
            _subscriptions: [keyboard, quit],
        }
    }

    /// Reads the authoritative layout controller.
    pub const fn dockspace(&self) -> &Dockspace {
        &self.core
    }

    /// Edits the layout and dispatches its committed events and window effects.
    pub fn edit<T>(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Dockspace) -> T) -> T {
        let result = edit(&mut self.core);
        self.flush_effects(cx);
        result
    }

    /// Distributes pending core effects and refreshes all mounted surfaces.
    pub fn flush_effects(&mut self, cx: &mut Context<Self>) {
        self.cancel_stale_primary_close();
        for surface in self.core.surfaces() {
            // An empty Central anchor stays valid in core even after its last tab leaves.
            if self.core.can_unzoom(surface) && self.core.active_items(surface).is_empty() {
                let _ = self.core.unzoom(surface);
            }
        }
        for effect in self.core.drain_effects() {
            self.apply_effect(effect, cx);
        }
        let mut refresh_titles = false;
        for event in self.core.drain_events() {
            if matches!(event, DockEvent::LayoutChanged { .. }) {
                refresh_titles = true;
                self.scroll
                    .retain(|node, _| self.core.tabs_members(*node).is_some());
                self.focused_nodes
                    .retain(|surface, _| self.core.surface_kind(*surface).is_some());
            }
            cx.emit(event);
        }
        if refresh_titles {
            self.refresh_derived_titles(cx);
        }
        self.schedule_timer(cx);
        self.schedule_drag_scroll(cx);
        cx.notify();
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
        let mut renewed = false;
        if let Some(moved_from) = self.panels.iter().find_map(|(&id, current)| {
            (id != item && current.view().entity_id() == entity).then_some(id)
        }) {
            self.panels.remove(&moved_from);
            renewed |= self.core.renew_item_instance(moved_from);
        }
        if self
            .panels
            .get(&item)
            .is_some_and(|existing| existing.view().entity_id() != entity)
        {
            renewed |= self.core.renew_item_instance(item);
        }
        self.panel_observations
            .retain(|item, _| self.panels.contains_key(item));
        self.panel_observations.insert(item, panel.observe(cx));
        self.panels.insert(item, panel);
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

    /// Replaces the workspace colors and redraws any open pop-outs.
    pub fn set_theme(&mut self, theme: DockTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        #[cfg(feature = "native-multiview")]
        Self::sync_native_theme(cx);
        cx.notify();
    }

    /// Returns the current workspace colors.
    pub const fn theme(&self) -> DockTheme {
        self.theme
    }

    /// Replaces all built-in chrome labels.
    pub fn set_labels(&mut self, labels: DockSkinLabels, cx: &mut Context<Self>) {
        self.labels = labels;
        cx.notify();
    }

    /// Replaces the chrome renderer and its layout metrics.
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

    /// Returns the newest successfully solved frame for a live surface.
    pub fn last_layout(&self, surface: SurfaceId) -> Option<&SurfaceLayout> {
        self.windows.slots.get(&surface)?.layout.as_ref()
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
        self.windows.slots.get(&surface)?.desired
    }

    /// Returns the version applied to the current window, if one has been applied.
    pub fn applied_placement_version(&self, surface: SurfaceId) -> Option<u64> {
        self.windows.slots.get(&surface)?.applied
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
        let frame = self.windows.slots.get(&surface)?.frame.as_ref()?;
        frame.tabs.iter().find_map(|bar| {
            bar.strip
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
        self.core.reset_layout(layout)?;
        self.clear_interaction(cx);
        self.focused_nodes.clear();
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
        let report = self
            .core
            .load_document_with_policy(document, keys, policy, is_known)?;
        self.clear_interaction(cx);
        self.focused_nodes.clear();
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

    /// Returns a durable pop-out's content to the primary surface.
    pub fn dock_surface_back_to_primary(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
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
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        if self.primary_close_pending() || !self.can_close_scope(scope, cx) {
            return Ok(CloseOutcome::Vetoed);
        }
        let existing = self
            .core
            .pending_close_plans()
            .into_iter()
            .any(|plan| plan.scope == scope);
        let outcome = self.edit(cx, |core| core.request_close(scope))?;
        if let CloseOutcome::Pending(plan) = &outcome
            && !existing
        {
            Self::dispatch_close_plan(plan.clone(), window, cx);
        }
        Ok(outcome)
    }

    /// Resolves a current confirmation token. Changed panel policy can veto an approval.
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        if let Some(resolution) = self.resolve_primary_close(token, decision, cx) {
            return resolution;
        }
        if !self.core.is_close_token_valid(token) {
            return CloseResolution::Stale;
        }
        let blocked = decision == CloseDecision::Approve
            && self.core.pending_close_plans().iter().any(|plan| {
                plan.pending_items
                    .iter()
                    .any(|approval| approval.token == token)
                    && !self.can_close_scope(plan.scope, cx)
            });
        let decision = if blocked {
            CloseDecision::Veto
        } else {
            decision
        };
        self.edit(cx, |core| core.resolve_close(token, decision))
    }

    /// Requests closing each other visible member of the tab group.
    pub fn close_other_tabs(
        &mut self,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.batch_members(node, key, false)
            .into_iter()
            .map(|key| self.request_close(tab_scope(key), window, cx))
            .collect()
    }

    /// Requests closing visible members physically to the right of `key` in the current direction.
    pub fn close_tabs_to_right(
        &mut self,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.batch_members(node, key, true)
            .into_iter()
            .map(|key| self.request_close(tab_scope(key), window, cx))
            .collect()
    }

    /// Requests closing all visible members of a tab group.
    pub fn close_all_tabs(
        &mut self,
        node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Result<CloseOutcome, DockError>> {
        self.core
            .tabs_members(node)
            .unwrap_or_default()
            .into_iter()
            .filter(|tab| tab.visible)
            .map(|tab| self.request_close(tab_scope(tab.key), window, cx))
            .collect()
    }

    /// Receives an accepted application data drop after the workspace borrow ends.
    pub fn on_external_drop(
        &mut self,
        handler: impl Fn(dockspace::ExternalDropTarget, &mut Window, &mut App) + 'static,
    ) {
        self.external_drop_handler = Some(Rc::new(handler));
    }

    pub(crate) fn batch_members(&self, node: NodeId, key: TabKey, right_only: bool) -> Vec<TabKey> {
        let Some(members) = self.core.tabs_members(node) else {
            return Vec::new();
        };
        let Some(index) = members.iter().position(|tab| tab.key == key) else {
            return Vec::new();
        };
        members
            .into_iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                let right = match self.direction {
                    LayoutDirection::Ltr => i > index,
                    LayoutDirection::Rtl => i < index,
                };
                (tab.visible && i != index && (!right_only || right)).then_some(tab.key)
            })
            .collect()
    }

    fn close_scope_items(&self, scope: CloseScope) -> Vec<ItemId> {
        match scope {
            CloseScope::Item(item) => self
                .core
                .item_location(item)
                .is_some()
                .then_some(item)
                .into_iter()
                .collect(),
            CloseScope::Node(node) => self.core.items_in_node(node),
            CloseScope::Root(root) => self.core.items_in_root(root),
            CloseScope::Surface(surface) => self.core.items_in_surface(surface),
        }
    }

    pub(crate) fn can_close_scope(&self, scope: CloseScope, cx: &App) -> bool {
        !self.core.policy().locked
            && self.close_scope_items(scope).iter().all(|item| {
                self.core.policy().effective_close(*item) != ClosePolicy::Disabled
                    && self.panels.get(item).is_none_or(|panel| panel.closable(cx))
            })
    }

    pub(crate) fn source_items(&self, source: DragSource) -> Vec<ItemId> {
        match source {
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => vec![item],
            DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            }
            | DragSource::Tabs(node)
            | DragSource::Pane(node) => self.core.items_in_node(node),
            DragSource::Root(root) => self.core.items_in_root(root),
            DragSource::Floating(floating) => self
                .core
                .surfaces()
                .into_iter()
                .find_map(|surface| self.core.floating_root(surface, floating))
                .map_or_else(Vec::new, |root| self.core.items_in_root(root)),
        }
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
            .map_or_else(|| self.labels.floating.clone(), |panel| panel.title(cx))
    }

    pub(crate) fn require_floatable(&self, source: DragSource, cx: &App) -> Result<(), DockError> {
        if self.source_items(source).iter().all(|item| {
            self.panels
                .get(item)
                .is_none_or(|panel| panel.floatable(cx))
        }) {
            Ok(())
        } else {
            Err(DockError::PolicyRejected("panel cannot float"))
        }
    }

    pub(crate) fn can_zoom(&self, surface: SurfaceId, node: NodeId, cx: &App) -> bool {
        let items = self.core.items_in_node(node);
        !items.is_empty()
            && self.core.can_zoom(surface, ZoomTarget::Node(node)).is_ok()
            && items
                .iter()
                .all(|item| self.panels.get(item).is_none_or(|panel| panel.zoomable(cx)))
    }

    pub(crate) fn toggle_zoom(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        if self.core.can_unzoom(surface) {
            let _ = self.edit(cx, |core| core.unzoom(surface));
        } else if self.can_zoom(surface, node, cx) {
            let _ = self.edit(cx, |core| core.zoom(surface, ZoomTarget::Node(node)));
        }
    }

    fn surface_for_tabs(&self, node: NodeId, key: TabKey) -> Option<SurfaceId> {
        let item = key
            .item()
            .or_else(|| self.core.items_in_node(node).first().copied());
        item.and_then(|item| {
            self.core
                .item_location(item)
                .map(|location| location.surface)
        })
        .or_else(|| {
            self.core.surfaces().into_iter().find(|&surface| {
                self.last_layout(surface)
                    .is_some_and(|layout| layout.all_tabs().any(|tabs| tabs.node == node))
            })
        })
    }

    pub(crate) fn focus_node(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        if self.focused_nodes.insert(surface, node) != Some(node) {
            cx.notify();
        }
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

    pub(crate) fn tab_scroll(&mut self, node: NodeId, members: &[TabMemberInfo]) -> (f64, bool) {
        // Closing or reordering preceding tabs can move a selection without changing its key.
        let selection = members
            .iter()
            .filter(|tab| tab.visible)
            .enumerate()
            .find_map(|(index, tab)| tab.selected.then_some((tab.key, index)));
        let scroll = self.scroll.entry(node).or_default();
        let reveal = scroll.selection != selection;
        scroll.selection = selection;
        (scroll.offset, reveal)
    }

    pub(crate) fn sync_scroll(&mut self, node: NodeId, offset: f64) {
        self.scroll.entry(node).or_default().offset = offset;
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
    ) -> Option<SurfaceLayout> {
        self.clear_ended_external_drag(stamp, cx);
        let slot = self.windows.get(stamp)?;
        if slot.closing || slot.handle != Some(window.window_handle()) {
            return None;
        }
        if slot.frame.as_ref().is_some_and(|frame| {
            frame.bounds != bounds || (frame.scale - window.scale_factor()).abs() > f32::EPSILON
        }) && self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
        {
            self.clear_interaction(cx);
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, Self::flush_effects);
            });
        }
        let rect = LogicalRect::new(
            0.0,
            0.0,
            f64::from(bounds.size.width),
            f64::from(bounds.size.height),
        )
        .ok()?;
        let mut layout = self.solve_layout(stamp.surface, rect, cx)?;
        if self.recover_offscreen_floats(&layout) {
            layout = self.solve_layout(stamp.surface, rect, cx)?;
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, Self::flush_effects);
            });
        }
        if let Some(dwell) = layout
            .overlay
            .as_mut()
            .and_then(|overlay| overlay.hovered_tab_dwell.as_mut())
            && let Some(deadline) = self.core.next_timer_deadline()
        {
            let interval = self.core.config().hover_tab_dwell.as_secs_f32();
            if interval > 0.0 {
                dwell.progress = (1.0
                    - deadline.saturating_sub(self.now(cx)).as_secs_f32() / interval)
                    .clamp(0.0, 1.0);
            }
        }
        self.reconcile_focus(&layout);
        self.windows.get_mut(stamp)?.layout = Some(layout.clone());
        Some(layout)
    }

    fn reconcile_focus(&mut self, layout: &SurfaceLayout) {
        let is_visible = |root, bounds: LogicalRect| {
            use dockspace::SurfaceHitOwner;
            let (owner, clip) =
                if let Some(frame) = layout.contained.iter().find(|frame| frame.root == root) {
                    (SurfaceHitOwner::Floating(frame.id), frame.clip_bounds)
                } else if let Some(dock) = layout.edge_docks.iter().find(|dock| dock.root == root) {
                    if !dock.open || dock.auto_collapsed {
                        return false;
                    }
                    (crate::element::drawer_owner(dock), dock.bounds)
                } else {
                    (SurfaceHitOwner::Main, layout.main_bounds)
                };
            bounds
                .intersect(clip)
                .is_some_and(|rect| !layout.is_rect_fully_occluded_by_upper_layers(rect, owner))
        };
        let enclosing_tabs = |item, root| {
            layout
                .all_tabs()
                .filter(|tabs| {
                    tabs.root == root && self.core.items_in_node(tabs.node).contains(&item)
                })
                .last()
        };
        let visible_tabs = || {
            layout
                .all_tabs()
                .filter(|tabs| is_visible(tabs.root, tabs.bounds))
        };
        let visible_bare_panes = || {
            layout.all_panes().filter(|pane| {
                is_visible(pane.root, pane.clip_bounds)
                    && enclosing_tabs(pane.item, pane.root).is_none()
            })
        };
        if let Some(node) = self.focused_node(layout.surface) {
            if visible_tabs().any(|tabs| tabs.node == node)
                || visible_bare_panes().any(|pane| pane.node == node)
            {
                return;
            }
            if let Some(wrapper) = layout
                .all_panes()
                .find(|pane| pane.node == node && is_visible(pane.root, pane.clip_bounds))
                .and_then(|pane| enclosing_tabs(pane.item, pane.root))
                .filter(|tabs| is_visible(tabs.root, tabs.bounds))
                .map(|tabs| tabs.node)
            {
                self.focused_nodes.insert(layout.surface, wrapper);
                return;
            }
        }
        let preferred = visible_tabs()
            .find(|tabs| tabs.is_central && tabs.selected.is_some())
            .or_else(|| visible_tabs().find(|tabs| tabs.selected.is_some()))
            .map(|tabs| tabs.node)
            .or_else(|| visible_bare_panes().next().map(|pane| pane.node));
        if let Some(node) = preferred {
            self.focused_nodes.insert(layout.surface, node);
        } else {
            self.focused_nodes.remove(&layout.surface);
        }
    }

    fn solve_layout(
        &mut self,
        surface: SurfaceId,
        rect: LogicalRect,
        cx: &App,
    ) -> Option<SurfaceLayout> {
        #[cfg(feature = "motion")]
        let motion = self
            .motion
            .map(|(settings, preference)| dockspace::MotionFrame {
                now: self.now(cx),
                settings,
                preference,
            });
        let metrics = Metrics {
            skin: self.skin.as_ref(),
            panels: &self.panels,
            cx,
        };
        #[cfg(feature = "motion")]
        let layout =
            self.core
                .solve_frame_animated(surface, rect, self.direction, &metrics, motion);
        #[cfg(not(feature = "motion"))]
        let layout = self
            .core
            .solve_frame(surface, rect, self.direction, &metrics);
        layout.ok()
    }

    fn recover_offscreen_floats(&mut self, layout: &SurfaceLayout) -> bool {
        let viewport = layout.padded_bounds;
        if self.core.has_active_gesture() || viewport.width() <= 0.0 || viewport.height() <= 0.0 {
            return false;
        }
        let surface = layout.surface;
        // Core rebase preserves a reachable title. Only rescue fully lost titles,
        // including frames hidden by zoom, without moving any other frame.
        let border = self.core.config().floating_border_width.max(0.0);
        let title_height = f64::from(self.skin.floating_title_height()).max(0.0);
        let mut changed = false;
        for floating in self.core.contained_floatings(surface) {
            let Some(outer) = self.core.floating_bounds(surface, floating) else {
                continue;
            };
            let width = outer.width() - 2.0 * border;
            let height = title_height.min(outer.height() - 2.0 * border);
            if width <= 0.0 || height <= 0.0 {
                continue;
            }
            let Ok(title) = LogicalRect::new(outer.x() + border, outer.y() + border, width, height)
            else {
                continue;
            };
            if title.intersect(viewport).is_some() {
                continue;
            }
            // Fit the restored frame into the viewport so its content is usable below the title.
            let x = outer.x().clamp(
                viewport.x(),
                (viewport.max().x() - outer.width()).max(viewport.x()),
            );
            let y = outer.y().clamp(
                viewport.y(),
                (viewport.max().y() - outer.height()).max(viewport.y()),
            );
            if let Ok(bounds) = LogicalRect::new(x, y, outer.width(), outer.height())
                && bounds != outer
                && self
                    .core
                    .set_floating_bounds(surface, floating, bounds)
                    .is_ok()
            {
                changed = true;
            }
        }
        if changed {
            #[cfg(feature = "motion")]
            self.core.settle_surface_motion(surface);
        }
        changed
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
                    .filter_map(|ghost| ghost.item)
                    .any(|item| old.mounted.contains(&item) && !frame.mounted.contains(&item))
            });
        if self.menu.as_ref().is_some_and(|menu| {
            menu.stamp == stamp && (!menu.is_focused(window) || menu.anchor(&frame).is_none())
        }) {
            self.clear_menu(cx);
        }
        if let Some(slot) = self.windows.get_mut(stamp) {
            first_pop_out_frame =
                slot.frame.is_none() && stamp.surface != self.core.primary_surface();
            slot.frame = Some(frame);
        }
        if self
            .tab_press
            .is_some_and(|press| press.target.stamp == stamp && !press.target.is_live(self, window))
        {
            self.tab_press = None;
        }
        if self
            .last_tab_click
            .is_some_and(|click| click.target.stamp == stamp && !click.target.is_live(self, window))
        {
            self.last_tab_click = None;
        }
        if released || first_pop_out_frame {
            cx.notify();
        }
    }

    pub(crate) fn mounted_frame(&self, stamp: Stamp, window: &Window) -> Option<&FrameGeometry> {
        let slot = self.windows.get(stamp)?;
        let frame = slot.frame.as_ref()?;
        (!slot.closing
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

    pub(crate) fn handle_shortcut(
        &mut self,
        stamp: Stamp,
        key: &Keystroke,
        focused_item: Option<ItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focused_within_surface(stamp, window, cx)
            || self.has_active_gesture()
            || self.menu.as_ref().is_some_and(|menu| menu.stamp == stamp)
            || key.modifiers.alt
            || key.modifiers.function
        {
            return false;
        }
        let ctrl = key.modifiers.control && !key.modifiers.platform;
        let cmd = cfg!(target_os = "macos") && key.modifiers.platform && !key.modifiers.control;
        let surface = stamp.surface;
        let zoomed = match self.core.zoomed(surface) {
            Some(ZoomTarget::Item(item)) => Some(item),
            _ => None,
        };
        let item = zoomed.into_iter().chain(focused_item).find(|&item| {
            self.core
                .item_location(item)
                .is_some_and(|location| location.visible && location.surface == surface)
        });
        match key.key.as_str() {
            "tab" if ctrl => {
                let mut candidates =
                    item.map_or_else(Vec::new, |item| self.enclosing_tabs(surface, item));
                if let Some(focused) = self.focused_node(surface)
                    && !candidates.contains(&focused)
                {
                    candidates.push(focused);
                }
                let Some((node, members)) = candidates.into_iter().find_map(|node| {
                    let mut members = self.core.tabs_members(node)?;
                    members.retain(|member| member.visible);
                    (members.len() >= 2).then_some((node, members))
                }) else {
                    return false;
                };
                let current = item
                    .and_then(|item| members.iter().position(|tab| tab.key == item.into()))
                    .or_else(|| members.iter().position(|tab| tab.selected))
                    .unwrap_or(0);
                let step = if key.modifiers.shift {
                    members.len() - 1
                } else {
                    1
                };
                let next = members[(current + step) % members.len()].key;
                let restored = zoomed.is_some() && self.core.unzoom(surface).unwrap_or(false);
                self.select_tab(node, next, cx).unwrap_or(false) || restored
            }
            "w" if (ctrl || cmd) && !key.modifiers.shift => {
                let scope = if let Some(item) = zoomed {
                    Some(CloseScope::Item(item))
                } else if let Some(item) = item {
                    self.enclosing_tabs(surface, item)
                        .into_iter()
                        .find_map(|node| self.selected_tab_scope(node))
                        .or(Some(CloseScope::Item(item)))
                } else {
                    self.focused_node(surface).and_then(|node| {
                        self.selected_tab_scope(node).or_else(|| {
                            self.last_layout(surface)?
                                .all_panes()
                                .find(|pane| pane.node == node)
                                .map(|pane| CloseScope::Item(pane.item))
                        })
                    })
                };
                let Some(scope) = scope else { return false };
                let pending = self
                    .core
                    .pending_close_plans()
                    .iter()
                    .any(|plan| plan.scope == scope);
                match self.request_close(scope, window, cx) {
                    Ok(CloseOutcome::Closed { items }) => !items.is_empty(),
                    Ok(CloseOutcome::Pending(_)) => !pending,
                    Ok(CloseOutcome::Vetoed) | Err(_) => false,
                }
            }
            _ => false,
        }
    }

    fn enclosing_tabs(&self, surface: SurfaceId, item: ItemId) -> Vec<NodeId> {
        let Some(location) = self.core.item_location(item) else {
            return Vec::new();
        };
        let mut nodes: Vec<_> =
            self.last_layout(surface)
                .into_iter()
                .flat_map(|layout| {
                    layout.all_tabs().filter(|tabs| {
                        tabs.root == location.root
                            && tabs.bounds.intersect(layout.bounds).is_some()
                            && (tabs.node == location.node && location.tab_index.is_some()
                                || tabs.selected.and_then(TabKey::layout_node).is_some_and(
                                    |node| self.core.items_in_node(node).contains(&item),
                                ))
                    })
                })
                .map(|tabs| tabs.node)
                .collect();
        nodes.reverse();
        nodes
    }

    fn selected_tab_scope(&self, node: NodeId) -> Option<CloseScope> {
        self.core
            .tabs_members(node)?
            .into_iter()
            .find(|tab| tab.selected && tab.visible)
            .map(|tab| tab_scope(tab.key))
    }

    pub(crate) fn tab_is_dirty(&self, key: TabKey, cx: &App) -> bool {
        let dirty = |item| {
            self.panels
                .get(&item)
                .is_some_and(|panel| panel.is_dirty(cx))
        };
        match key {
            TabKey::Item(item) => dirty(item),
            TabKey::Layout(node) => self.core.items_in_node(node).into_iter().any(dirty),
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

    pub(crate) fn focus_target(
        &self,
        stamp: Stamp,
        item: ItemId,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        if self
            .windows
            .get(stamp)
            .is_some_and(|slot| !slot.closing && slot.handle == Some(window.window_handle()))
            && self
                .core
                .item_location(item)
                .is_some_and(|location| location.surface == stamp.surface && location.active)
            && self.focused_within_surface(stamp, window, cx)
        {
            self.panels.get(&item)?.focus_handle(cx)
        } else {
            None
        }
    }
}

pub(crate) const fn tab_scope(key: TabKey) -> CloseScope {
    match key {
        TabKey::Item(item) => CloseScope::Item(item),
        TabKey::Layout(node) => CloseScope::Node(node),
    }
}

pub(crate) fn offset_in(rect: LogicalRect, at: LogicalPoint) -> LogicalPoint {
    LogicalPoint::new(at.x() - rect.x(), at.y() - rect.y()).unwrap_or(LogicalPoint::ZERO)
}
