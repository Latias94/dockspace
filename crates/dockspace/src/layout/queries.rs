//! Read-only spatial and visibility queries over a solved [`SurfaceLayout`].

use std::collections::BTreeMap;

use super::measure;
use super::{
    DragSource, ItemId, LogicalPoint, LogicalRect, NodeId, ResolvedGridShape, RootId,
    SolvedJunction, SolvedPane, SolvedSplitter, SolvedTabs, SolvedTree, SurfaceHitOwner,
    SurfaceLayout,
};

impl SurfaceLayout {
    pub(crate) fn measured(&self, id: NodeId) -> Option<measure::ResolvedBounds> {
        self.trees().find_map(|t| t.measured.get(&id).copied())
    }

    pub(crate) fn grid_shapes(
        &self,
        frozen: &BTreeMap<NodeId, ResolvedGridShape>,
    ) -> BTreeMap<NodeId, ResolvedGridShape> {
        let mut shapes = frozen.clone();
        for tree in self.trees() {
            shapes.extend(&tree.grid_shapes);
        }
        shapes
    }

    fn trees(&self) -> impl Iterator<Item = &SolvedTree> {
        let drawers = |island| {
            self.edge_docks
                .iter()
                .filter(move |dock| dock.is_island() == island)
                .filter_map(|dock| dock.tree.as_ref())
        };
        drawers(false)
            .chain(self.main.iter())
            .chain(drawers(true))
            .chain(self.contained.iter().map(|frame| &frame.tree))
    }

    /// Returns the frontmost layer at a surface-local point, including opaque collapsed strips.
    pub fn topmost_hit_owner(&self, point: LogicalPoint) -> Option<SurfaceHitOwner> {
        self.hit_owner_at(point, None)
    }

    pub(crate) fn hit_owner_at(
        &self,
        point: LogicalPoint,
        excluded: Option<DragSource>,
    ) -> Option<SurfaceHitOwner> {
        for frame in self.contained.iter().rev() {
            if frame.clip_bounds.contains(point)
                && excluded != Some(DragSource::Floating(frame.id))
                && excluded != Some(DragSource::Root(frame.root))
            {
                return Some(SurfaceHitOwner::Floating(frame.id));
            }
        }
        for island in [true, false] {
            if let Some(dock) = self.edge_docks.iter().rev().find(|dock| {
                dock.is_island() == island
                    && (dock.open || dock.collapsed_strip_bounds.is_some())
                    && dock.bounds.contains(point)
                    && excluded != Some(DragSource::Root(dock.root))
            }) {
                return Some(dock.owner());
            }
        }
        self.main_bounds
            .contains(point)
            .then_some(SurfaceHitOwner::Main)
    }

    /// Frontmost layer after removing a dragged frame or drawer from hit testing.
    pub fn hit_owner_excluding(
        &self,
        point: LogicalPoint,
        excluded: DragSource,
    ) -> Option<SurfaceHitOwner> {
        self.hit_owner_at(point, Some(excluded))
    }

    /// Layer displaying this root. Zoom presents only the zoomed target's root as main.
    pub fn owner_for_root(&self, root: RootId) -> Option<SurfaceHitOwner> {
        if let Some(frame) = self.contained.iter().find(|frame| frame.root == root) {
            return Some(SurfaceHitOwner::Floating(frame.id));
        }
        if let Some(dock) = self.edge_docks.iter().find(|dock| dock.root == root) {
            return Some(dock.owner());
        }
        (self.main_root == Some(root)).then_some(SurfaceHitOwner::Main)
    }

    /// Current clip of this layer, including closed drawer strips.
    pub fn owner_clip(&self, owner: SurfaceHitOwner) -> Option<LogicalRect> {
        match owner {
            SurfaceHitOwner::Main => Some(self.main_bounds),
            SurfaceHitOwner::Floating(id) => self
                .contained
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.clip_bounds),
            SurfaceHitOwner::IslandEdge(_) | SurfaceHitOwner::DockedEdge(_) => self
                .edge_docks
                .iter()
                .find(|dock| dock.owner() == owner)
                .map(|dock| dock.bounds),
        }
    }

    /// Tree on the exact requested layer. Closed strips have no tree.
    pub fn owner_tree(&self, owner: SurfaceHitOwner) -> Option<&SolvedTree> {
        match owner {
            SurfaceHitOwner::Main => self.main.as_ref(),
            SurfaceHitOwner::Floating(id) => self
                .contained
                .iter()
                .find(|frame| frame.id == id)
                .map(|frame| &frame.tree),
            SurfaceHitOwner::IslandEdge(_) | SurfaceHitOwner::DockedEdge(_) => self
                .edge_docks
                .iter()
                .find(|dock| dock.owner() == owner && dock.open)?
                .tree
                .as_ref(),
        }
    }

    /// Tests coverage by the union of opaque layers painted above `owner`.
    pub fn is_rect_fully_occluded_by_upper_layers(
        &self,
        rect: LogicalRect,
        owner: SurfaceHitOwner,
    ) -> bool {
        self.is_rect_fully_occluded_by_upper_layers_excluding(rect, owner, None)
    }

    pub(crate) fn upper_layer_bounds(
        &self,
        owner: SurfaceHitOwner,
        excluded_source: Option<DragSource>,
    ) -> impl Iterator<Item = LogicalRect> + '_ {
        let islands = self
            .edge_docks
            .iter()
            .filter(|dock| dock.is_island() && (dock.open || dock.collapsed_strip_bounds.is_some()))
            .filter(move |dock| excluded_source != Some(DragSource::Root(dock.root)))
            .map(|dock| (dock.owner(), dock.bounds));
        let frames = self
            .contained
            .iter()
            .filter(move |frame| {
                excluded_source != Some(DragSource::Floating(frame.id))
                    && excluded_source != Some(DragSource::Root(frame.root))
            })
            .map(|frame| (SurfaceHitOwner::Floating(frame.id), frame.clip_bounds));
        let mut above = matches!(
            owner,
            SurfaceHitOwner::Main | SurfaceHitOwner::DockedEdge(_)
        );
        islands.chain(frames).filter_map(move |(layer, cover)| {
            let visible = above.then_some(cover);
            above |= layer == owner;
            visible
        })
    }

    fn is_rect_fully_occluded_by_upper_layers_excluding(
        &self,
        rect: LogicalRect,
        owner: SurfaceHitOwner,
        excluded_source: Option<DragSource>,
    ) -> bool {
        Self::rect_fully_covered_by(rect, self.upper_layer_bounds(owner, excluded_source))
    }

    /// Iterates every active [`SolvedPane`] across edge docks, main tree, and contained floats in paint order.
    pub fn all_panes(&self) -> impl Iterator<Item = &SolvedPane> {
        self.trees().flat_map(|tree| &tree.panes)
    }

    /// Iterates every visible [`SolvedTabs`] container across edge docks, main tree, and contained floats in paint order.
    pub fn all_tabs(&self) -> impl Iterator<Item = &SolvedTabs> {
        self.trees().flat_map(|tree| &tree.tabs)
    }

    /// Active tab container in this frame.
    pub fn tabs(&self, node: NodeId) -> Option<&SolvedTabs> {
        self.all_tabs().find(|tabs| tabs.node == node)
    }

    /// Active pane in this frame.
    pub fn pane(&self, item: ItemId) -> Option<&SolvedPane> {
        self.all_panes().find(|pane| pane.item == item)
    }

    /// Source allocation used to size a drag preview.
    pub fn drag_source_bounds(&self, source: DragSource) -> Option<LogicalRect> {
        match source {
            DragSource::Floating(id) => self
                .contained
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.outer_bounds),
            DragSource::Root(root) => match self.owner_for_root(root)? {
                SurfaceHitOwner::Floating(id) => self.drag_source_bounds(DragSource::Floating(id)),
                owner => self.owner_clip(owner),
            },
            DragSource::Tabs(tabs) => self.tabs(tabs).map(|t| t.bounds),
            DragSource::Tab { tabs, key } => self
                .tabs(tabs)
                .filter(|t| t.members.iter().any(|member| member.key == key))
                .map(|t| t.bounds),
            DragSource::Pane(node) => self
                .all_panes()
                .find(|p| p.node == node && p.is_bare_pane)
                .map(|p| p.layout_bounds),
        }
    }

    fn visible_in_root(
        &self,
        root: RootId,
        rect: LogicalRect,
        excluded_source: Option<DragSource>,
    ) -> bool {
        if self
            .edge_docks
            .iter()
            .any(|dock| dock.root == root && (!dock.open || dock.auto_collapsed))
        {
            return false;
        }
        let Some(owner) = self.owner_for_root(root) else {
            return false;
        };
        if excluded_source == Some(DragSource::Root(root))
            || matches!(owner, SurfaceHitOwner::Floating(id) if excluded_source == Some(DragSource::Floating(id)))
        {
            return false;
        }
        self.owner_clip(owner)
            .and_then(|clip| rect.intersect(clip))
            .is_some_and(|visible| {
                visible.width() > 0.5
                    && visible.height() > 0.5
                    && !self.is_rect_fully_occluded_by_upper_layers_excluding(
                        visible,
                        owner,
                        excluded_source,
                    )
            })
    }

    /// Whether an active pane has unoccluded content with both clipped dimensions
    /// greater than half a logical unit.
    pub fn is_pane_content_visible(&self, item: ItemId) -> bool {
        self.pane(item)
            .is_some_and(|pane| self.visible_in_root(pane.root, pane.clip_bounds, None))
    }

    pub(crate) fn tabs_focusable(&self, tabs: &SolvedTabs) -> bool {
        tabs.selected.is_some()
            && (self.tab_header_visible_ref(tabs, None)
                || self
                    .tabs_content_clip(tabs)
                    .is_some_and(|clip| self.visible_in_root(tabs.root, clip, None)))
    }

    pub(crate) fn tabs_content_clip(&self, tabs: &SolvedTabs) -> Option<LogicalRect> {
        match tabs.selected? {
            crate::TabKey::Item(item) => Some(self.pane(item)?.clip_bounds),
            crate::TabKey::Layout(_) => Some(tabs.content_clip),
        }
    }

    /// Whether the selected group exposes a header or content area.
    pub fn is_tabs_focusable(&self, node: NodeId) -> bool {
        self.tabs(node)
            .is_some_and(|tabs| self.tabs_focusable(tabs))
    }

    /// Whether this active pane can receive focus through its group or bare content.
    pub fn is_pane_focusable(&self, item: ItemId) -> bool {
        self.pane(item).is_some_and(|pane| match pane.tabs_node {
            Some(node) => self.is_tabs_focusable(node),
            None => self.visible_in_root(pane.root, pane.clip_bounds, None),
        })
    }

    /// Focusable groups in solved paint order, accounting for clipping and upper layers.
    pub fn focusable_tabs_nodes(&self) -> Vec<NodeId> {
        self.all_tabs()
            .filter(|tabs| self.tabs_focusable(tabs))
            .map(|tabs| tabs.node)
            .collect()
    }

    /// Whether the header is visible on its layer.
    pub fn has_visible_tab_header(&self, node: NodeId) -> bool {
        self.tab_header_visible(node, None)
    }

    /// Header visibility with the dragged layer removed.
    pub fn has_visible_tab_header_excluding(&self, node: NodeId, excluded: DragSource) -> bool {
        self.tab_header_visible(node, Some(excluded))
    }

    pub(crate) fn tab_header_visible(&self, node: NodeId, excluded: Option<DragSource>) -> bool {
        self.tabs(node)
            .is_some_and(|tabs| self.tab_header_visible_ref(tabs, excluded))
    }

    pub(crate) fn tab_header_visible_ref(
        &self,
        tabs: &SolvedTabs,
        excluded: Option<DragSource>,
    ) -> bool {
        tabs.header_clip_bounds
            .is_some_and(|header| self.visible_in_root(tabs.root, header, excluded))
    }

    /// Returns whether any non-floating tab group exposes a visible header in this frame.
    #[must_use]
    pub fn has_visible_non_floating_tab_header(&self) -> bool {
        self.all_tabs()
            .any(|tabs| !tabs.is_floating && self.tab_header_visible_ref(tabs, None))
    }

    /// Iterates every [`SolvedSplitter`] across edge docks, main tree, and contained floats.
    pub fn all_splitters(&self) -> impl Iterator<Item = &SolvedSplitter> {
        self.trees().flat_map(|tree| &tree.splitters)
    }

    /// Iterates every [`SolvedJunction`] across edge docks, main tree, and contained floats.
    pub fn all_junctions(&self) -> impl Iterator<Item = &SolvedJunction> {
        self.trees().flat_map(|tree| &tree.junctions)
    }

    /// Finds the solved bounds of `node` anywhere on this surface.
    #[must_use]
    pub fn node_bounds(&self, node: NodeId) -> Option<LogicalRect> {
        if let Some(main) = &self.main
            && let Some(rect) = main.node_bounds.get(&node)
        {
            return Some(*rect);
        }
        for fl in self.contained.iter().rev() {
            if let Some(rect) = fl.tree.node_bounds.get(&node) {
                return Some(*rect);
            }
        }
        for dock in &self.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(rect) = tree.node_bounds.get(&node)
            {
                return Some(*rect);
            }
        }
        None
    }
}
