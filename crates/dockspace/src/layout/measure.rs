//! Root chrome and subtree sizing for static and interactive layout solves.

use std::collections::BTreeMap;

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
use crate::policy::{DockPolicy, LayoutConfig, PaneOverflowPolicy, TabBarVisibility};
use crate::tree::{NodeKind, Root, SplitChild, Surface, WorkspaceTree};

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
        Self {
            surface: surface.id,
            root: root.id,
            root_node: root.node,
            is_floating: surface.contained.iter().any(|frame| frame.root == root.id),
            has_floating_title_bar: false,
            edge_dock: surface
                .edge_docks
                .values()
                .find(|dock| dock.root == root.id)
                .map(|d| d.side),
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
            is_zoomed: matches!(self.zoom, Some(ZoomTarget::Node(id)) if id == node)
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
    fn pane(sizing: PaneSizing, floor: LogicalSize) -> Self {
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

    fn with_insets(self, insets: ChromeInsets) -> Self {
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
    shapes: &mut BTreeMap<NodeId, ResolvedGridShape>,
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
            let visible: Vec<&SplitChild> = children
                .iter()
                .filter(|c| tree.is_node_visible(c.node))
                .collect();
            if visible.is_empty() {
                return;
            }
            if visible.len() == 1 {
                precompute_grid_shapes(
                    tree,
                    policy,
                    config,
                    chrome,
                    visible[0].node,
                    offered,
                    metrics,
                    shapes,
                );
                return;
            }
            let tracks = TrackLayout::new(offered, *axis, visible.len(), config);
            let weight_sum = scaled_sum(visible.iter().map(|c| c.weight));
            let count = visible.len();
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
            let cw = if col_weights.len() == resolved.columns {
                col_weights.clone()
            } else {
                vec![1.0; resolved.columns]
            };
            let rw = if row_weights.len() == resolved.rows {
                row_weights.clone()
            } else {
                vec![1.0; resolved.rows]
            };
            let cw_sum = scaled_sum(cw.iter().copied());
            let rw_sum = scaled_sum(rw.iter().copied());
            let col_ws: Vec<f64> = cw
                .iter()
                .map(|&w| avail_w * weight_share(w, cw_sum, resolved.columns))
                .collect();
            let row_hs: Vec<f64> = rw
                .iter()
                .map(|&w| avail_h * weight_share(w, rw_sum, resolved.rows))
                .collect();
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
                    col_ws[c].max(0.0),
                    row_hs[r].max(0.0),
                )
                .unwrap_or(offered);
                precompute_grid_shapes(tree, policy, config, chrome, *cid, cell, metrics, shapes);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct NodeMemo {
    pub(super) visible: bool,
    pub(super) has_central: bool,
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
    shapes: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
    memo: &mut FastMap<NodeId, NodeMemo>,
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
            has_central: false,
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
            has_central: false,
            bounds: zero_bounds,
        },
        NodeKind::Pane { item } => {
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            NodeMemo {
                visible: true,
                has_central: false,
                bounds: ResolvedBounds::pane(metrics.pane_sizing(*item), config.minimum_pane_size)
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
            let mut first_visible = None;
            let mut selected_visible = None;
            for (idx, child) in children.iter().enumerate() {
                let child_vis = match child.key {
                    TabKey::Item(item) => !tree.is_item_hidden(item),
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
                        );
                        has_central |= m.has_central;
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
                Some(TabKey::Item(item)) => {
                    ResolvedBounds::pane(metrics.pane_sizing(item), config.minimum_pane_size)
                }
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
            NodeMemo {
                visible,
                has_central,
                bounds: inner.with_insets(insets),
            }
        }
        NodeKind::Split { axis, children } => {
            let mut visible_children = 0usize;
            let mut has_central = false;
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
                );
                has_central |= m.has_central;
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
                bounds,
            }
        }
        NodeKind::Grid {
            shape, children, ..
        } => {
            let resolved = shapes
                .get(&node_id)
                .copied()
                .unwrap_or_else(|| resolve_grid_shape(*shape, children.len(), offered_hint));
            let mut col_mins = vec![0.0_f64; resolved.columns];
            let mut row_mins = vec![0.0_f64; resolved.rows];
            let mut col_has_vis = vec![false; resolved.columns];
            let mut row_has_vis = vec![false; resolved.rows];
            let mut col_all_bounded = vec![true; resolved.columns];
            let mut row_all_bounded = vec![true; resolved.rows];
            let mut col_max_env = vec![0.0_f64; resolved.columns];
            let mut row_max_env = vec![0.0_f64; resolved.rows];
            let mut any_visible = false;
            let mut has_central = false;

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
                );
                has_central |= m.has_central;
                if !m.visible {
                    continue;
                }
                any_visible = true;
                if idx >= capacity {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                col_has_vis[c] = true;
                row_has_vis[r] = true;
                col_mins[c] = col_mins[c].max(m.bounds.min_w);
                row_mins[r] = row_mins[r].max(m.bounds.min_h);
                match m.bounds.max_w {
                    Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
                    None => col_all_bounded[c] = false,
                }
                match m.bounds.max_h {
                    Some(my) => row_max_env[r] = row_max_env[r].max(my),
                    None => row_all_bounded[r] = false,
                }
            }

            let sep = config.nominal_separator();
            let col_sep = sep * (resolved.columns.saturating_sub(1) as f64);
            let row_sep = sep * (resolved.rows.saturating_sub(1) as f64);
            let min_w = (col_mins.iter().sum::<f64>() + col_sep).min(f64::MAX);
            let min_h = (row_mins.iter().sum::<f64>() + row_sep).min(f64::MAX);
            let max_w = if (0..resolved.columns).all(|c| col_has_vis[c] && col_all_bounded[c]) {
                Some(
                    ((0..resolved.columns)
                        .map(|c| col_max_env[c].max(col_mins[c]))
                        .sum::<f64>()
                        + col_sep)
                        .min(f64::MAX),
                )
            } else {
                None
            };
            let max_h = if (0..resolved.rows).all(|r| row_has_vis[r] && row_all_bounded[r]) {
                Some(
                    ((0..resolved.rows)
                        .map(|r| row_max_env[r].max(row_mins[r]))
                        .sum::<f64>()
                        + row_sep)
                        .min(f64::MAX),
                )
            } else {
                None
            };
            NodeMemo {
                visible: any_visible,
                has_central,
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

/// Computes bottom-up composed minimum/maximum/preferred logical bounds for `node_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_node_bounds(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
) -> ResolvedBounds {
    premeasure_node(
        tree,
        policy,
        config,
        chrome,
        node_id,
        metrics,
        frozen_grids,
        offered_hint,
        &mut FastMap::default(),
    )
    .bounds
}

/// Computes shared-track `(col_mins, col_maxs, row_mins, row_maxs)` for a `Grid` using envelope maxima:
/// a shared track is unbounded (`None`) if any visible cell in it is unbounded (or it has no visible cells),
/// otherwise its maximum is the maximum of its cells' upper bounds clamped `>= track_min`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn compute_grid_track_bounds(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    children: &[NodeId],
    resolved: ResolvedGridShape,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
) -> (Vec<f64>, Vec<Option<f64>>, Vec<f64>, Vec<Option<f64>>) {
    let mut col_mins = vec![0.0_f64; resolved.columns];
    let mut row_mins = vec![0.0_f64; resolved.rows];
    let mut col_has_vis = vec![false; resolved.columns];
    let mut row_has_vis = vec![false; resolved.rows];
    let mut col_all_bounded = vec![true; resolved.columns];
    let mut row_all_bounded = vec![true; resolved.rows];
    let mut col_max_env = vec![0.0_f64; resolved.columns];
    let mut row_max_env = vec![0.0_f64; resolved.rows];

    for (idx, cid) in children.iter().enumerate() {
        if !tree.is_node_visible(*cid) {
            continue;
        }
        let r = idx / resolved.columns;
        let c = idx % resolved.columns;
        if r >= resolved.rows {
            break;
        }
        let b = measure_node_bounds(
            tree,
            policy,
            config,
            chrome,
            *cid,
            metrics,
            frozen_grids,
            offered_hint,
        );
        col_has_vis[c] = true;
        row_has_vis[r] = true;
        col_mins[c] = col_mins[c].max(b.min_w);
        row_mins[r] = row_mins[r].max(b.min_h);
        match b.max_w {
            Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
            None => col_all_bounded[c] = false,
        }
        match b.max_h {
            Some(my) => row_max_env[r] = row_max_env[r].max(my),
            None => row_all_bounded[r] = false,
        }
    }

    let col_maxs: Vec<Option<f64>> = (0..resolved.columns)
        .map(|c| (col_has_vis[c] && col_all_bounded[c]).then(|| col_max_env[c].max(col_mins[c])))
        .collect();
    let row_maxs: Vec<Option<f64>> = (0..resolved.rows)
        .map(|r| (row_has_vis[r] && row_all_bounded[r]).then(|| row_max_env[r].max(row_mins[r])))
        .collect();
    (col_mins, col_maxs, row_mins, row_maxs)
}

#[allow(clippy::type_complexity)]
pub(super) fn compute_grid_track_bounds_memo(
    tree: &WorkspaceTree,
    children: &[NodeId],
    resolved: ResolvedGridShape,
    memo: &FastMap<NodeId, NodeMemo>,
) -> (Vec<f64>, Vec<Option<f64>>, Vec<f64>, Vec<Option<f64>>) {
    let mut col_mins = vec![0.0_f64; resolved.columns];
    let mut row_mins = vec![0.0_f64; resolved.rows];
    let mut col_has_vis = vec![false; resolved.columns];
    let mut row_has_vis = vec![false; resolved.rows];
    let mut col_all_bounded = vec![true; resolved.columns];
    let mut row_all_bounded = vec![true; resolved.rows];
    let mut col_max_env = vec![0.0_f64; resolved.columns];
    let mut row_max_env = vec![0.0_f64; resolved.rows];

    let capacity = resolved.rows.saturating_mul(resolved.columns);
    for (idx, &cid) in children.iter().take(capacity).enumerate() {
        let Some(&m) = memo.get(&cid) else {
            continue;
        };
        if !m.visible || !tree.nodes.contains_key(&cid) {
            continue;
        }
        let r = idx / resolved.columns;
        let c = idx % resolved.columns;
        col_has_vis[c] = true;
        row_has_vis[r] = true;
        col_mins[c] = col_mins[c].max(m.bounds.min_w);
        row_mins[r] = row_mins[r].max(m.bounds.min_h);
        match m.bounds.max_w {
            Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
            None => col_all_bounded[c] = false,
        }
        match m.bounds.max_h {
            Some(my) => row_max_env[r] = row_max_env[r].max(my),
            None => row_all_bounded[r] = false,
        }
    }

    let col_maxs: Vec<Option<f64>> = (0..resolved.columns)
        .map(|c| (col_has_vis[c] && col_all_bounded[c]).then(|| col_max_env[c].max(col_mins[c])))
        .collect();
    let row_maxs: Vec<Option<f64>> = (0..resolved.rows)
        .map(|r| (row_has_vis[r] && row_all_bounded[r]).then(|| row_max_env[r].max(row_mins[r])))
        .collect();
    (col_mins, col_maxs, row_mins, row_maxs)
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
    if show_bar && insets.header_height > 0.0 {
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
