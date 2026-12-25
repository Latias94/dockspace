//! Root chrome and subtree sizing for static and interactive layout solves.

use super::tracks::{TrackLayout, layout_rect};
use super::{
    ContainerChromeKind, ContainerChromeQuery, FastMap, LayoutMetrics, ResolvedGridShape,
    resolve_grid_shape,
};
use crate::error::DockError;
use crate::geometry::{
    Axis, ChromeInsets, DockSide, LogicalRect, LogicalSize, PaneSizing, scaled_sum, weight_share,
};
use crate::ids::{ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::ZoomTarget;
use crate::policy::{ClosePolicy, DockPolicy, LayoutConfig, PaneOverflowPolicy, TabBarVisibility};
use crate::tree::{NodeKind, Root, Surface, WorkspaceTree};

#[derive(Clone, Copy)]
pub(crate) struct RootChrome {
    surface: SurfaceId,
    pub(super) root: RootId,
    pub(super) root_node: NodeId,
    pub(super) is_floating: bool,
    has_floating_title_bar: bool,
    edge_dock: Option<DockSide>,
    pub(super) zoom: Option<ZoomTarget>,
}

impl RootChrome {
    pub(crate) fn new(surface: &Surface, root: &Root) -> Self {
        // A surface owns each root exactly once. Checking the main root and at most four
        // edge docks avoids scanning the whole floating stack for each floating frame.
        let edge_dock = surface
            .edge_docks
            .values()
            .find(|dock| dock.root == root.id)
            .map(|d| d.side);
        Self {
            surface: surface.id,
            root: root.id,
            root_node: root.node,
            is_floating: surface.zoomed.is_none()
                && surface.main_root != Some(root.id)
                && edge_dock.is_none(),
            has_floating_title_bar: false,
            edge_dock,
            zoom: surface.zoomed,
        }
    }

    pub(super) fn with_floating_title_bar(self, title: LogicalRect, clip: LogicalRect) -> Self {
        self.with_visible_floating_title(title.intersect(clip).is_some())
    }

    pub(crate) fn with_visible_floating_title(mut self, visible: bool) -> Self {
        self.has_floating_title_bar = visible;
        self
    }

    pub(super) fn pane(self, node: NodeId, item: ItemId) -> super::PaneSizingQuery {
        super::PaneSizingQuery {
            node,
            item,
            surface: self.surface,
            root: self.root,
            is_floating: self.is_floating,
            is_zoomed: self.zoom.is_some(),
            edge_dock: self.edge_dock,
        }
    }
    pub(crate) fn query(
        self,
        node: NodeId,
        kind: ContainerChromeKind,
        active_item: Option<ItemId>,
        visible_tab_count: usize,
        is_central: bool,
    ) -> ContainerChromeQuery {
        ContainerChromeQuery {
            node,
            surface: self.surface,
            root: self.root,
            is_central,
            is_floating: self.is_floating,
            is_zoomed: matches!(self.zoom, Some(ZoomTarget::Item(id)) if Some(id) == active_item)
                || matches!(self.zoom, Some(ZoomTarget::Node(id)) if id == node)
                || matches!(self.zoom, Some(ZoomTarget::Root(id)) if id == self.root),
            edge_dock: self.edge_dock,
            kind,
            active_item,
            visible_tab_count,
        }
    }

    pub(super) fn title_replaces_header(
        self,
        policy: &DockPolicy,
        node: NodeId,
        visible_count: usize,
    ) -> bool {
        self.zoom != Some(ZoomTarget::Node(node))
            && self.has_floating_title_bar
            && policy.auto_hide_single_floating_tab_bar
            && node == self.root_node
            && visible_count <= 1
    }

    pub(crate) fn show_tab_bar(
        self,
        policy: &DockPolicy,
        node: NodeId,
        active_item: Option<ItemId>,
        visible_count: usize,
    ) -> bool {
        if self.zoom == Some(ZoomTarget::Node(node)) {
            return true;
        }
        if self.title_replaces_header(policy, node, visible_count) {
            return false;
        }
        should_show_tab_bar(
            policy.effective_tab_bar_visibility(active_item),
            visible_count,
        )
    }
}

/// Composed bottom-up axis bounds for one subtree node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedBounds {
    pub(crate) min_w: f64,
    pub(crate) max_w: Option<f64>,
    pub(crate) pref_w: Option<f64>,
    pub(crate) min_h: f64,
    pub(crate) max_h: Option<f64>,
    pub(crate) pref_h: Option<f64>,
}

impl ResolvedBounds {
    pub(super) fn pane(sizing: PaneSizing, floor: LogicalSize) -> Self {
        let width = sizing.width();
        let height = sizing.height();
        let min = |size: crate::AxisSizing, floor: f64| {
            size.minimum()
                .max(floor.min(size.maximum().unwrap_or(f64::MAX)))
        };
        Self {
            min_w: min(width, floor.width()),
            max_w: width.maximum(),
            pref_w: width.preferred(),
            min_h: min(height, floor.height()),
            max_h: height.maximum(),
            pref_h: height.preferred(),
        }
    }

    pub(super) fn with_insets(self, insets: ChromeInsets) -> Self {
        let w = |extent: f64| (extent + insets.horizontal()).min(f64::MAX);
        let h = |extent: f64| (extent + insets.vertical()).min(f64::MAX);
        Self {
            min_w: w(self.min_w),
            max_w: self.max_w.map(w),
            pref_w: self.pref_w.map(w),
            min_h: h(self.min_h),
            max_h: self.max_h.map(h),
            pref_h: self.pref_h.map(h),
        }
    }

    pub(crate) fn axis_min(self, axis: Axis) -> f64 {
        match axis {
            Axis::Horizontal => self.min_w,
            Axis::Vertical => self.min_h,
        }
    }

    pub(crate) fn axis_max(self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.max_w,
            Axis::Vertical => self.max_h,
        }
    }

    pub(crate) fn axis_pref(self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.pref_w,
            Axis::Vertical => self.pref_h,
        }
    }
}

/// Pre-computes `GridShape::Auto` dimensions top-down from pre-allocated node slots once per solve pass
/// so measurement and placement always agree on the exact same grid shape (ADR-0008).
#[allow(clippy::too_many_arguments)]
pub(super) fn precompute_grid_shapes(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    offered: LogicalRect,
    metrics: &dyn LayoutMetrics,
    shapes: &mut FastMap<NodeId, ResolvedGridShape>,
) {
    let Some(node) = tree.nodes.get(&node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Pane { .. } => {}
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let visible_count = children
                .iter()
                .filter(|e| tree.is_tab_key_visible(e.key))
                .count();
            let active = children
                .get(*selected)
                .filter(|e| tree.is_tab_key_visible(e.key))
                .or_else(|| children.iter().find(|e| tree.is_tab_key_visible(e.key)));
            if let Some(entry) = active
                && let TabKey::Layout(sub) = entry.key
            {
                let active_item = entry.key.item();
                let show_bar = chrome.show_tab_bar(policy, node_id, active_item, visible_count);
                let kind = if show_bar {
                    ContainerChromeKind::TabsWithBar
                } else {
                    ContainerChromeKind::TabsWithoutBar
                };
                let insets = metrics.chrome_insets(
                    chrome.query(node_id, kind, active_item, visible_count, *central),
                    config,
                );
                let inner = apply_content_insets(offered, insets).unwrap_or(offered);
                precompute_grid_shapes(tree, policy, config, chrome, sub, inner, metrics, shapes);
            }
        }
        NodeKind::Split { axis, children } => {
            let visible = children.iter().filter(|c| tree.is_node_visible(c.node));
            let count = visible.clone().count();
            if count == 0 {
                return;
            }
            if count == 1 {
                precompute_grid_shapes(
                    tree,
                    policy,
                    config,
                    chrome,
                    visible.clone().next().unwrap().node,
                    offered,
                    metrics,
                    shapes,
                );
                return;
            }
            let tracks = TrackLayout::new(offered, *axis, count, config);
            let weight_sum = scaled_sum(visible.clone().map(|c| c.weight));

            let mut cursor = match axis {
                Axis::Horizontal => offered.x(),
                Axis::Vertical => offered.y(),
            };
            for c in visible {
                let share = weight_share(c.weight, weight_sum, count);
                let ext = tracks.available * share;
                let slot = match axis {
                    Axis::Horizontal => {
                        LogicalRect::new(cursor, offered.y(), ext, offered.height())
                            .unwrap_or(offered)
                    }
                    Axis::Vertical => LogicalRect::new(offered.x(), cursor, offered.width(), ext)
                        .unwrap_or(offered),
                };
                precompute_grid_shapes(tree, policy, config, chrome, c.node, slot, metrics, shapes);
                cursor += ext + tracks.separator;
            }
        }
        NodeKind::Grid {
            shape,
            row_weights,
            col_weights,
            children,
        } => {
            let resolved = *shapes
                .entry(node_id)
                .or_insert_with(|| resolve_grid_shape(*shape, children.len(), offered));
            let avail_w =
                TrackLayout::new(offered, Axis::Horizontal, resolved.columns, config).available;
            let avail_h =
                TrackLayout::new(offered, Axis::Vertical, resolved.rows, config).available;
            let weight = |weights: &[f64], n: usize, i: usize| {
                if weights.len() == n { weights[i] } else { 1. }
            };
            let cw = |i| weight(col_weights, resolved.columns, i);
            let rw = |i| weight(row_weights, resolved.rows, i);
            let cw_sum = scaled_sum((0..resolved.columns).map(cw));
            let rw_sum = scaled_sum((0..resolved.rows).map(rw));
            for (idx, cid) in children.iter().enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                if r >= resolved.rows {
                    break;
                }
                let cell = LogicalRect::new(
                    offered.x(),
                    offered.y(),
                    (avail_w * weight_share(cw(c), cw_sum, resolved.columns)).max(0.),
                    (avail_h * weight_share(rw(r), rw_sum, resolved.rows)).max(0.),
                )
                .unwrap_or(offered);
                precompute_grid_shapes(tree, policy, config, chrome, *cid, cell, metrics, shapes);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct NodeMemo {
    pub(super) active_has_items: bool,
    pub(super) active_zoomable: bool,
    pub(super) visible: bool,
    pub(super) has_central: bool,
    pub(super) has_items: bool,
    pub(super) has_pinned: bool,
    pub(super) all_items_closable: bool,
    pub(super) bounds: ResolvedBounds,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn premeasure_node(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    metrics: &dyn LayoutMetrics,
    shapes: &impl Fn(NodeId) -> Option<ResolvedGridShape>,
    offered_hint: LogicalRect,
    memo: &mut FastMap<NodeId, NodeMemo>,
    limits: &mut Vec<super::tracks::Limit>,
) -> NodeMemo {
    if let Some(&cached) = memo.get(&node_id) {
        return cached;
    }
    let zero_bounds = ResolvedBounds {
        min_w: 0.0,
        max_w: None,
        pref_w: None,
        min_h: 0.0,
        max_h: None,
        pref_h: None,
    };
    let Some(node) = tree.nodes.get(&node_id) else {
        let entry = NodeMemo {
            visible: false,
            active_has_items: false,
            active_zoomable: true,
            has_central: false,
            has_items: false,
            has_pinned: false,
            all_items_closable: true,
            bounds: zero_bounds,
        };
        memo.insert(node_id, entry);
        return entry;
    };
    let floor_w = config.minimum_pane_size.width();
    let floor_h = config.minimum_pane_size.height();
    let entry = match &node.kind {
        NodeKind::Pane { item } if tree.is_item_hidden(*item) => NodeMemo {
            visible: false,
            active_has_items: false,
            active_zoomable: true,
            has_central: false,
            has_items: true,
            has_pinned: false,
            all_items_closable: policy.effective_close(*item) != ClosePolicy::Disabled,
            bounds: zero_bounds,
        },
        NodeKind::Pane { item } => {
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            NodeMemo {
                visible: true,
                active_has_items: true,
                active_zoomable: policy.item_zoomable(*item),
                has_central: false,
                has_items: true,
                has_pinned: false,
                all_items_closable: policy.effective_close(*item) != ClosePolicy::Disabled,
                bounds: ResolvedBounds::pane(
                    metrics.pane_sizing_for(chrome.pane(node_id, *item)),
                    config.minimum_pane_size,
                )
                .with_insets(insets),
            }
        }
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let mut visible_count = 0usize;
            let mut has_central = *central;
            let mut has_items = false;
            let mut has_pinned = false;
            let mut all_items_closable = true;
            let mut first_visible = None;
            let mut selected_visible = None;
            for (idx, child) in children.iter().enumerate() {
                has_pinned |= child.pinned;
                let child_vis = match child.key {
                    TabKey::Item(item) => {
                        has_items = true;
                        all_items_closable &= policy.effective_close(item) != ClosePolicy::Disabled;
                        !tree.is_item_hidden(item)
                    }
                    TabKey::Layout(sub) => {
                        let m = premeasure_node(
                            tree,
                            policy,
                            config,
                            chrome,
                            sub,
                            metrics,
                            shapes,
                            offered_hint,
                            memo,
                            limits,
                        );
                        has_central |= m.has_central;
                        has_items |= m.has_items;
                        has_pinned |= m.has_pinned;
                        all_items_closable &= m.all_items_closable;
                        m.visible
                    }
                };
                if child_vis {
                    visible_count += 1;
                    if first_visible.is_none() {
                        first_visible = Some(child.key);
                    }
                    if idx == *selected {
                        selected_visible = Some(child.key);
                    }
                }
            }
            let visible = (*central && children.is_empty()) || visible_count > 0;
            let active_key = selected_visible.or(first_visible);
            let active_item = active_key.and_then(TabKey::item);
            let show_bar = chrome.show_tab_bar(policy, node_id, active_item, visible_count);
            let chrome_kind = if show_bar {
                ContainerChromeKind::TabsWithBar
            } else {
                ContainerChromeKind::TabsWithoutBar
            };
            let insets = metrics.chrome_insets(
                chrome.query(node_id, chrome_kind, active_item, visible_count, *central),
                config,
            );
            let inner = match active_key {
                Some(TabKey::Item(item)) => ResolvedBounds::pane(
                    metrics.pane_sizing_for(chrome.pane(node_id, item)),
                    config.minimum_pane_size,
                ),
                Some(TabKey::Layout(sub)) => memo.get(&sub).map_or(zero_bounds, |m| m.bounds),
                None => ResolvedBounds {
                    min_w: floor_w,
                    max_w: None,
                    pref_w: None,
                    min_h: floor_h,
                    max_h: None,
                    pref_h: None,
                },
            };
            let (active_has_items, active_zoomable) = match active_key {
                Some(TabKey::Item(item)) => (true, policy.item_zoomable(item)),
                Some(TabKey::Layout(sub)) => {
                    let m = memo[&sub];
                    (m.active_has_items, m.active_zoomable)
                }
                None => (false, true),
            };
            NodeMemo {
                visible,
                has_central,
                active_has_items,
                active_zoomable,
                has_items,
                has_pinned,
                all_items_closable,
                bounds: inner.with_insets(insets),
            }
        }
        NodeKind::Split { axis, children } => {
            let mut visible_children = 0usize;
            let mut has_central = false;
            let mut has_items = false;
            let mut active_has_items = false;
            let mut active_zoomable = true;
            let mut has_pinned = false;
            let mut all_items_closable = true;
            let mut sum_main_min = 0.0_f64;
            let mut sum_main_max: Option<f64> = Some(0.0);
            let mut max_cross_min = 0.0_f64;
            let mut cross_all_bounded = true;
            let mut max_cross_max = 0.0_f64;

            for child in children {
                let m = premeasure_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    child.node,
                    metrics,
                    shapes,
                    offered_hint,
                    memo,
                    limits,
                );
                has_central |= m.has_central;
                has_items |= m.has_items;
                active_has_items |= m.active_has_items;
                active_zoomable &= m.active_zoomable;
                has_pinned |= m.has_pinned;
                all_items_closable &= m.all_items_closable;
                if !m.visible {
                    continue;
                }
                visible_children += 1;
                let (m_min, m_max, c_min, c_max) = match axis {
                    Axis::Horizontal => (
                        m.bounds.min_w,
                        m.bounds.max_w,
                        m.bounds.min_h,
                        m.bounds.max_h,
                    ),
                    Axis::Vertical => (
                        m.bounds.min_h,
                        m.bounds.max_h,
                        m.bounds.min_w,
                        m.bounds.max_w,
                    ),
                };
                sum_main_min = (sum_main_min + m_min).min(f64::MAX);
                sum_main_max = match (sum_main_max, m_max) {
                    (Some(a), Some(b)) => Some((a + b).min(f64::MAX)),
                    _ => None,
                };
                max_cross_min = max_cross_min.max(c_min);
                match c_max {
                    Some(cm) => max_cross_max = max_cross_max.max(cm),
                    None => cross_all_bounded = false,
                }
            }
            let bounds = if visible_children == 0 {
                zero_bounds
            } else {
                let sep = config.nominal_separator();
                let total_sep = sep * (visible_children.saturating_sub(1) as f64);
                sum_main_min = (sum_main_min + total_sep).min(f64::MAX);
                if let Some(mx) = &mut sum_main_max {
                    *mx = (*mx + total_sep).min(f64::MAX);
                }
                let cross_max = cross_all_bounded.then(|| max_cross_max.max(max_cross_min));
                match axis {
                    Axis::Horizontal => ResolvedBounds {
                        min_w: sum_main_min,
                        max_w: sum_main_max,
                        pref_w: None,
                        min_h: max_cross_min,
                        max_h: cross_max,
                        pref_h: None,
                    },
                    Axis::Vertical => ResolvedBounds {
                        min_w: max_cross_min,
                        max_w: cross_max,
                        pref_w: None,
                        min_h: sum_main_min,
                        max_h: sum_main_max,
                        pref_h: None,
                    },
                }
            };
            NodeMemo {
                visible: visible_children > 0,
                has_central,
                active_has_items,
                active_zoomable,
                has_items,
                has_pinned,
                all_items_closable,
                bounds,
            }
        }
        NodeKind::Grid {
            shape, children, ..
        } => {
            let resolved = shapes(node_id)
                .unwrap_or_else(|| resolve_grid_shape(*shape, children.len(), offered_hint));
            let base = limits.len();
            limits.resize(
                base + resolved.columns + resolved.rows,
                super::tracks::Limit::default(),
            );
            let mut any_visible = false;
            let mut has_central = false;
            let mut has_items = false;
            let mut active_has_items = false;
            let mut active_zoomable = true;
            let mut has_pinned = false;
            let mut all_items_closable = true;

            let capacity = resolved.rows.saturating_mul(resolved.columns);
            for (idx, &cid) in children.iter().enumerate() {
                let m = premeasure_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    cid,
                    metrics,
                    shapes,
                    offered_hint,
                    memo,
                    limits,
                );
                has_central |= m.has_central;
                has_items |= m.has_items;
                active_has_items |= m.active_has_items;
                active_zoomable &= m.active_zoomable;
                has_pinned |= m.has_pinned;
                all_items_closable &= m.all_items_closable;
                if !m.visible {
                    continue;
                }
                any_visible = true;
                if idx >= capacity {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                limits[base + c].include(m.bounds.min_w, m.bounds.max_w);
                limits[base + resolved.columns + r].include(m.bounds.min_h, m.bounds.max_h);
            }

            let sep = config.nominal_separator();
            let col_sep = sep * (resolved.columns.saturating_sub(1) as f64);
            let row_sep = sep * (resolved.rows.saturating_sub(1) as f64);

            let (cols, rows) = limits[base..].split_at(resolved.columns);
            let aggregate = |tracks: &[super::tracks::Limit], sep: f64| {
                let min = (tracks.iter().map(|l| l.min).sum::<f64>() + sep).min(f64::MAX);
                let max = tracks
                    .iter()
                    .map(|l| l.max)
                    .sum::<Option<f64>>()
                    .map(|v| (v + sep).min(f64::MAX));
                (min, max)
            };
            let (min_w, max_w) = aggregate(cols, col_sep);
            let (min_h, max_h) = aggregate(rows, row_sep);
            limits.truncate(base);
            NodeMemo {
                visible: any_visible,
                has_central,
                active_has_items,
                active_zoomable,
                has_items,
                has_pinned,
                all_items_closable,
                bounds: ResolvedBounds {
                    min_w,
                    max_w,
                    pref_w: None,
                    min_h,
                    max_h,
                    pref_h: None,
                },
            }
        }
    };
    memo.insert(node_id, entry);
    entry
}

fn should_show_tab_bar(visibility: TabBarVisibility, visible_count: usize) -> bool {
    match visibility {
        TabBarVisibility::Always => true,
        TabBarVisibility::AutoHideSingle => visible_count > 1,
        TabBarVisibility::Hidden => false,
    }
}

pub(crate) fn tabs_geometry(
    bounds: LogicalRect,
    insets: ChromeInsets,
    show_bar: bool,
) -> Result<(Option<LogicalRect>, LogicalRect), DockError> {
    let inner = LogicalRect::new(
        bounds.x() + insets.left.max(0.0),
        bounds.y() + insets.top.max(0.0),
        (bounds.width() - insets.horizontal()).max(0.0),
        (bounds.height() - insets.top.max(0.0) - insets.bottom.max(0.0)).max(0.0),
    )?;
    if show_bar && insets.header_height > 0.0 && inner.width() > 0.0 && inner.height() > 0.0 {
        let height = insets.header_height.min(inner.height());
        let header = LogicalRect::new(inner.x(), inner.y(), inner.width(), height)?;
        Ok((Some(header), inner.inset_top(height)?))
    } else {
        Ok((None, inner))
    }
}

pub(crate) fn apply_content_insets(
    rect: LogicalRect,
    insets: ChromeInsets,
) -> Result<LogicalRect, DockError> {
    layout_rect(
        (rect.x() + insets.left.max(0.0)).min(rect.max().x()),
        (rect.y() + insets.top.max(0.0) + insets.header_height.max(0.0)).min(rect.max().y()),
        (rect.width() - insets.horizontal()).max(0.0),
        (rect.height() - insets.vertical()).max(0.0),
    )
}

pub(crate) fn clamp_leaf_bounds(
    slot: LogicalRect,
    sizing: PaneSizing,
    overflow: PaneOverflowPolicy,
) -> Result<LogicalRect, DockError> {
    let extent = |offered: f64, size: crate::AxisSizing| {
        let min = if overflow == PaneOverflowPolicy::Clip {
            size.minimum()
        } else {
            0.0
        };
        offered.clamp(min, size.maximum().unwrap_or(f64::MAX))
    };
    layout_rect(
        slot.x(),
        slot.y(),
        extent(slot.width(), sizing.width()),
        extent(slot.height(), sizing.height()),
    )
}
