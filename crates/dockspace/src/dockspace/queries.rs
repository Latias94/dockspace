//! Borrowed model queries and structural identities used by hosts.
use super::Dockspace;
use crate::tree::{NodeKind, WorkspaceTree, pinned_prefix_len};
use crate::{
    ClosePolicy, CloseScope, DockEffect, DockError, DockEvent, DragSource, ItemId, LayoutDirection,
    LogicalRect, NodeId, RootId, SolvedTree, SurfaceHitOwner, SurfaceId, SurfaceKind,
    SurfaceLayout, SurfaceRegion, TabKey, TabSelection, ZoomTarget,
};
use std::ops::ControlFlow;

/// Live permissions for one direct tab member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabCapabilities {
    /// Whether this tab is currently pinned at the leading edge of its container.
    pub pinned: bool,
    /// Tab can be pinned under the current policy.
    pub can_pin: bool,
    /// Tab can be unpinned under the current policy.
    pub can_unpin: bool,
    /// Interactive close is permitted for all members.
    pub can_close: bool,
    /// At least one eligible member requires approval and none veto closing.
    pub requires_confirmation: bool,
    /// Can participate in a docking drag.
    pub can_drag: bool,
    /// Can become a contained floating frame.
    pub can_float: bool,
    /// Can become a managed window.
    pub can_pop_out: bool,
    /// Can split away from the owning group.
    pub can_split: bool,
}

/// Borrowed title or an item whose host supplies the title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSource<'a> {
    /// Explicit root title.
    Explicit(&'a str),
    /// Active item to ask for a title.
    Item(ItemId),
}

/// Exact insertion context for verifying a deferred tab drop.
#[derive(Clone, Debug, PartialEq)]
pub struct TabGapIdentity {
    /// Owning group.
    pub tabs: NodeId,
    /// Index in the complete list.
    pub index: usize,
    /// Number of leading pinned tabs in the group when the slot was captured.
    pub pinned_count: usize,
    /// Immediate predecessor, including hidden tabs.
    pub before: Option<TabKey>,
    /// Immediate successor, including hidden tabs.
    pub after: Option<TabKey>,
    /// Measured strip bounds.
    pub header_bounds: LogicalRect,
    /// Visible order when the slot was measured.
    pub visible_tab_keys: Vec<TabKey>,
}

impl Dockspace {
    /// All items in ascending `ItemId` order. [`Self::all_items`] uses layout order.
    pub fn all_items_iter(&self) -> impl Iterator<Item = ItemId> + '_ {
        self.tree.item_generations.keys().copied()
    }

    /// Persistent surfaces in the same order as [`Self::surfaces`].
    pub fn surfaces_iter(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.tree
            .surfaces
            .values()
            .filter(|s| s.kind != SurfaceKind::Provisional)
            .map(|s| s.id)
    }

    /// Whether no items remain, counting hidden and inactive items.
    pub fn is_empty(&self) -> bool {
        self.tree.item_generations.is_empty()
    }

    /// Visits all items in layout order, including hidden and inactive members.
    pub fn visit_items<B>(&self, mut f: impl FnMut(ItemId) -> ControlFlow<B>) -> ControlFlow<B> {
        self.tree
            .surfaces
            .values()
            .flat_map(WorkspaceTree::surface_roots)
            .filter_map(|id| self.tree.roots.get(&id))
            .try_for_each(|r| self.tree.visit_node_items(r.node, &mut f))
    }

    /// Visits active items in model order, respecting zoom and closed drawers.
    pub fn visit_active_items<B>(
        &self,
        surface: SurfaceId,
        mut f: impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.tree.visit_active(surface, &mut f)
    }

    /// Visits a structurally valid source without requiring permission to drag.
    pub fn visit_drag_source_items<B>(
        &self,
        source: DragSource,
        mut f: impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> Result<ControlFlow<B>, DockError> {
        self.drag_source_surface(source)?;
        Ok(crate::interaction::visit_source(&self.tree, source, &mut f))
    }

    /// Visits matching visible keys in model order. Missing groups and anchors yield no keys.
    pub fn visit_matching_tabs<B>(
        &self,
        tabs: NodeId,
        selection: TabSelection,
        direction: LayoutDirection,
        mut f: impl FnMut(TabKey) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let Some(NodeKind::Tabs { children, .. }) = self.tree.nodes.get(&tabs).map(|n| &n.kind)
        else {
            return ControlFlow::Continue(());
        };
        let anchor = match selection {
            TabSelection::All => None,
            TabSelection::Others(key) | TabSelection::RightOf(key) => {
                let Some(index) = children.iter().position(|m| m.key == key) else {
                    return ControlFlow::Continue(());
                };
                Some(index)
            }
        };
        children
            .iter()
            .enumerate()
            .filter(|(i, m)| {
                self.tree.is_tab_key_visible(m.key)
                    && match selection {
                        TabSelection::All => true,
                        TabSelection::Others(_) => Some(*i) != anchor,
                        TabSelection::RightOf(_) if direction == crate::LayoutDirection::Rtl => {
                            Some(*i) < anchor
                        }
                        TabSelection::RightOf(_) => Some(*i) > anchor,
                    }
            })
            .map(|(_, m)| m.key)
            .try_for_each(&mut f)
    }

    /// Whether any member satisfies a predicate.
    pub fn any_in_scope(
        &self,
        scope: CloseScope,
        mut predicate: impl FnMut(ItemId) -> bool,
    ) -> Result<bool, DockError> {
        Ok(self
            .visit_scope_items(scope, |id| {
                if predicate(id) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })?
            .is_break())
    }

    /// Whether all members satisfy a predicate, including vacuous truth for empty scopes.
    pub fn all_in_scope(
        &self,
        scope: CloseScope,
        mut predicate: impl FnMut(ItemId) -> bool,
    ) -> Result<bool, DockError> {
        self.any_in_scope(scope, |id| !predicate(id))
            .map(|any| !any)
    }

    /// Whether this node is an existing tab container, even if empty.
    pub fn has_tabs(&self, tabs: NodeId) -> bool {
        matches!(
            self.tree.nodes.get(&tabs).map(|n| &n.kind),
            Some(NodeKind::Tabs { .. })
        )
    }

    /// Effective visible selection of a tab container.
    pub fn selected_tab(&self, tabs: NodeId) -> Option<TabKey> {
        let NodeKind::Tabs {
            children, selected, ..
        } = &self.tree.nodes.get(&tabs)?.kind
        else {
            return None;
        };
        self.tree.active_tab_key(children, *selected)
    }

    /// Returns whether `key` is a visible direct member of `tabs` accepted by [`Self::select_tab`].
    #[must_use]
    pub fn can_select_tab(&self, tabs: NodeId, key: TabKey) -> bool {
        let Some(NodeKind::Tabs { children, .. }) = self.tree.nodes.get(&tabs).map(|n| &n.kind)
        else {
            return false;
        };
        children.iter().any(|entry| entry.key == key) && self.tree.is_tab_key_visible(key)
    }

    /// First active item in surface traversal order.
    pub fn first_active_item(&self, surface: SurfaceId) -> Option<ItemId> {
        self.visit_active_items(surface, ControlFlow::Break)
            .break_value()
    }

    /// Owning surface and root, including inactive branches.
    pub fn node_location(&self, node: NodeId) -> Option<(SurfaceId, RootId)> {
        self.tree.find_surface_and_root_of_node(node)
    }

    /// Returns the sole open source item, counting inactive tabs but excluding hidden items.
    pub fn single_visible_source_item(&self, source: DragSource) -> Option<ItemId> {
        let mut one = None;
        self.visit_drag_source_items(source, |id| {
            if self.is_item_open(id) && one.replace(id).is_some() {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })
        .ok()?
        .continue_value()?;
        one
    }

    /// Returns whether `key` is a pinned direct member of `tabs`.
    #[must_use]
    pub fn is_tab_pinned(&self, tabs: NodeId, key: TabKey) -> bool {
        let Some(NodeKind::Tabs { children, .. }) = self.tree.nodes.get(&tabs).map(|n| &n.kind)
        else {
            return false;
        };
        children
            .iter()
            .take_while(|entry| entry.pinned)
            .any(|entry| entry.key == key)
    }

    /// Returns the number of pinned tabs in `tabs` (including hidden pinned tabs), or `0` if unknown.
    #[must_use]
    pub fn pinned_tab_count(&self, tabs: NodeId) -> usize {
        let Some(NodeKind::Tabs { children, .. }) = self.tree.nodes.get(&tabs).map(|n| &n.kind)
        else {
            return 0;
        };
        pinned_prefix_len(children)
    }

    /// Returns whether `key` can be pinned in `tabs` under the current policy.
    #[must_use]
    pub fn can_pin_tab(&self, tabs: NodeId, key: TabKey) -> bool {
        !self.policy.locked
            && self
                .drag_source_surface(DragSource::Tab { tabs, key })
                .is_ok()
            && !self.is_tab_pinned(tabs, key)
    }

    /// Returns whether `key` can be unpinned in `tabs` under the current policy.
    #[must_use]
    pub fn can_unpin_tab(&self, tabs: NodeId, key: TabKey) -> bool {
        !self.policy.locked
            && self
                .drag_source_surface(DragSource::Tab { tabs, key })
                .is_ok()
            && self.is_tab_pinned(tabs, key)
    }

    /// Checks direct membership and interactive close policy.
    pub fn can_close_tab(&self, tabs: NodeId, key: TabKey) -> bool {
        self.drag_source_surface(DragSource::Tab { tabs, key })
            .is_ok()
            && self.can_close_scope(key.close_scope()).is_ok()
    }

    /// Returns live capabilities for a direct member, or None for stale identities.
    pub fn tab_capabilities(&self, tabs: NodeId, key: TabKey) -> Option<TabCapabilities> {
        let source = DragSource::Tab { tabs, key };
        self.drag_source_surface(source).ok()?;
        let pinned = self.is_tab_pinned(tabs, key);
        let scope = key.close_scope();
        let can_close = self.can_close_scope(scope).is_ok();
        Some(TabCapabilities {
            pinned,
            can_pin: !self.policy.locked && !pinned,
            can_unpin: !self.policy.locked && pinned,
            can_close,
            requires_confirmation: can_close
                && self
                    .any_in_scope(scope, |id| {
                        self.policy.effective_close(id) == ClosePolicy::Confirm
                    })
                    .ok()?,
            can_drag: self.can_drag(source).is_ok(),
            can_float: self.can_float(source).is_ok(),
            can_pop_out: self.can_pop_out(source).is_ok(),
            can_split: self.can_split_tab(tabs, key).is_ok(),
        })
    }

    /// Appends pending events to the caller's vector, retaining queue capacity.
    pub fn drain_events_into(&mut self, out: &mut Vec<DockEvent>) {
        self.detach_aborted_transaction();
        out.append(&mut self.events);
    }

    /// Appends pending effects to the caller's vector, retaining queue capacity.
    pub fn drain_effects_into(&mut self, out: &mut Vec<DockEffect>) {
        self.detach_aborted_transaction();
        out.append(&mut self.effects);
    }

    /// Borrowed drag title, preferring named layouts and roots over their active item.
    pub fn drag_title_source(&self, source: DragSource) -> Option<TitleSource<'_>> {
        let surface = self.drag_source_surface(source).ok()?;
        let node = match source {
            DragSource::Pane(node) => node,
            DragSource::Tabs(tabs) => {
                return self.drag_title_source(DragSource::Tab {
                    tabs,
                    key: self.selected_tab(tabs)?,
                });
            }
            DragSource::Tab {
                key: TabKey::Item(item),
                ..
            } => return Some(TitleSource::Item(item)),
            DragSource::Tab {
                tabs,
                key: TabKey::Layout(node),
            } => {
                let NodeKind::Tabs { children, .. } = &self.tree.nodes.get(&tabs)?.kind else {
                    return None;
                };
                if let Some(title) = children
                    .iter()
                    .find(|m| m.key == TabKey::Layout(node))?
                    .layout_title
                    .as_deref()
                    .filter(|title| !title.trim().is_empty())
                {
                    return Some(TitleSource::Explicit(title));
                }
                node
            }
            DragSource::Root(root) => return self.root_title_source(root),
            DragSource::Floating(id) => {
                return self.root_title_source(self.floating_root(surface, id)?);
            }
        };
        self.tree
            .visit_active_node(node, &mut ControlFlow::Break)
            .break_value()
            .map(TitleSource::Item)
    }

    /// Explicit root title, falling back to its first active item.
    pub fn root_title_source(&self, root: RootId) -> Option<TitleSource<'_>> {
        let root = self.tree.roots.get(&root)?;
        root.title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(TitleSource::Explicit)
            .or_else(|| {
                self.tree
                    .visit_active_node(root.node, &mut ControlFlow::Break)
                    .break_value()
                    .map(TitleSource::Item)
            })
    }

    /// Title of the main root, with an active item fallback for rootless surfaces.
    pub fn surface_title_source(&self, surface: SurfaceId) -> Option<TitleSource<'_>> {
        self.main_root(surface)
            .and_then(|id| self.root_title_source(id))
            .or_else(|| self.first_active_item(surface).map(TitleSource::Item))
    }

    /// Resolves a focus candidate in a presented frame, honoring item zoom and occlusion.
    pub fn resolve_focus_target(&self, layout: &SurfaceLayout, node: NodeId) -> Option<NodeId> {
        if let Some(ZoomTarget::Item(id)) = layout.zoomed {
            return layout
                .pane(id)
                .filter(|_| layout.is_pane_focusable(id))
                .map(|p| p.node);
        }
        if layout.is_tabs_focusable(node) {
            return Some(node);
        }
        layout
            .all_panes()
            .find(|p| p.node == node && layout.is_pane_focusable(p.item))?;
        let mut child = node;
        while let Some(parent) = self.tree.parent_node(child) {
            if layout.node_bounds(parent).is_none() {
                break;
            }
            if layout.tabs(parent).is_some() {
                return layout.is_tabs_focusable(parent).then_some(parent);
            }
            child = parent;
        }
        Some(node)
    }

    /// First focusable group, preferring central and main groups, then bare panes.
    pub fn first_focusable(&self, layout: &SurfaceLayout) -> Option<NodeId> {
        layout
            .main
            .iter()
            .flat_map(|t| &t.tabs)
            .find(|t| t.is_central && layout.tabs_focusable(t))
            .or_else(|| {
                layout
                    .main
                    .iter()
                    .flat_map(|t| &t.tabs)
                    .find(|t| layout.tabs_focusable(t))
            })
            .or_else(|| layout.all_tabs().find(|t| layout.tabs_focusable(t)))
            .map(|t| t.node)
            .or_else(|| {
                layout
                    .all_panes()
                    .find_map(|p| self.resolve_focus_target(layout, p.node))
            })
    }

    fn live_focus_node(&self, layout: &SurfaceLayout, root: crate::RootId, node: NodeId) -> bool {
        if self.node_location(node) != Some((layout.surface, root)) {
            return false;
        }
        let surface = &self.tree.surfaces[&layout.surface];
        let start = match surface.zoomed {
            Some(ZoomTarget::Item(item)) => {
                return self
                    .item_location(item)
                    .is_some_and(|loc| loc.node == node && loc.active);
            }
            Some(ZoomTarget::Node(id)) => id,
            Some(ZoomTarget::Root(id)) => {
                if id != root {
                    return false;
                }
                self.tree.roots[&root].node
            }
            None => {
                if surface
                    .edge_docks
                    .values()
                    .any(|d| d.root == root && !d.open)
                {
                    return false;
                }
                self.tree.roots[&root].node
            }
        };
        self.tree.is_node_active_in_root(start, node) && self.tree.is_node_visible(node)
    }

    fn first_focusable_in_tree(&self, layout: &SurfaceLayout, tree: &SolvedTree) -> Option<NodeId> {
        if let Some(ZoomTarget::Item(item)) = layout.zoomed {
            return layout
                .pane(item)
                .filter(|p| {
                    self.live_focus_node(layout, p.root, p.node) && layout.is_pane_focusable(item)
                })
                .map(|p| p.node);
        }
        tree.tabs
            .iter()
            .find(|t| {
                t.is_central
                    && self.live_focus_node(layout, t.root, t.node)
                    && self.selected_tab(t.node) == t.selected
                    && layout.tabs_focusable(t)
            })
            .or_else(|| {
                tree.tabs.iter().find(|t| {
                    self.live_focus_node(layout, t.root, t.node)
                        && self.selected_tab(t.node) == t.selected
                        && layout.tabs_focusable(t)
                })
            })
            .map(|t| t.node)
            .or_else(|| {
                tree.panes
                    .iter()
                    .filter(|p| {
                        p.tabs_node.is_none() && self.live_focus_node(layout, p.root, p.node)
                    })
                    .find_map(|p| self.resolve_focus_target(layout, p.node))
            })
    }

    /// Returns focusable top-level regions on `layout` (`Main`, open edge drawers, and
    /// contained floating frames) for region-level keyboard navigation.
    #[must_use]
    pub fn focusable_regions(&self, layout: &SurfaceLayout) -> Vec<SurfaceRegion> {
        let mut regions = Vec::new();
        self.focusable_regions_into(layout, &mut regions);
        regions
    }

    /// Populates `out` with focusable top-level regions on `layout`, reusing `out`'s allocation.
    ///
    /// When zoomed, emits at most a single [`SurfaceHitOwner::Main`] region. Otherwise emits
    /// [`SurfaceHitOwner::Main`], open non-auto-collapsed edge docks, and live contained floating
    /// frames in live Z-order, skipping regions that are empty, removed, or fully occluded by
    /// upper layers. Non-frontmost floating frames carry `raise_floating: Some(floating_id)`.
    pub fn focusable_regions_into(&self, layout: &SurfaceLayout, out: &mut Vec<SurfaceRegion>) {
        out.clear();
        let Some(live_surface) = self.tree.surfaces.get(&layout.surface) else {
            return;
        };
        if layout.zoomed != live_surface.zoomed {
            return;
        }
        if layout.zoomed.is_some() {
            if let Some(main) = &layout.main
                && let Some(focus_node) = self.first_focusable_in_tree(layout, main)
            {
                out.push(SurfaceRegion {
                    owner: SurfaceHitOwner::Main,
                    focus_node,
                    raise_floating: None,
                });
            }
            return;
        }
        let live_contained = &live_surface.contained;
        let live_matches_layout = live_contained.len() == layout.contained.len()
            && live_contained
                .iter()
                .zip(&layout.contained)
                .all(|(live, solved)| live.id == solved.id);
        if live_matches_layout {
            if let Some(main) = &layout.main
                && !layout.is_rect_fully_occluded_by_upper_layers(
                    layout.main_bounds,
                    SurfaceHitOwner::Main,
                )
                && let Some(focus_node) = self.first_focusable_in_tree(layout, main)
            {
                out.push(SurfaceRegion {
                    owner: SurfaceHitOwner::Main,
                    focus_node,
                    raise_floating: None,
                });
            }
            for dock in &layout.edge_docks {
                if !dock.open || dock.auto_collapsed {
                    continue;
                }
                let owner = dock.owner();
                if layout.is_rect_fully_occluded_by_upper_layers(dock.bounds, owner) {
                    continue;
                }
                if let Some(tree) = &dock.tree
                    && let Some(focus_node) = self.first_focusable_in_tree(layout, tree)
                {
                    out.push(SurfaceRegion {
                        owner,
                        focus_node,
                        raise_floating: None,
                    });
                }
            }
            for frame in &layout.contained {
                let owner = SurfaceHitOwner::Floating(frame.id);
                if layout.is_rect_fully_occluded_by_upper_layers(frame.clip_bounds, owner) {
                    continue;
                }
                if let Some(focus_node) = self.first_focusable_in_tree(layout, &frame.tree) {
                    out.push(SurfaceRegion {
                        owner,
                        focus_node,
                        raise_floating: (!frame.is_frontmost).then_some(frame.id),
                    });
                }
            }
            return;
        }

        // Same-frame Z-order or floating removal diverged from `layout.contained`:
        // evaluate occlusion and frontmost status against live `contained` order with zero allocs.
        if let Some(main) = &layout.main
            && !Self::is_rect_occluded_live(
                layout,
                live_contained,
                layout.main_bounds,
                SurfaceHitOwner::Main,
            )
            && let Some(focus_node) = self.first_focusable_in_tree_live(
                layout,
                live_contained,
                SurfaceHitOwner::Main,
                layout.main_bounds,
                main,
            )
        {
            out.push(SurfaceRegion {
                owner: SurfaceHitOwner::Main,
                focus_node,
                raise_floating: None,
            });
        }
        for dock in &layout.edge_docks {
            if !dock.open || dock.auto_collapsed {
                continue;
            }
            let owner = dock.owner();
            if Self::is_rect_occluded_live(layout, live_contained, dock.bounds, owner) {
                continue;
            }
            if let Some(tree) = &dock.tree
                && let Some(focus_node) = self.first_focusable_in_tree_live(
                    layout,
                    live_contained,
                    owner,
                    dock.bounds,
                    tree,
                )
            {
                out.push(SurfaceRegion {
                    owner,
                    focus_node,
                    raise_floating: None,
                });
            }
        }
        let live_frontmost = live_contained.last().map(|frame| frame.id);
        for live_frame in live_contained {
            let Some(frame) = layout.floating(live_frame.id) else {
                continue;
            };
            let owner = SurfaceHitOwner::Floating(frame.id);
            if Self::is_rect_occluded_live(layout, live_contained, frame.clip_bounds, owner) {
                continue;
            }
            if let Some(focus_node) = self.first_focusable_in_tree_live(
                layout,
                live_contained,
                owner,
                frame.clip_bounds,
                &frame.tree,
            ) {
                out.push(SurfaceRegion {
                    owner,
                    focus_node,
                    raise_floating: (live_frontmost != Some(frame.id)).then_some(frame.id),
                });
            }
        }
    }

    fn is_rect_occluded_live(
        layout: &SurfaceLayout,
        live_contained: &[crate::tree::ContainedFloating],
        rect: LogicalRect,
        owner: SurfaceHitOwner,
    ) -> bool {
        match owner {
            SurfaceHitOwner::Floating(id) => {
                let Some(live_idx) = live_contained.iter().position(|frame| frame.id == id) else {
                    return true;
                };
                let covers = live_contained[live_idx + 1..]
                    .iter()
                    .filter_map(|upper| layout.floating(upper.id).map(|f| f.clip_bounds));
                SurfaceLayout::rect_fully_covered_by(rect, covers)
            }
            SurfaceHitOwner::Main | SurfaceHitOwner::DockedEdge(_) => {
                let islands = layout
                    .edge_docks
                    .iter()
                    .filter(|dock| {
                        dock.is_island() && (dock.open || dock.collapsed_strip_bounds.is_some())
                    })
                    .map(|dock| dock.bounds);
                let floats = live_contained
                    .iter()
                    .filter_map(|frame| layout.floating(frame.id).map(|f| f.clip_bounds));
                SurfaceLayout::rect_fully_covered_by(rect, islands.chain(floats))
            }
            SurfaceHitOwner::IslandEdge(root) => {
                let mut above = false;
                let islands = layout
                    .edge_docks
                    .iter()
                    .filter(|dock| {
                        dock.is_island() && (dock.open || dock.collapsed_strip_bounds.is_some())
                    })
                    .filter_map(move |dock| {
                        let cover = above.then_some(dock.bounds);
                        above |= dock.root == root;
                        cover
                    });
                let floats = live_contained
                    .iter()
                    .filter_map(|frame| layout.floating(frame.id).map(|f| f.clip_bounds));
                SurfaceLayout::rect_fully_covered_by(rect, islands.chain(floats))
            }
        }
    }

    fn rect_visible_live(
        layout: &SurfaceLayout,
        live_contained: &[crate::tree::ContainedFloating],
        owner: SurfaceHitOwner,
        owner_clip: LogicalRect,
        rect: LogicalRect,
    ) -> bool {
        rect.intersect(owner_clip).is_some_and(|visible| {
            visible.width() > 0.5
                && visible.height() > 0.5
                && !Self::is_rect_occluded_live(layout, live_contained, visible, owner)
        })
    }

    fn first_focusable_in_tree_live(
        &self,
        layout: &SurfaceLayout,
        live_contained: &[crate::tree::ContainedFloating],
        owner: SurfaceHitOwner,
        owner_clip: LogicalRect,
        tree: &crate::SolvedTree,
    ) -> Option<NodeId> {
        let tabs_focusable = |tabs: &crate::SolvedTabs| {
            let visible =
                |rect| Self::rect_visible_live(layout, live_contained, owner, owner_clip, rect);
            self.live_focus_node(layout, tabs.root, tabs.node)
                && tabs.selected.is_some()
                && self.selected_tab(tabs.node) == tabs.selected
                && (tabs.header_clip_bounds.is_some_and(visible)
                    || layout.tabs_content_clip(tabs).is_some_and(visible))
        };
        tree.tabs
            .iter()
            .find(|tabs| tabs.is_central && tabs_focusable(tabs))
            .or_else(|| tree.tabs.iter().find(|tabs| tabs_focusable(tabs)))
            .map(|tabs| tabs.node)
            .or_else(|| {
                tree.panes
                    .iter()
                    .filter(|p| self.live_focus_node(layout, p.root, p.node))
                    .find_map(|pane| match pane.tabs_node {
                        Some(node) => tree
                            .tabs
                            .iter()
                            .find(|t| t.node == node)
                            .is_some_and(&tabs_focusable)
                            .then_some(node),
                        None => Self::rect_visible_live(
                            layout,
                            live_contained,
                            owner,
                            owner_clip,
                            pane.clip_bounds,
                        )
                        .then_some(pane.node),
                    })
            })
    }

    /// Records both immediate neighbors and the entire visible order.
    pub fn capture_tab_gap_identity(
        &self,
        tabs: NodeId,
        index: usize,
        header_bounds: LogicalRect,
    ) -> Option<TabGapIdentity> {
        let NodeKind::Tabs { children, .. } = &self.tree.nodes.get(&tabs)?.kind else {
            return None;
        };
        (index <= children.len()).then(|| TabGapIdentity {
            tabs,
            index,
            pinned_count: pinned_prefix_len(children),
            header_bounds,
            before: index.checked_sub(1).map(|i| children[i].key),
            after: children.get(index).map(|c| c.key),
            visible_tab_keys: children
                .iter()
                .map(|c| c.key)
                .filter(|&k| self.tree.is_tab_key_visible(k))
                .collect(),
        })
    }

    /// Rechecks a deferred slot against current membership and measured bounds.
    pub fn validate_tab_gap_identity(
        &self,
        gap: &TabGapIdentity,
        header_bounds: LogicalRect,
    ) -> bool {
        let Some(NodeKind::Tabs { children, .. }) = self.tree.nodes.get(&gap.tabs).map(|n| &n.kind)
        else {
            return false;
        };
        gap.header_bounds == header_bounds
            && gap.index <= children.len()
            && gap.pinned_count == pinned_prefix_len(children)
            && gap.before == gap.index.checked_sub(1).map(|i| children[i].key)
            && gap.after == children.get(gap.index).map(|c| c.key)
            && children
                .iter()
                .map(|c| c.key)
                .filter(|&k| self.tree.is_tab_key_visible(k))
                .eq(gap.visible_tab_keys.iter().copied())
    }
}
