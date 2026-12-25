//! Per-surface presentation state and front-to-back hit testing.
use crate::{
    HeaderActionId, MeasuredTabStrip, PopupMenuHit, PopupNavigation, SolvedHeaderAction,
    SolvedPopupMenu, SolvedTabStrip, TabStripHit, nonnegative_finite,
};
use dockspace::{
    DockSide, DragSource, FloatingId, ItemId, JunctionId, LayoutDirection, LogicalPoint,
    LogicalRect, NodeId, ResizeEdge, RootId, SolvedEdgeDock, SplitterId, SurfaceHitOwner,
    SurfaceId, SurfaceLayerRef, SurfaceLayout, TabKey,
};
use std::collections::BTreeMap;

/// Host restrictions for one hit sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceHitOptions {
    /// Remove this root from layer arbitration, including its resize handles.
    pub excluded_root: Option<RootId>,
    /// A host modal consumes the entire sample, even over an open menu.
    pub modal_blocked: bool,
}

/// Highest priority target in a presented frame. Junction identities borrow the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceHit<'a> {
    /// Resolved input target.
    pub kind: SurfaceHitKind<'a>,
    /// Owning paint layer, absent for a popup, modal or outside point.
    pub owner: Option<SurfaceHitOwner>,
    /// Non-frontmost frame that the host may raise before dispatch.
    pub raise_floating: Option<FloatingId>,
}

/// Semantic chrome targets. Opaque backgrounds terminate the layer search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceHitKind<'a> {
    /// No layer contains this point.
    Outside,
    /// Input consumed by a host modal or unavailable header.
    Blocked,
    /// Select a row of the open menu.
    PopupRow(NodeId, TabKey),
    /// Close a row of the open menu.
    PopupRowClose(NodeId, TabKey),
    /// Popup border or padding, keeping the menu open.
    PopupChrome,
    /// Outside the open menu. Consume this sample and dismiss the menu.
    PopupDismissOutside,
    /// Operable floating edge or corner.
    FloatingResize(FloatingId, ResizeEdge),
    /// Button in a floating title bar.
    FloatingHeaderAction(FloatingId, HeaderActionId),
    /// Visible floating title background.
    FloatingTitle(FloatingId),
    /// Remaining opaque frame area.
    FloatingBackground(FloatingId),
    /// Registered drawer button, including mode and collapse actions.
    EdgeDockAction(DockSide, HeaderActionId),
    /// Drawer resize handle, including its portion over main content.
    EdgeDockResize(DockSide),
    /// Opaque collapsed drawer.
    EdgeDockCollapsedStrip(DockSide),
    /// Remaining opaque drawer interior.
    EdgeDockBackground(DockSide),
    /// Operable splitter junction.
    Junction(&'a JunctionId),
    /// Operable divider.
    Splitter(SplitterId),
    /// Clipped tab header target.
    TabStrip(NodeId, TabStripHit),
    /// Active pane content.
    Pane(ItemId),
    /// Empty part of the main area.
    EmptyArea,
}

impl<'a> SurfaceHit<'a> {
    fn new(kind: SurfaceHitKind<'a>, layer: Option<SurfaceLayerRef<'a>>) -> Self {
        Self {
            kind,
            owner: layer.map(|l| l.owner),
            raise_floating: layer
                .and_then(|l| l.floating)
                .filter(|f| !f.is_frontmost)
                .map(|f| f.id),
        }
    }
}

/// Presented popup geometry. The frame may include a host-painted outer border.
#[derive(Clone, Debug, PartialEq)]
pub struct OverflowPopup {
    /// Owning tabs node.
    pub node: NodeId,
    /// Outer opaque region including the border.
    pub frame: LogicalRect,
    /// Row and viewport geometry.
    pub menu: SolvedPopupMenu,
}

#[derive(Clone, Debug, Default)]
struct StripCache {
    offset: f64,
    measured: Option<MeasuredTabStrip>,
    solved: Option<SolvedTabStrip>,
}

#[derive(Clone, Debug, Default)]
struct ActionBucket {
    items: Vec<(HeaderActionId, LogicalRect)>,
    stale: bool,
}

/// Presentation data for one surface. The host controls cache invalidation and dispatch.
#[derive(Clone, Debug, Default)]
pub struct ChromeSurfaceState {
    strips: BTreeMap<NodeId, StripCache>,
    navigation: PopupNavigation<TabKey>,
    popup: Option<OverflowPopup>,
    floating_actions: BTreeMap<FloatingId, ActionBucket>,
    dock_actions: BTreeMap<RootId, ActionBucket>,
}

impl ActionBucket {
    fn register(&mut self, action: SolvedHeaderAction) {
        self.items.retain(|(existing, _)| *existing != action.id);
        self.items.push((action.id, action.bounds));
        self.stale = false;
    }
}

impl ChromeSurfaceState {
    /// Retained scroll position, including temporarily hidden nodes.
    pub fn scroll_offset(&self, node: NodeId) -> f64 {
        self.strips.get(&node).map_or(0.0, |s| s.offset)
    }

    /// Requests an offset for the next projection without changing presented geometry.
    pub fn set_scroll_offset(&mut self, node: NodeId, offset: f64) {
        self.strips.entry(node).or_default().offset = nonnegative_finite(offset);
    }

    /// Replaces intrinsic measurements for the next projection.
    pub fn set_measured(&mut self, node: NodeId, measured: MeasuredTabStrip) {
        self.strips.entry(node).or_default().measured = Some(measured);
    }

    /// Cached intrinsic measurements.
    pub fn measured(&self, node: NodeId) -> Option<&MeasuredTabStrip> {
        self.strips.get(&node)?.measured.as_ref()
    }

    /// Most recently presented strip.
    pub fn strip(&self, node: NodeId) -> Option<&SolvedTabStrip> {
        self.strips.get(&node)?.solved.as_ref()
    }

    /// Installs an independently solved strip and records its clamped offset.
    pub fn set_strip(&mut self, surface: SurfaceId, node: NodeId, strip: SolvedTabStrip) {
        let entry = self.strips.entry(node).or_default();
        entry.offset = strip.scroll_offset;
        entry.solved = Some(strip.with_drop_target(surface, node));
    }

    /// Projects cached measurements, reusing the previous output if available.
    pub fn reproject(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        header: LogicalRect,
        direction: LayoutDirection,
    ) -> Option<&SolvedTabStrip> {
        let entry = self.strips.get_mut(&node)?;
        let measured = entry.measured.as_ref()?;
        if let Some(out) = &mut entry.solved {
            measured.reproject_into(header, entry.offset, direction, out);
            out.drop_target = Some((surface, node));
        } else {
            entry.solved = Some(
                measured
                    .reproject(header, entry.offset, direction)
                    .with_drop_target(surface, node),
            );
        }
        let strip = entry.solved.as_ref()?;
        entry.offset = strip.scroll_offset;
        Some(strip)
    }

    /// Discards unpresented geometry while keeping measurements and scroll positions.
    /// Use [`Self::prune_nodes`] separately to remove deleted model nodes.
    pub fn retain_presented_strips(&mut self, keep_presented: impl Fn(NodeId) -> bool) {
        for (&node, entry) in &mut self.strips {
            if !keep_presented(node) {
                entry.solved = None;
            }
        }
        if self.popup.as_ref().is_some_and(|p| !keep_presented(p.node)) {
            self.close_popup();
        }
    }

    /// Retains live model nodes even when absent from the current frame.
    pub fn prune_nodes(&mut self, keep: impl Fn(NodeId) -> bool) {
        self.strips.retain(|&node, _| keep(node));
        if self.popup.as_ref().is_some_and(|p| !keep(p.node)) {
            self.close_popup();
        }
    }

    /// Starts a new menu generation and highlights its selected or first row.
    pub fn open_popup(&mut self, popup: OverflowPopup) {
        if !popup_is_usable(popup.frame, &popup.menu) {
            self.close_popup();
            return;
        }
        let rows = &popup.menu.rows;
        self.navigation.open(
            rows.iter()
                .find(|row| row.selected)
                .or_else(|| rows.first())
                .map(|r| r.key),
        );
        self.navigation
            .scroll_to(popup.menu.scroll_offset, popup.menu.max_scroll_offset);
        self.popup = Some(popup);
    }

    /// Replaces the presented geometry after scrolling or resizing, retaining identity.
    ///
    /// Closes the popup when navigation is closed or the frame, viewport or row list is empty.
    pub fn update_popup(&mut self, frame: LogicalRect, menu: SolvedPopupMenu) {
        if !self.navigation.is_open() || !popup_is_usable(frame, &menu) {
            self.close_popup();
            return;
        }
        if let Some(p) = &mut self.popup {
            p.frame = frame;
            self.navigation
                .scroll_to(menu.scroll_offset, menu.max_scroll_offset);
            if !menu
                .rows
                .iter()
                .any(|r| Some(&r.key) == self.navigation.highlighted())
            {
                self.navigation.highlight(menu.rows.first().map(|r| r.key));
            }
            p.menu = menu;
        }
    }

    /// Clears popup geometry and navigation.
    pub fn close_popup(&mut self) {
        self.navigation.close();
        self.popup = None;
    }

    /// Active popup geometry.
    pub fn popup(&self) -> Option<&OverflowPopup> {
        self.popup.as_ref().filter(|_| self.navigation.is_open())
    }

    /// Returns the popup only while its owning tab container is presented.
    #[must_use]
    pub fn popup_for<'a>(&'a self, layout: &SurfaceLayout) -> Option<&'a OverflowPopup> {
        self.popup()
            .filter(|popup| layout.tabs(popup.node).is_some())
    }

    /// Retained popup navigation, including its generation.
    pub const fn navigation(&self) -> &PopupNavigation<TabKey> {
        &self.navigation
    }

    /// Updates navigation for an active popup. Use the surface methods to replace its geometry.
    pub fn navigation_mut(&mut self) -> Option<&mut PopupNavigation<TabKey>> {
        self.popup
            .as_ref()
            .filter(|_| self.navigation.is_open())
            .map(|_| &mut self.navigation)
    }

    /// Clears frame-local registrations while preserving allocation capacity for active owners.
    pub fn clear_actions(&mut self) {
        clear_buckets(&mut self.floating_actions);
        clear_buckets(&mut self.dock_actions);
    }

    /// Registers a title button in paint order.
    pub fn register_floating_action(&mut self, id: FloatingId, action: SolvedHeaderAction) {
        self.floating_actions
            .entry(id)
            .or_default()
            .register(action);
    }

    /// Registers a drawer control in paint order, including a fallback pill or strip toggle.
    pub fn register_edge_dock_action(&mut self, root: RootId, action: SolvedHeaderAction) {
        self.dock_actions.entry(root).or_default().register(action);
    }

    /// Returns registered title actions for `id` in paint order.
    #[must_use]
    pub fn floating_actions(&self, id: FloatingId) -> &[(HeaderActionId, LogicalRect)] {
        self.floating_actions
            .get(&id)
            .map_or(&[], |bucket| bucket.items.as_slice())
    }

    /// Returns registered drawer actions for `root` in paint order.
    #[must_use]
    pub fn edge_dock_actions(&self, root: RootId) -> &[(HeaderActionId, LogicalRect)] {
        self.dock_actions
            .get(&root)
            .map_or(&[], |bucket| bucket.items.as_slice())
    }
}

impl ChromeSurfaceState {
    /// Resolves one point in paint order without changing navigation, focus or Z order.
    pub fn hit_test<'a>(
        &self,
        layout: &'a SurfaceLayout,
        point: LogicalPoint,
        options: SurfaceHitOptions,
    ) -> SurfaceHit<'a> {
        use SurfaceHitKind as Hit;
        if options.modal_blocked {
            return SurfaceHit::new(Hit::Blocked, None);
        }
        if let Some(popup) = self.popup_for(layout) {
            let kind = if popup.frame.contains(point) {
                match popup.menu.hit_test(point) {
                    Some(PopupMenuHit::RowBody(key)) => Hit::PopupRow(popup.node, key),
                    Some(PopupMenuHit::RowClose(key)) => Hit::PopupRowClose(popup.node, key),
                    None => Hit::PopupChrome,
                }
            } else {
                Hit::PopupDismissOutside
            };
            return SurfaceHit::new(kind, None);
        }
        if !layout.bounds.contains(point) {
            return SurfaceHit::new(Hit::Outside, None);
        }
        let included = |layer: &SurfaceLayerRef<'_>| {
            options.excluded_root.is_none() || options.excluded_root != layer.root
        };
        for layer in layout.layers_front_to_back() {
            if layer.owner == SurfaceHitOwner::Main {
                // Docked grips straddle the main boundary. Test them after every overlay
                // and before main content even if the pointer is outside the drawer.
                for drawer in layout.layers_front_to_back().filter(included) {
                    if let Some(dock) = drawer.edge_dock
                        && !dock.is_island()
                        && let Some(control) = self.dock_control(dock, point)
                    {
                        return SurfaceHit::new(control, Some(drawer));
                    }
                }
            }
            if !included(&layer) {
                continue;
            }
            let hit = |kind| SurfaceHit::new(kind, Some(layer));
            let interior = |fallback| {
                hit(self
                    .interior(layout, layer, point, options.excluded_root)
                    .unwrap_or(fallback))
            };
            if let Some(f) = layer.floating {
                if let Some(edge) = f.resize_edge_at(point) {
                    return hit(Hit::FloatingResize(f.id, edge));
                }
                if f.visible_title_bounds().is_some_and(|r| r.contains(point)) {
                    let action = action_at(self.floating_actions(f.id), point);
                    return hit(action.map_or(Hit::FloatingTitle(f.id), |id| {
                        Hit::FloatingHeaderAction(f.id, id)
                    }));
                }
                if f.clip_bounds.contains(point) {
                    return interior(Hit::FloatingBackground(f.id));
                }
            } else if let Some(dock) = layer.edge_dock {
                if dock.is_island()
                    && let Some(control) = self.dock_control(dock, point)
                {
                    return hit(control);
                }
                if dock
                    .collapsed_strip_bounds
                    .is_some_and(|r| r.contains(point))
                {
                    return hit(Hit::EdgeDockCollapsedStrip(dock.side));
                }
                if dock.open && dock.bounds.contains(point) {
                    return interior(Hit::EdgeDockBackground(dock.side));
                }
            } else {
                if layout
                    .surface_unzoom_fallback_bounds()
                    .is_some_and(|r| r.contains(point))
                {
                    return hit(Hit::Blocked);
                }
                if layer.bounds.contains(point) {
                    return interior(Hit::EmptyArea);
                }
            }
        }
        SurfaceHit::new(Hit::Outside, None)
    }

    /// Returns whether `point` hits the surface's built-in headerless Unzoom fallback control
    /// after accounting for modals, open popups, and upper layers.
    #[must_use]
    pub fn hit_surface_unzoom_fallback(
        &self,
        layout: &SurfaceLayout,
        point: LogicalPoint,
        options: SurfaceHitOptions,
    ) -> bool {
        if options.modal_blocked || self.popup_for(layout).is_some() {
            return false;
        }
        let Some(rect) = layout.surface_unzoom_fallback_bounds() else {
            return false;
        };
        if !rect.contains(point) || !layout.bounds.contains(point) {
            return false;
        }
        let hit = self.hit_test(layout, point, options);
        hit.owner == Some(SurfaceHitOwner::Main) && hit.kind == SurfaceHitKind::Blocked
    }

    fn dock_control(
        &self,
        dock: &SolvedEdgeDock,
        point: LogicalPoint,
    ) -> Option<SurfaceHitKind<'static>> {
        if let Some(id) = action_at(self.edge_dock_actions(dock.root), point) {
            return Some(SurfaceHitKind::EdgeDockAction(dock.side, id));
        }
        dock.resize_handle
            .filter(|r| r.contains(point) && (dock.open || (dock.collapsible && dock.can_expand())))
            .map(|_| SurfaceHitKind::EdgeDockResize(dock.side))
    }

    fn interior<'a>(
        &self,
        layout: &'a SurfaceLayout,
        layer: SurfaceLayerRef<'a>,
        point: LogicalPoint,
        excluded: Option<RootId>,
    ) -> Option<SurfaceHitKind<'a>> {
        use SurfaceHitKind as Hit;
        let tree = layer.tree?;
        if let Some(j) = tree.junction_at(point) {
            return Some(Hit::Junction(&j.id));
        }
        if let Some(s) = tree.splitter_at(point) {
            return Some(Hit::Splitter(s.id));
        }
        for tabs in tree.tabs.iter().rev() {
            if !tabs.header_bounds.is_some_and(|r| r.contains(point)) {
                continue;
            }
            let clip = match excluded {
                Some(root) => {
                    layout.visible_header_bounds_excluding(tabs.node, DragSource::Root(root))
                }
                None => layout.visible_header_bounds(tabs.node),
            };
            if let Some(clip) = clip.filter(|r| r.contains(point)) {
                let target = self
                    .strip(tabs.node)
                    .and_then(|s| s.hit_test_clipped(point, clip));
                return Some(target.map_or(Hit::Blocked, |t| Hit::TabStrip(tabs.node, t)));
            }
        }
        tree.panes
            .iter()
            .rev()
            .find(|p| p.clip_bounds.contains(point))
            .map(|p| Hit::Pane(p.item))
    }
}

fn popup_is_usable(frame: LogicalRect, menu: &SolvedPopupMenu) -> bool {
    !menu.rows.is_empty()
        && frame.width() > 0.0
        && frame.height() > 0.0
        && menu.viewport.width() > 0.0
        && menu.viewport.height() > 0.0
}

fn clear_buckets<K: Ord>(buckets: &mut BTreeMap<K, ActionBucket>) {
    buckets.retain(|_, bucket| {
        if bucket.items.is_empty() && bucket.stale {
            false
        } else {
            bucket.stale = bucket.items.is_empty();
            bucket.items.clear();
            true
        }
    });
}

fn action_at(
    actions: &[(HeaderActionId, LogicalRect)],
    point: LogicalPoint,
) -> Option<HeaderActionId> {
    actions
        .iter()
        .rev()
        .find(|(_, bounds)| bounds.contains(point))
        .map(|(id, _)| *id)
}
