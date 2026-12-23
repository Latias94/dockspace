//! Panel registration, docking layout edits, and persistence.

#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
use dockspace::{
    DockError, DockLayout, DockSide, Dockspace, DragSource, DropZone, EdgeDockMode, EdgeDockSpec,
    FloatingId, ItemId, LogicalRect, NodeId, PaneSizing, RootId, SolvedTabs, SurfaceId, TabKey,
    ZoomTarget,
};
use gpui::{App, Context, Entity, SharedString, Window};

use crate::multiview_bridge::programmatic_pop_out_placement;
use crate::panel::{DockPanel, DockPanelHandle};

use super::{DockWorkspace, LivePreviewMount};

impl DockWorkspace {
    /// Registers a concrete GPUI panel entity under `item`.
    pub fn register_panel<P: DockPanel>(
        &mut self,
        item: ItemId,
        panel: Entity<P>,
        cx: &mut Context<Self>,
    ) {
        self.register_panel_handle(item, DockPanelHandle::new(panel), cx);
    }

    /// Registers a type-erased [`DockPanelHandle`] under `item`.
    /// Replacing an existing entity renews the slot's close instance so pending approvals from
    /// the previous panel cannot close the new occupant.
    pub fn register_panel_handle(
        &mut self,
        item: ItemId,
        handle: DockPanelHandle,
        cx: &mut Context<Self>,
    ) {
        let renewed = self
            .panels
            .get(&item)
            .is_some_and(|old| old.view().entity_id() != handle.view().entity_id())
            && self.dockspace.renew_item_instance(item);
        std::rc::Rc::make_mut(&mut self.panels).insert(item, handle);
        if renewed && self.cancel_stale_primary_close() {
            self.sync_and_notify(cx);
        } else {
            cx.notify();
        }
    }

    /// Removes a panel registration, revoking pending close approvals tied to the previous panel.
    pub fn unregister_panel(&mut self, item: ItemId) -> Option<DockPanelHandle> {
        let panel = std::rc::Rc::make_mut(&mut self.panels).remove(&item)?;
        self.dockspace.renew_item_instance(item);
        self.cancel_stale_primary_close();
        Some(panel)
    }

    /// Looks up a registered panel handle by [`ItemId`].
    #[must_use]
    pub fn panel(&self, item: ItemId) -> Option<DockPanelHandle> {
        self.panels.get(&item).cloned()
    }

    pub(super) fn detached_panel(&self, item: ItemId) -> Option<&LivePreviewMount> {
        self.live_preview_mount
            .as_ref()
            .filter(|detached| detached.item == item)
    }

    pub(crate) fn detached_panel_title(&self, item: ItemId) -> Option<SharedString> {
        Some(self.detached_panel(item)?.title.clone())
    }

    fn visible_items_in_tab(&self, key: TabKey) -> impl Iterator<Item = ItemId> + '_ {
        self.dockspace
            .close_scope_items(key.close_scope())
            .unwrap_or_default()
            .into_iter()
            .filter(|&item| self.dockspace.is_item_open(item))
    }

    pub(crate) fn can_zoom_target_in_chrome(
        &self,
        surface: SurfaceId,
        target: ZoomTarget,
        cx: &App,
    ) -> bool {
        self.dockspace.can_zoom(surface, target).is_ok() && self.zoom_panels_allow(target, cx)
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
        self.can_zoom_target_in_chrome(surface, ZoomTarget::Node(node), cx)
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

    /// Activates `item`, selecting all ancestor tabs (including nested layout tabs) and emitting [`DockEffect::FocusItem`](dockspace::DockEffect::FocusItem).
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
                // A selected layout's old pane positions can lie entirely outside its new
                // wrapper. Start at the new geometry so the first frame keeps keyboard focus.
                #[cfg(feature = "motion")]
                if matches!(key, TabKey::Layout(_)) && item.is_some() {
                    self.dockspace.settle_surface_motion(loc.surface);
                }
                self.focused_nodes.entry(loc.surface).or_default().node = Some(loc.node);
            }
            self.sync_and_notify(cx);
        }
        Ok(changed)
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

    fn run_workspace_transition<R>(
        &mut self,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Dockspace) -> Result<R, DockError>,
    ) -> Result<R, DockError> {
        self.ensure_bound_core(cx);
        let slots = self.existing_window_slots();
        let (result, plan) = self.session.run_workspace_transition(
            &mut self.dockspace,
            &mut self.close,
            &slots,
            None,
            apply,
        )?;
        self.finish_workspace_transition(plan, cx);
        self.sync_and_notify(cx);
        Ok(result)
    }

    /// Replaces the docking layout and reconciles its windows.
    pub fn reset_layout(
        &mut self,
        layout: DockLayout,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.run_workspace_transition(cx, |dockspace| dockspace.reset_layout(layout))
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

    /// Returns whether `key` is pinned at the leading edge of `tabs_node`.
    #[must_use]
    pub fn is_tab_pinned(&self, tabs_node: NodeId, key: TabKey) -> bool {
        self.dockspace.is_tab_pinned(tabs_node, key)
    }

    /// Sets whether `key` is pinned at the leading edge of `tabs_node`.
    pub fn set_tab_pinned(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.dockspace.set_tab_pinned(tabs_node, key, pinned)?;
        if self.dockspace.selected_tab(tabs_node) == Some(key) {
            self.reveal_tab_in_scroll(tabs_node, key);
        }
        self.sync_and_notify(cx);
        Ok(())
    }

    /// Pins `key` to the leading edge of `tabs_node`.
    pub fn pin_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.set_tab_pinned(tabs_node, key, true, cx)
    }

    /// Unpins `key` inside `tabs_node`.
    pub fn unpin_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.set_tab_pinned(tabs_node, key, false, cx)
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

    /// Switches between a reserved edge dock and an elevated island on `surface`.
    pub fn toggle_edge_dock_mode(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        cx: &mut Context<Self>,
    ) -> Result<EdgeDockMode, DockError> {
        let resizing = self.dockspace.is_resizing();
        let mode = self.dockspace.toggle_edge_dock_mode(surface, side)?;
        if resizing && !self.dockspace.is_resizing() {
            self.clear_gesture_state();
        }
        self.resize_hover.reset();
        self.hovered_tab = None;
        self.measured_tab_bars.remove(&surface);
        if let Some(instance) = self.current_surface_instance(surface)
            && let Some(record) = self.window_record_mut(instance)
        {
            record.drop_hitboxes.clear();
        }
        self.sync_and_notify(cx);
        Ok(mode)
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
        let title = key.item().map(|item| self.title_for_item(item, cx));
        let bounds = LogicalRect::new(96.0, 72.0, 460.0, 320.0).expect("valid float bounds");
        let id = self.dockspace.float_source(
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            surface,
            bounds,
            title,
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

    /// Pops one tab out into a new OS window (emits [`DockEffect::OpenSurface`](dockspace::DockEffect::OpenSurface)).
    pub fn pop_out_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<SurfaceId, DockError> {
        let title = key.item().map(|item| self.title_for_item(item, cx));
        let min_sizing = key
            .item()
            .and_then(|id| self.panels.get(&id))
            .map(|h| h.sizing(cx));
        let logical =
            Self::preferred_pop_out_logical_rect(None, min_sizing, (140.0, 120.0), (560.0, 420.0));
        let (preferred, origin_display) = programmatic_pop_out_placement(logical, window, cx);
        let surface = self.dockspace.pop_out_with_placement(
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            preferred,
            title,
        )?;
        self.sync_programmatic_pop_out(surface, origin_display, cx);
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
        let (preferred, origin_display) = programmatic_pop_out_placement(logical, window, cx);
        let surface = self.dockspace.pop_out_with_placement(
            DragSource::Floating(floating),
            preferred,
            Some(title.to_string()),
        )?;
        self.sync_programmatic_pop_out(surface, origin_display, cx);
        Ok(surface)
    }

    pub(crate) fn has_live_primary_window(&self) -> bool {
        self.window_record(self.dockspace.primary_surface())
            .is_some()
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
    ///
    /// Fails with [`DockError::PolicyRejected`] if the primary window has closed or has not
    /// been mounted yet.
    pub fn dock_surface_back_to_primary(
        &mut self,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        if !self.has_live_primary_window() {
            return Err(DockError::PolicyRejected("primary window is unavailable"));
        }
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

    pub(super) fn title_for_item(&self, item: ItemId, cx: &App) -> String {
        self.panels.get(&item).map_or_else(
            || {
                format!(
                    "{}{}",
                    crate::skin::frame_style(self.skin.as_ref(), cx)
                        .labels
                        .default_panel_prefix,
                    item.get()
                )
            },
            |panel| panel.title_text(cx).to_string(),
        )
    }

    pub(super) fn title_for_floating(&self, floating: FloatingId, cx: &App) -> SharedString {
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
        SharedString::from(format!(
            "{}{}",
            crate::skin::frame_style(self.skin.as_ref(), cx)
                .labels
                .default_floating_prefix,
            floating.get()
        ))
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
        self.load_document_with_policy(doc, keys, UnknownKeyPolicy::KeepVisible, is_known, cx)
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
        self.run_workspace_transition(cx, |dockspace| {
            dockspace.load_document_with_policy(doc, keys, unknown_policy, is_known)
        })
    }
}
