//! Zero-allocation intrusive-arena accessibility tree projected from a solved docking surface.

use crate::{ChromeSurfaceState, HeaderActionId};
use dockspace::{
    Axis, DockSide, Dockspace, FloatingId, ItemId, LogicalRect, NodeId, SolvedTree, SplitterId,
    SurfaceHitOwner, SurfaceId, SurfaceLayout, TabKey,
};

/// Owner of a host-registered header action button in [`A11yIdentity::HeaderAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum A11yActionOwner {
    /// Action placed inside a tab strip header.
    TabStrip(NodeId),
    /// Action placed inside a contained floating window title bar.
    Floating(FloatingId),
    /// Action registered on an edge drawer or collapsed strip.
    EdgeDock(DockSide),
}

/// Built-in overflow controls produced by [`crate::SolvedTabStrip`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StripControlKind {
    /// Scroll toward the first logical tab.
    ScrollBackward,
    /// Scroll toward the last logical tab.
    ScrollForward,
    /// Open the tab-list overflow popup menu.
    OverflowMenu,
}

/// Stable semantic identity of one accessibility node on a docking surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum A11yIdentity {
    /// Root docking surface.
    Surface(SurfaceId),
    /// Top-level landmark region (`Main`, `DockedEdge`, `IslandEdge`, or `Floating`).
    Region(SurfaceHitOwner),
    /// Horizontal tab list inside a `Tabs` container.
    TabList(NodeId),
    /// Direct visible tab member inside a `Tabs` container.
    Tab(NodeId, TabKey),
    /// Close button owned by a closable tab.
    TabCloseButton(NodeId, TabKey),
    /// Content panel controlled by the selected tab of a `Tabs` container.
    TabPanel(NodeId),
    /// Active application pane viewport.
    Pane(ItemId),
    /// Resizable split or shared-grid divider.
    Splitter(SplitterId),
    /// Resize handle along the inner boundary of an edge dock.
    EdgeDockHandle(DockSide),
    /// Opaque collapsed strip that reopens a closed edge dock.
    EdgeDockCollapsedStrip(DockSide),
    /// Title bar of a contained floating window.
    FloatingTitleBar(FloatingId),
    /// Host-provided header action button.
    HeaderAction(A11yActionOwner, HeaderActionId),
    /// Built-in tab-strip overflow control button.
    StripControl(NodeId, StripControlKind),
    /// Open tab-list overflow popup menu.
    PopupMenu(NodeId),
    /// Row inside an open overflow popup menu.
    PopupRow(NodeId, TabKey),
    /// Close button inside an open overflow popup menu row.
    PopupRowClose(NodeId, TabKey),
}

struct Fnv1a64(u64);

impl Fnv1a64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_byte(&mut self, byte: u8) {
        self.0 ^= u64::from(byte);
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_byte(byte);
        }
    }

    fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_side(&mut self, side: DockSide) {
        self.write_byte(match side {
            DockSide::Left => 1,
            DockSide::Right => 2,
            DockSide::Top => 3,
            DockSide::Bottom => 4,
        });
    }

    fn write_axis(&mut self, axis: Axis) {
        self.write_byte(match axis {
            Axis::Horizontal => 1,
            Axis::Vertical => 2,
        });
    }

    fn write_tab_key(&mut self, key: TabKey) {
        match key {
            TabKey::Item(item) => {
                self.write_byte(1);
                self.write_u64(item.get());
            }
            TabKey::Layout(node) => {
                self.write_byte(2);
                self.write_u64(node.get());
            }
        }
    }

    fn write_owner(&mut self, owner: SurfaceHitOwner) {
        match owner {
            SurfaceHitOwner::Main => self.write_byte(1),
            SurfaceHitOwner::DockedEdge(root) => {
                self.write_byte(2);
                self.write_u64(root.get());
            }
            SurfaceHitOwner::IslandEdge(root) => {
                self.write_byte(3);
                self.write_u64(root.get());
            }
            SurfaceHitOwner::Floating(id) => {
                self.write_byte(4);
                self.write_u64(id.get());
            }
        }
    }

    fn write_splitter(&mut self, id: SplitterId) {
        match id {
            SplitterId::Split { node, index } => {
                self.write_byte(1);
                self.write_u64(node.get());
                self.write_u64(index as u64);
            }
            SplitterId::GridTrack { node, axis, index } => {
                self.write_byte(2);
                self.write_u64(node.get());
                self.write_axis(axis);
                self.write_u64(index as u64);
            }
        }
    }

    fn write_action_owner(&mut self, owner: A11yActionOwner) {
        match owner {
            A11yActionOwner::TabStrip(node) => {
                self.write_byte(1);
                self.write_u64(node.get());
            }
            A11yActionOwner::Floating(id) => {
                self.write_byte(2);
                self.write_u64(id.get());
            }
            A11yActionOwner::EdgeDock(side) => {
                self.write_byte(3);
                self.write_side(side);
            }
        }
    }

    fn write_header_action(&mut self, action: HeaderActionId) {
        match action {
            HeaderActionId::Close => self.write_byte(1),
            HeaderActionId::TabList => self.write_byte(2),
            HeaderActionId::Zoom => self.write_byte(3),
            HeaderActionId::PaneMenu => self.write_byte(4),
            HeaderActionId::Pin => self.write_byte(5),
            HeaderActionId::CollapseDrawer => self.write_byte(6),
            HeaderActionId::Float => self.write_byte(7),
            HeaderActionId::PopOut => self.write_byte(8),
            HeaderActionId::DockBack => self.write_byte(9),
            HeaderActionId::Custom(id) => {
                self.write_byte(10);
                self.write_u32(id);
            }
        }
    }

    fn write_strip_control(&mut self, kind: StripControlKind) {
        self.write_byte(match kind {
            StripControlKind::ScrollBackward => 1,
            StripControlKind::ScrollForward => 2,
            StripControlKind::OverflowMenu => 3,
        });
    }
}

impl A11yIdentity {
    /// Returns a deterministic 64-bit FNV-1a hash suitable for `AccessKit` / UIA / `NSAccessibility`
    /// node IDs across processes and pointer widths (without `RandomState`).
    #[must_use]
    pub fn stable_u64(self) -> u64 {
        let mut h = Fnv1a64::new();
        match self {
            Self::Surface(id) => {
                h.write_byte(1);
                h.write_u64(id.get());
            }
            Self::Region(owner) => {
                h.write_byte(2);
                h.write_owner(owner);
            }
            Self::TabList(node) => {
                h.write_byte(3);
                h.write_u64(node.get());
            }
            Self::Tab(node, key) => {
                h.write_byte(4);
                h.write_u64(node.get());
                h.write_tab_key(key);
            }
            Self::TabCloseButton(node, key) => {
                h.write_byte(5);
                h.write_u64(node.get());
                h.write_tab_key(key);
            }
            Self::TabPanel(node) => {
                h.write_byte(6);
                h.write_u64(node.get());
            }
            Self::Pane(item) => {
                h.write_byte(7);
                h.write_u64(item.get());
            }
            Self::Splitter(splitter) => {
                h.write_byte(8);
                h.write_splitter(splitter);
            }
            Self::EdgeDockHandle(side) => {
                h.write_byte(9);
                h.write_side(side);
            }
            Self::EdgeDockCollapsedStrip(side) => {
                h.write_byte(10);
                h.write_side(side);
            }
            Self::FloatingTitleBar(id) => {
                h.write_byte(11);
                h.write_u64(id.get());
            }
            Self::HeaderAction(owner, action) => {
                h.write_byte(12);
                h.write_action_owner(owner);
                h.write_header_action(action);
            }
            Self::StripControl(node, kind) => {
                h.write_byte(13);
                h.write_u64(node.get());
                h.write_strip_control(kind);
            }
            Self::PopupMenu(node) => {
                h.write_byte(14);
                h.write_u64(node.get());
            }
            Self::PopupRow(node, key) => {
                h.write_byte(15);
                h.write_u64(node.get());
                h.write_tab_key(key);
            }
            Self::PopupRowClose(node, key) => {
                h.write_byte(16);
                h.write_u64(node.get());
                h.write_tab_key(key);
            }
        }
        h.0
    }
}

/// Semantic accessibility role aligned with ARIA and desktop accessibility trees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum A11yRole {
    /// Root docking surface container.
    Surface,
    /// Top-level landmark region (main stage, edge drawer, or contained floating window).
    Region,
    /// Horizontal tab list.
    TabList,
    /// Selectable tab inside a tab list.
    Tab,
    /// Content panel controlled by the selected tab.
    TabPanel,
    /// Application pane viewport.
    Pane,
    /// Resizable split divider or edge-dock handle.
    Splitter,
    /// Invocable control or header action button.
    Button,
    /// Contained floating window title bar.
    TitleBar,
    /// Open overflow tab-list popup menu.
    Menu,
    /// Selectable row inside an overflow popup menu.
    MenuItem,
}

/// Accessibility state flags carried by an [`A11yNode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct A11yState {
    /// Whether the tab or menu row is selected.
    pub selected: bool,
    /// Whether the tab is pinned at the leading edge of its container.
    pub pinned: bool,
    /// Tri-state expansion status (`Some(true/false)` for drawers and popup triggers).
    pub expanded: Option<bool>,
    /// Whether interaction is currently unavailable (e.g., locked splitter or exhausted scroll direction).
    pub disabled: bool,
    /// Whether the node can receive keyboard focus in the current frame.
    pub focusable: bool,
    /// Whether upper opaque layers completely occlude this node (or a popup row is scrolled off-screen).
    pub occluded: bool,
}

/// Copyable hint identifying which localized or application-owned label names an [`A11yNode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum A11yLabelHint {
    /// No specific label hint.
    #[default]
    None,
    /// Root docking surface.
    Surface(SurfaceId),
    /// Main work area landmark.
    MainRegion,
    /// Edge drawer landmark, collapsed strip, or handle.
    EdgeDock(DockSide),
    /// Contained floating window or title bar.
    Floating(FloatingId),
    /// Tab or popup row backed by an item or nested layout.
    Tab(NodeId, TabKey),
    /// Close button for a tab or popup row.
    CloseTab(NodeId, TabKey),
    /// Application pane item.
    Pane(ItemId),
    /// Resizable divider oriented perpendicular to the given split axis.
    Splitter(Axis),
    /// Host header action button.
    HeaderAction(HeaderActionId),
    /// Built-in tab-strip overflow control.
    StripControl(StripControlKind),
    /// Overflow popup menu belonging to a tab container.
    TabListPopup(NodeId),
}

/// One node inside [`A11yTree`]. Strictly `Copy` with intrusive parent/child/sibling links.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct A11yNode {
    /// Stable identity across frames.
    pub id: A11yIdentity,
    /// Semantic accessibility role.
    pub role: A11yRole,
    /// Surface-local logical bounds.
    pub bounds: LogicalRect,
    /// Parent arena index (`None` for the root surface node).
    pub parent: Option<usize>,
    /// First child arena index.
    pub first_child: Option<usize>,
    /// Next sibling arena index under the same parent.
    pub next_sibling: Option<usize>,
    /// Controlled target node (e.g., selected `Tab` -> `TabPanel`, overflow `Button` -> `PopupMenu`).
    pub controls: Option<usize>,
    /// Labelling node (e.g., `TabPanel` -> selected `Tab`, `PopupMenu` -> overflow `Button`).
    pub labelled_by: Option<usize>,
    /// Active descendant node (e.g., `PopupMenu` -> highlighted `PopupRow`, `TabList` -> selected `Tab`).
    pub active_descendant: Option<usize>,
    /// One-based `(pos_in_set, set_size)` for tabs and popup menu rows.
    pub position: Option<(usize, usize)>,
    /// Split or list orientation (`Axis::Horizontal` for tab lists; split axis for splitters).
    pub orientation: Option<Axis>,
    /// Semantic state flags.
    pub state: A11yState,
    /// Copyable hint for resolving the node's accessible name.
    pub label_hint: A11yLabelHint,
}

impl A11yNode {
    const fn new(
        id: A11yIdentity,
        role: A11yRole,
        bounds: LogicalRect,
        label_hint: A11yLabelHint,
    ) -> Self {
        Self {
            id,
            role,
            bounds,
            parent: None,
            first_child: None,
            next_sibling: None,
            controls: None,
            labelled_by: None,
            active_descendant: None,
            position: None,
            orientation: None,
            state: A11yState {
                selected: false,
                pinned: false,
                expanded: None,
                disabled: false,
                focusable: false,
                occluded: false,
            },
            label_hint,
        }
    }
}

/// Iterator over the direct child arena indices of a node in [`A11yTree`].
#[derive(Clone, Debug)]
pub struct A11yChildren<'a> {
    nodes: &'a [A11yNode],
    next: Option<usize>,
}

impl Iterator for A11yChildren<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        let index = self.next?;
        let node = self.nodes.get(index)?;
        self.next = node.next_sibling;
        Some(index)
    }
}

/// Projected accessibility geometry for a surface's built-in headerless Unzoom fallback control
/// when mounted via [`SurfaceLayout::surface_unzoom_fallback_bounds`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct A11ySurfaceUnzoomFallback {
    /// Surface-local logical bounds of the built-in Restore/Unzoom button, clipped to the surface.
    pub bounds: LogicalRect,
    /// Whether upper opaque layers completely occlude the button or its clipped area is empty.
    pub occluded: bool,
    /// Whether the button can currently receive keyboard focus (`!occluded`).
    pub focusable: bool,
}

/// Zero-allocation intrusive-arena accessibility tree for one solved docking surface.
///
/// Reuse a single [`A11yTree`] across frames via [`Self::project_into`] so steady-state frames
/// perform zero heap allocations once capacity is established.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct A11yTree {
    /// Arena storage holding every projected node.
    pub nodes: Vec<A11yNode>,
    /// Root surface arena index (`Some(0)` after projection, `None` when empty).
    pub root: Option<usize>,
}

struct ChildAppender {
    parent: usize,
    last_child: Option<usize>,
}

impl ChildAppender {
    const fn new(parent: usize) -> Self {
        Self {
            parent,
            last_child: None,
        }
    }

    fn push(&mut self, nodes: &mut Vec<A11yNode>, mut node: A11yNode) -> usize {
        let index = nodes.len();
        node.parent = Some(self.parent);
        nodes.push(node);
        if let Some(prev) = self.last_child {
            nodes[prev].next_sibling = Some(index);
        } else {
            nodes[self.parent].first_child = Some(index);
        }
        self.last_child = Some(index);
        index
    }
}

impl A11yTree {
    /// Creates an empty accessibility tree arena.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            root: None,
        }
    }

    /// Clears all nodes while preserving the arena's backing capacity.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.root = None;
    }

    /// Returns the node at `index`, if present.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&A11yNode> {
        self.nodes.get(index)
    }

    /// Returns the number of projected nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the tree contains no nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Iterates direct child arena indices of `index` in semantic sibling order.
    pub fn children(&self, index: usize) -> A11yChildren<'_> {
        A11yChildren {
            nodes: &self.nodes,
            next: self.nodes.get(index).and_then(|node| node.first_child),
        }
    }

    /// Finds the arena index of the node matching `id`.
    #[must_use]
    pub fn find(&self, id: A11yIdentity) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    /// Computes the projected accessibility bounds and occlusion state of the surface's built-in
    /// headerless Unzoom fallback control, if one is mounted in `layout`.
    ///
    /// Returned alongside [`Self::nodes`] in `0.11.x` so exhaustive matches on [`A11yIdentity`]
    /// remain source-compatible.
    #[must_use]
    pub fn surface_unzoom_fallback(layout: &SurfaceLayout) -> Option<A11ySurfaceUnzoomFallback> {
        let bounds = layout.surface_unzoom_fallback_bounds()?;
        let visible = bounds.intersect(layout.bounds);
        let occluded = visible.is_none_or(|vis| {
            vis.width() <= 0.0
                || vis.height() <= 0.0
                || layout.is_rect_fully_occluded_by_upper_layers(vis, SurfaceHitOwner::Main)
        });
        Some(A11ySurfaceUnzoomFallback {
            bounds: visible.unwrap_or(bounds),
            occluded,
            focusable: !occluded,
        })
    }

    /// Rebuilds the accessibility tree in place from `core`, `layout`, and optional `chrome`
    /// presentation state, reusing `self.nodes` capacity with zero temporary heap allocations.
    pub fn project_into(
        &mut self,
        core: &Dockspace,
        layout: &SurfaceLayout,
        chrome: Option<&ChromeSurfaceState>,
    ) {
        self.clear();
        let root_node = A11yNode::new(
            A11yIdentity::Surface(layout.surface),
            A11yRole::Surface,
            layout.bounds,
            A11yLabelHint::Surface(layout.surface),
        );
        self.nodes.push(root_node);
        self.root = Some(0);
        let mut root_children = ChildAppender::new(0);
        let open_popup_node = chrome.and_then(|c| c.popup()).map(|p| p.node);
        let mut overflow_trigger_idx: Option<usize> = None;

        // 1. Main work-area region.
        if layout.main.is_some()
            || (layout.main_bounds.width() > 0.0 && layout.main_bounds.height() > 0.0)
        {
            let occluded = layout
                .is_rect_fully_occluded_by_upper_layers(layout.main_bounds, SurfaceHitOwner::Main);
            let mut region = A11yNode::new(
                A11yIdentity::Region(SurfaceHitOwner::Main),
                A11yRole::Region,
                layout.main_bounds,
                A11yLabelHint::MainRegion,
            );
            region.state.occluded = occluded;
            let region_idx = root_children.push(&mut self.nodes, region);
            if let Some(tree) = &layout.main {
                let mut children = ChildAppender::new(region_idx);
                self.project_tree(
                    layout,
                    chrome,
                    SurfaceHitOwner::Main,
                    layout.main_bounds,
                    tree,
                    &mut children,
                    open_popup_node,
                    &mut overflow_trigger_idx,
                );
            }
        }

        // 2. Edge dock regions (docked and island drawers, plus collapsed strips and handles).
        for dock in &layout.edge_docks {
            let owner = dock.owner();
            let occluded = layout.is_rect_fully_occluded_by_upper_layers(dock.bounds, owner);
            let mut region = A11yNode::new(
                A11yIdentity::Region(owner),
                A11yRole::Region,
                dock.bounds,
                A11yLabelHint::EdgeDock(dock.side),
            );
            region.state.expanded = Some(dock.open);
            region.state.occluded = occluded;
            let region_idx = root_children.push(&mut self.nodes, region);
            let mut children = ChildAppender::new(region_idx);

            if let Some(strip_bounds) = dock.collapsed_strip_bounds {
                let strip_occluded =
                    layout.is_rect_fully_occluded_by_upper_layers(strip_bounds, owner);
                let mut strip_node = A11yNode::new(
                    A11yIdentity::EdgeDockCollapsedStrip(dock.side),
                    A11yRole::Button,
                    strip_bounds,
                    A11yLabelHint::EdgeDock(dock.side),
                );
                let can_expand = dock.can_expand() && core.policy().allow_edge_dock_toggle;
                strip_node.state.expanded = Some(false);
                strip_node.state.disabled = !can_expand;
                strip_node.state.focusable = can_expand && !strip_occluded;
                strip_node.state.occluded = strip_occluded;
                children.push(&mut self.nodes, strip_node);
            }

            if let Some(handle_bounds) = dock.resize_handle {
                let handle_occluded =
                    layout.is_rect_fully_occluded_by_upper_layers(handle_bounds, owner);
                let disabled = !core.policy().allow_resizing
                    || dock.auto_collapsed
                    || (!dock.open
                        && (!dock.can_expand()
                            || !dock.collapsible
                            || !core.policy().allow_edge_dock_toggle));
                let mut handle_node = A11yNode::new(
                    A11yIdentity::EdgeDockHandle(dock.side),
                    A11yRole::Splitter,
                    handle_bounds,
                    A11yLabelHint::EdgeDock(dock.side),
                );
                handle_node.orientation = Some(dock.side.axis());
                handle_node.state.disabled = disabled;
                handle_node.state.focusable = !disabled && !handle_occluded;
                handle_node.state.occluded = handle_occluded;
                children.push(&mut self.nodes, handle_node);
            }

            if (dock.open || dock.collapsed_strip_bounds.is_some())
                && let Some(chrome) = chrome
            {
                for &(action_id, bounds) in chrome.edge_dock_actions(dock.root) {
                    let action_occluded = bounds.intersect(layout.bounds).is_none_or(|vis| {
                        layout.is_rect_fully_occluded_by_upper_layers(vis, owner)
                    });
                    let mut action_node = A11yNode::new(
                        A11yIdentity::HeaderAction(A11yActionOwner::EdgeDock(dock.side), action_id),
                        A11yRole::Button,
                        bounds,
                        A11yLabelHint::HeaderAction(action_id),
                    );
                    action_node.state.focusable = !action_occluded;
                    action_node.state.occluded = action_occluded;
                    children.push(&mut self.nodes, action_node);
                }
            }

            if dock.open
                && let Some(tree) = &dock.tree
            {
                self.project_tree(
                    layout,
                    chrome,
                    owner,
                    dock.bounds,
                    tree,
                    &mut children,
                    open_popup_node,
                    &mut overflow_trigger_idx,
                );
            }
        }

        // 3. Contained floating regions in Z-order.
        for frame in &layout.contained {
            let owner = SurfaceHitOwner::Floating(frame.id);
            let occluded = layout.is_rect_fully_occluded_by_upper_layers(frame.clip_bounds, owner);
            let mut region = A11yNode::new(
                A11yIdentity::Region(owner),
                A11yRole::Region,
                frame.clip_bounds,
                A11yLabelHint::Floating(frame.id),
            );
            region.state.occluded = occluded;
            let region_idx = root_children.push(&mut self.nodes, region);
            let mut children = ChildAppender::new(region_idx);

            if let Some(title_bounds) = frame.visible_title_bounds() {
                let title_occluded =
                    layout.is_rect_fully_occluded_by_upper_layers(title_bounds, owner);
                let mut title_node = A11yNode::new(
                    A11yIdentity::FloatingTitleBar(frame.id),
                    A11yRole::TitleBar,
                    title_bounds,
                    A11yLabelHint::Floating(frame.id),
                );
                title_node.state.occluded = title_occluded;
                let title_idx = children.push(&mut self.nodes, title_node);
                if let Some(chrome) = chrome {
                    let mut title_children = ChildAppender::new(title_idx);
                    for &(action_id, bounds) in chrome.floating_actions(frame.id) {
                        let action_occluded = title_occluded
                            || bounds.intersect(title_bounds).is_none_or(|vis| {
                                layout.is_rect_fully_occluded_by_upper_layers(vis, owner)
                            });
                        let mut action_node = A11yNode::new(
                            A11yIdentity::HeaderAction(
                                A11yActionOwner::Floating(frame.id),
                                action_id,
                            ),
                            A11yRole::Button,
                            bounds,
                            A11yLabelHint::HeaderAction(action_id),
                        );
                        action_node.state.focusable = !action_occluded;
                        action_node.state.occluded = action_occluded;
                        title_children.push(&mut self.nodes, action_node);
                    }
                }
            }

            self.project_tree(
                layout,
                chrome,
                owner,
                frame.clip_bounds,
                &frame.tree,
                &mut children,
                open_popup_node,
                &mut overflow_trigger_idx,
            );
        }

        // 4. Open overflow tab-list popup menu (if any).
        if let Some(chrome) = chrome
            && let Some(popup) = chrome.popup()
            && layout.tabs(popup.node).is_some()
        {
            let mut popup_node = A11yNode::new(
                A11yIdentity::PopupMenu(popup.node),
                A11yRole::Menu,
                popup.frame,
                A11yLabelHint::TabListPopup(popup.node),
            );
            popup_node.state.focusable = true;
            popup_node.labelled_by = overflow_trigger_idx;
            let popup_idx = root_children.push(&mut self.nodes, popup_node);
            if let Some(trigger_idx) = overflow_trigger_idx {
                self.nodes[trigger_idx].controls = Some(popup_idx);
            }

            let highlighted = chrome.navigation().highlighted().copied();
            let row_count = popup.menu.rows.len();
            let mut popup_children = ChildAppender::new(popup_idx);
            for row in &popup.menu.rows {
                let row_occluded = row.visible_bounds.is_none();
                let mut row_node = A11yNode::new(
                    A11yIdentity::PopupRow(popup.node, row.key),
                    A11yRole::MenuItem,
                    row.visible_bounds.unwrap_or(row.bounds),
                    A11yLabelHint::Tab(popup.node, row.key),
                );
                row_node.position = Some((row.row_index + 1, row_count));
                row_node.state.selected = row.selected;
                row_node.state.pinned = row.pinned;
                row_node.state.focusable = !row_occluded;
                row_node.state.occluded = row_occluded;
                let row_idx = popup_children.push(&mut self.nodes, row_node);
                if highlighted == Some(row.key) {
                    self.nodes[popup_idx].active_descendant = Some(row_idx);
                }
                if let Some(close_bounds) = row.close_bounds() {
                    let mut close_node = A11yNode::new(
                        A11yIdentity::PopupRowClose(popup.node, row.key),
                        A11yRole::Button,
                        close_bounds,
                        A11yLabelHint::CloseTab(popup.node, row.key),
                    );
                    close_node.state.focusable = !row_occluded;
                    close_node.state.occluded = row_occluded;
                    let mut row_children = ChildAppender::new(row_idx);
                    row_children.push(&mut self.nodes, close_node);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn project_tree(
        &mut self,
        layout: &SurfaceLayout,
        chrome: Option<&ChromeSurfaceState>,
        owner: SurfaceHitOwner,
        region_clip: LogicalRect,
        tree: &SolvedTree,
        region_children: &mut ChildAppender,
        open_popup_node: Option<NodeId>,
        overflow_trigger_idx: &mut Option<usize>,
    ) {
        // Tabs containers: TabList (when header exists) followed by TabPanel containing its panes.
        for tabs in &tree.tabs {
            let mut selected_tab_idx: Option<usize> = None;
            if let Some(header_bounds) = tabs.header_bounds {
                let visible_header = layout
                    .visible_header_bounds(tabs.node)
                    .unwrap_or(header_bounds);
                let header_occluded = !layout.has_visible_tab_header(tabs.node);
                let mut tablist = A11yNode::new(
                    A11yIdentity::TabList(tabs.node),
                    A11yRole::TabList,
                    visible_header,
                    A11yLabelHint::None,
                );
                tablist.orientation = Some(Axis::Horizontal);
                tablist.state.occluded = header_occluded;
                let tablist_idx = region_children.push(&mut self.nodes, tablist);
                let mut tablist_children = ChildAppender::new(tablist_idx);

                let set_size = tabs.visible_members().count();
                let child_occluded = |bounds: LogicalRect| {
                    header_occluded
                        || bounds.intersect(visible_header).is_none_or(|vis| {
                            layout.is_rect_fully_occluded_by_upper_layers(vis, owner)
                        })
                };
                let strip = chrome.and_then(|c| c.strip(tabs.node));
                if let Some(strip) = strip {
                    for action in &strip.leading_actions {
                        let occluded = child_occluded(action.bounds);
                        let mut node = A11yNode::new(
                            A11yIdentity::HeaderAction(
                                A11yActionOwner::TabStrip(tabs.node),
                                action.id,
                            ),
                            A11yRole::Button,
                            action.bounds,
                            A11yLabelHint::HeaderAction(action.id),
                        );
                        node.state.focusable = !occluded;
                        node.state.occluded = occluded;
                        tablist_children.push(&mut self.nodes, node);
                    }

                    for tab in &strip.tabs {
                        let occluded = child_occluded(tab.visible_bounds);
                        let pos = tabs
                            .visible_members()
                            .position(|m| m.key == tab.key)
                            .map(|idx| (idx + 1, set_size));
                        let mut tab_node = A11yNode::new(
                            A11yIdentity::Tab(tabs.node, tab.key),
                            A11yRole::Tab,
                            tab.visible_bounds,
                            A11yLabelHint::Tab(tabs.node, tab.key),
                        );
                        tab_node.position = pos;
                        tab_node.state.selected = tab.selected;
                        tab_node.state.pinned = tab.pinned;
                        tab_node.state.focusable = !occluded;
                        tab_node.state.occluded = occluded;
                        let tab_idx = tablist_children.push(&mut self.nodes, tab_node);
                        if tab.selected {
                            selected_tab_idx = Some(tab_idx);
                        }
                        if let Some(close_bounds) = tab.close_bounds() {
                            let close_occluded = !visible_header.contains(close_bounds.center())
                                || child_occluded(close_bounds);
                            let mut close_node = A11yNode::new(
                                A11yIdentity::TabCloseButton(tabs.node, tab.key),
                                A11yRole::Button,
                                close_bounds,
                                A11yLabelHint::CloseTab(tabs.node, tab.key),
                            );
                            close_node.state.focusable = !close_occluded;
                            close_node.state.occluded = close_occluded;
                            let mut tab_children = ChildAppender::new(tab_idx);
                            tab_children.push(&mut self.nodes, close_node);
                        }
                    }

                    if let Some(bounds) = strip.scroll_backward {
                        let occluded = child_occluded(bounds);
                        let mut node = A11yNode::new(
                            A11yIdentity::StripControl(tabs.node, StripControlKind::ScrollBackward),
                            A11yRole::Button,
                            bounds,
                            A11yLabelHint::StripControl(StripControlKind::ScrollBackward),
                        );
                        node.state.disabled = !strip.can_scroll_backward;
                        node.state.focusable = strip.can_scroll_backward && !occluded;
                        node.state.occluded = occluded;
                        tablist_children.push(&mut self.nodes, node);
                    }

                    if let Some(bounds) = strip.scroll_forward {
                        let occluded = child_occluded(bounds);
                        let mut node = A11yNode::new(
                            A11yIdentity::StripControl(tabs.node, StripControlKind::ScrollForward),
                            A11yRole::Button,
                            bounds,
                            A11yLabelHint::StripControl(StripControlKind::ScrollForward),
                        );
                        node.state.disabled = !strip.can_scroll_forward;
                        node.state.focusable = strip.can_scroll_forward && !occluded;
                        node.state.occluded = occluded;
                        tablist_children.push(&mut self.nodes, node);
                    }

                    if let Some(bounds) = strip.overflow_menu {
                        let occluded = child_occluded(bounds);
                        let expanded = open_popup_node == Some(tabs.node);
                        let mut node = A11yNode::new(
                            A11yIdentity::StripControl(tabs.node, StripControlKind::OverflowMenu),
                            A11yRole::Button,
                            bounds,
                            A11yLabelHint::StripControl(StripControlKind::OverflowMenu),
                        );
                        node.state.expanded = Some(expanded);
                        node.state.focusable = !occluded;
                        node.state.occluded = occluded;
                        let ctrl_idx = tablist_children.push(&mut self.nodes, node);
                        if expanded {
                            *overflow_trigger_idx = Some(ctrl_idx);
                        }
                    }

                    for action in &strip.trailing_actions {
                        let occluded = child_occluded(action.bounds);
                        let mut node = A11yNode::new(
                            A11yIdentity::HeaderAction(
                                A11yActionOwner::TabStrip(tabs.node),
                                action.id,
                            ),
                            A11yRole::Button,
                            action.bounds,
                            A11yLabelHint::HeaderAction(action.id),
                        );
                        node.state.focusable = !occluded;
                        node.state.occluded = occluded;
                        tablist_children.push(&mut self.nodes, node);
                    }
                } else {
                    let fallback_occluded = child_occluded(visible_header);
                    for (idx, member) in tabs.visible_members().enumerate() {
                        let mut tab_node = A11yNode::new(
                            A11yIdentity::Tab(tabs.node, member.key),
                            A11yRole::Tab,
                            visible_header,
                            A11yLabelHint::Tab(tabs.node, member.key),
                        );
                        tab_node.position = Some((idx + 1, set_size));
                        tab_node.state.selected = member.selected;
                        tab_node.state.pinned = member.pinned;
                        tab_node.state.focusable = !fallback_occluded;
                        tab_node.state.occluded = fallback_occluded;
                        let tab_idx = tablist_children.push(&mut self.nodes, tab_node);
                        if member.selected {
                            selected_tab_idx = Some(tab_idx);
                        }
                    }
                }

                self.nodes[tablist_idx].active_descendant = selected_tab_idx;
            }

            let content_occluded = tabs.content_clip.width() <= 0.0
                || tabs.content_clip.height() <= 0.0
                || tabs.content_clip.intersect(region_clip).is_none_or(|vis| {
                    vis.width() <= 0.0
                        || vis.height() <= 0.0
                        || layout.is_rect_fully_occluded_by_upper_layers(vis, owner)
                });
            let mut panel = A11yNode::new(
                A11yIdentity::TabPanel(tabs.node),
                A11yRole::TabPanel,
                tabs.content_clip,
                tabs.selected.map_or(A11yLabelHint::None, |key| {
                    A11yLabelHint::Tab(tabs.node, key)
                }),
            );
            panel.labelled_by = selected_tab_idx;
            panel.state.occluded = content_occluded;
            let panel_idx = region_children.push(&mut self.nodes, panel);
            if let Some(tab_idx) = selected_tab_idx {
                self.nodes[tab_idx].controls = Some(panel_idx);
            }

            let mut panel_children = ChildAppender::new(panel_idx);
            for pane in &tree.panes {
                if pane.tabs_node == Some(tabs.node) {
                    let mut pane_node = A11yNode::new(
                        A11yIdentity::Pane(pane.item),
                        A11yRole::Pane,
                        pane.clip_bounds,
                        A11yLabelHint::Pane(pane.item),
                    );
                    pane_node.state.focusable = layout.is_pane_focusable(pane.item);
                    pane_node.state.occluded = !layout.is_pane_content_visible(pane.item);
                    panel_children.push(&mut self.nodes, pane_node);
                }
            }
        }

        // Bare panes (no enclosing SolvedTabs in this frame, including item zoom).
        for pane in &tree.panes {
            if pane.tabs_node.is_none() {
                let mut pane_node = A11yNode::new(
                    A11yIdentity::Pane(pane.item),
                    A11yRole::Pane,
                    pane.clip_bounds,
                    A11yLabelHint::Pane(pane.item),
                );
                pane_node.state.focusable = layout.is_pane_focusable(pane.item);
                pane_node.state.occluded = !layout.is_pane_content_visible(pane.item);
                region_children.push(&mut self.nodes, pane_node);
            }
        }

        // Resizable splitters.
        for splitter in &tree.splitters {
            let visible_bounds = splitter.hit_bounds.intersect(region_clip);
            let occluded = visible_bounds.is_none_or(|vis| {
                vis.width() <= 0.0
                    || vis.height() <= 0.0
                    || layout.is_rect_fully_occluded_by_upper_layers(vis, owner)
            });
            let mut splitter_node = A11yNode::new(
                A11yIdentity::Splitter(splitter.id),
                A11yRole::Splitter,
                visible_bounds.unwrap_or(splitter.hit_bounds),
                A11yLabelHint::Splitter(splitter.axis),
            );
            splitter_node.orientation = Some(splitter.axis);
            splitter_node.state.disabled = !splitter.operable;
            splitter_node.state.focusable = splitter.operable && !occluded;
            splitter_node.state.occluded = occluded;
            region_children.push(&mut self.nodes, splitter_node);
        }
    }
}
