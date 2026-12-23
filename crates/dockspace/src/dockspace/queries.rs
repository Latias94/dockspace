//! Borrowed model queries and structural identities used by hosts.
use super::Dockspace;
use crate::tree::{NodeKind, WorkspaceTree};
use crate::{
    ClosePolicy, CloseScope, DockEffect, DockError, DockEvent, DragSource, ItemId, LayoutDirection,
    LogicalRect, NodeId, RootId, SurfaceId, SurfaceKind, SurfaceLayout, TabKey, TabSelection,
    ZoomTarget,
};
use std::ops::ControlFlow;

/// Live permissions for one direct tab member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabCapabilities {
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
        let scope = key.close_scope();
        let can_close = self.can_close_scope(scope).is_ok();
        Some(TabCapabilities {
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
        let main = || {
            layout
                .main
                .iter()
                .flat_map(|t| &t.tabs)
                .filter(|t| layout.is_tabs_focusable(t.node))
        };
        main()
            .find(|t| t.is_central)
            .or_else(|| main().next())
            .or_else(|| layout.all_tabs().find(|t| layout.is_tabs_focusable(t.node)))
            .map(|t| t.node)
            .or_else(|| {
                layout
                    .all_panes()
                    .find_map(|p| self.resolve_focus_target(layout, p.node))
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
            && gap.before == gap.index.checked_sub(1).map(|i| children[i].key)
            && gap.after == children.get(gap.index).map(|c| c.key)
            && children
                .iter()
                .map(|c| c.key)
                .filter(|&k| self.tree.is_tab_key_visible(k))
                .eq(gap.visible_tab_keys.iter().copied())
    }
}
