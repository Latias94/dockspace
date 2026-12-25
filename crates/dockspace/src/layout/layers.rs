//! Paint order, visible geometry and opaque hit arbitration.
use super::{
    DockSide, FloatingId, LayoutDirection, LogicalPoint, LogicalRect, NodeId, ResizeEdge, RootId,
    SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedSplitter, SolvedTree, SurfaceHitOwner,
    SurfaceLayout,
};
/// One borrowed paint layer. Closed strips and empty main areas have no content tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceLayerRef<'a> {
    /// Paint and hit-test identity.
    pub owner: SurfaceHitOwner,
    /// Root identity, absent for an empty main area.
    pub root: Option<RootId>,
    /// Unclipped frame bounds.
    pub bounds: LogicalRect,
    /// Visible frame bounds.
    pub clip_bounds: LogicalRect,
    /// Rendered content, if present.
    pub tree: Option<&'a SolvedTree>,
    /// Floating metadata, if applicable.
    pub floating: Option<&'a SolvedFloating>,
    /// Drawer metadata, if applicable.
    pub edge_dock: Option<&'a SolvedEdgeDock>,
}

/// Topmost operable resize control under a surface-local point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SurfaceResizeHit<'a> {
    /// A floating resize edge or corner.
    Floating(FloatingId, ResizeEdge),
    /// Drawer handle.
    EdgeDock(DockSide),
    /// Intersection of multiple dividers.
    Junction(&'a SolvedJunction),
    /// Single divider.
    Splitter(&'a SolvedSplitter),
}

impl SurfaceLayout {
    /// Layers in back-to-front order, including visible collapsed strips.
    pub fn layers(&self) -> impl DoubleEndedIterator<Item = SurfaceLayerRef<'_>> + '_ {
        let drawers = |island| {
            self.edge_docks
                .iter()
                .filter(move |d| {
                    d.is_island() == island && (d.open || d.collapsed_strip_bounds.is_some())
                })
                .map(|d| SurfaceLayerRef {
                    owner: d.owner(),
                    root: Some(d.root),
                    bounds: d.bounds,
                    clip_bounds: d.bounds,
                    tree: d.tree.as_ref().filter(|_| d.open),
                    floating: None,
                    edge_dock: Some(d),
                })
        };
        let main = SurfaceLayerRef {
            owner: SurfaceHitOwner::Main,
            root: self.main_root,
            bounds: self.main_bounds,
            clip_bounds: self.main_bounds,
            tree: self.main.as_ref(),
            floating: None,
            edge_dock: None,
        };
        drawers(false)
            .chain(std::iter::once(main))
            .chain(drawers(true))
            .chain(self.contained.iter().map(|f| SurfaceLayerRef {
                owner: SurfaceHitOwner::Floating(f.id),
                root: Some(f.root),
                bounds: f.outer_bounds,
                clip_bounds: f.clip_bounds,
                tree: Some(&f.tree),
                floating: Some(f),
                edge_dock: None,
            }))
    }

    /// Layers in pointer hit-test order.
    pub fn layers_front_to_back(&self) -> impl Iterator<Item = SurfaceLayerRef<'_>> + '_ {
        self.layers().rev()
    }

    /// Clipped header if it is visible through the upper layers.
    pub fn visible_header_bounds(&self, node: NodeId) -> Option<LogicalRect> {
        self.tabs(node)?
            .header_clip_bounds
            .filter(|_| self.has_visible_tab_header(node))
    }

    /// Clipped header if it is visible after excluding `excluded` from upper-layer occlusion.
    pub fn visible_header_bounds_excluding(
        &self,
        node: NodeId,
        excluded: crate::DragSource,
    ) -> Option<LogicalRect> {
        self.tabs(node)?
            .header_clip_bounds
            .filter(|_| self.has_visible_tab_header_excluding(node, excluded))
    }

    /// Whether this surface is zoomed with no visible tab-strip header anywhere on the surface,
    /// so hosts should render a surface-level fallback Restore/Unzoom control.
    #[must_use]
    pub fn needs_surface_unzoom_fallback(&self) -> bool {
        self.zoomed.is_some()
            && self
                .all_tabs()
                .all(|tabs| !self.tab_header_visible_ref(tabs, None))
    }

    /// Canonical top-trailing (RTL-aware) corner rectangle inside [`Self::main_bounds`] for a
    /// surface-level Restore/Unzoom fallback control, or `None` when
    /// [`Self::needs_surface_unzoom_fallback`] is `false` or the requested dimensions/main bounds
    /// are non-positive or non-finite.
    #[must_use]
    pub fn surface_unzoom_fallback_rect(
        &self,
        width: f64,
        height: f64,
        margin: f64,
    ) -> Option<LogicalRect> {
        if !self.needs_surface_unzoom_fallback() {
            return None;
        }
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return None;
        }
        let margin = if margin.is_finite() {
            margin.max(0.0)
        } else {
            0.0
        };
        let w = width.min(self.main_bounds.width());
        let h = height.min(self.main_bounds.height());
        if !(w > 0.0 && h > 0.0) {
            return None;
        }
        let x = match self.direction {
            LayoutDirection::Rtl => (self.main_bounds.x() + margin)
                .min(self.main_bounds.max().x() - w)
                .max(self.main_bounds.x()),
            LayoutDirection::Ltr => {
                (self.main_bounds.max().x() - margin - w).max(self.main_bounds.x())
            }
        };
        let y = (self.main_bounds.y() + margin)
            .min(self.main_bounds.max().y() - h)
            .max(self.main_bounds.y());
        LogicalRect::new(x, y, w, h).ok()
    }

    /// Logical bounds occupied by the host/adapter's built-in headerless Unzoom fallback control
    /// in this frame, if one is mounted (`None` when not zoomed, when a tab bar exposes Unzoom,
    /// or when the host disabled the built-in fallback control).
    ///
    /// Hosts can read this rectangle inside layout callbacks (for example `on_layout_solved`) to
    /// exclude the built-in fallback control from their own corner overlay toolbars.
    #[must_use]
    pub const fn surface_unzoom_fallback_bounds(&self) -> Option<LogicalRect> {
        self.surface_unzoom_fallback_bounds
    }

    /// Records the logical bounds reserved by the surface's built-in headerless Unzoom fallback
    /// control for this solved frame. Non-positive rectangles or bounds recorded when
    /// [`Self::needs_surface_unzoom_fallback`] is `false` are normalized to `None`.
    pub fn set_surface_unzoom_fallback_bounds(&mut self, bounds: Option<LogicalRect>) {
        self.surface_unzoom_fallback_bounds = if self.needs_surface_unzoom_fallback() {
            bounds.filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
        } else {
            None
        };
    }

    pub(crate) fn rect_fully_covered_by(
        rect: LogicalRect,
        covers_iter: impl Iterator<Item = LogicalRect>,
    ) -> bool {
        if rect.width() <= 0. || rect.height() <= 0. {
            return false;
        }
        // This read-only query also runs outside a solve. Keep its scratch local to
        // the calling thread so shared layouts stay immutable and Sync.
        thread_local! {
            static COVERS: std::cell::RefCell<Vec<LogicalRect>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        COVERS.with_borrow_mut(|covers| {
            covers.clear();
            covers.extend(covers_iter.filter_map(|r| rect.intersect(r)));
            // Every slab uses the same Y ordering. Merge its active intervals in one pass.
            covers.sort_unstable_by(|a, b| a.y().total_cmp(&b.y()));
            let mut x = rect.x();
            while x < rect.max().x() {
                let mut next = rect.max().x();
                let mut y = rect.y();
                for cover in covers.iter() {
                    if cover.x() > x {
                        next = next.min(cover.x());
                    } else if cover.max().x() > x {
                        if cover.y() > y {
                            return false;
                        }
                        next = next.min(cover.max().x());
                        y = y.max(cover.max().y());
                    }
                }
                if y < rect.max().y() {
                    return false;
                }
                x = next;
            }
            true
        })
    }

    /// Drawer presenting the specified root.
    pub fn edge_dock_for_root(&self, root: RootId) -> Option<&SolvedEdgeDock> {
        self.edge_docks.iter().find(|d| d.root == root)
    }

    /// Floating frame by stable identity.
    pub fn floating(&self, id: FloatingId) -> Option<&SolvedFloating> {
        self.contained.iter().find(|f| f.id == id)
    }

    /// Rendered layer containing a node.
    pub fn layer_for_node(&self, node: NodeId) -> Option<SurfaceLayerRef<'_>> {
        self.layers()
            .find(|l| l.tree.is_some_and(|t| t.node_bounds.contains_key(&node)))
    }

    /// Resolves resize controls in paint order. Opaque interiors block lower layers.
    pub fn resize_target_at(&self, point: LogicalPoint) -> Option<SurfaceResizeHit<'_>> {
        self.resize_target_at_excluding(point, None)
    }

    /// Resolves resize controls after removing one root from hit testing.
    pub fn resize_target_at_excluding(
        &self,
        point: LogicalPoint,
        excluded_root: Option<RootId>,
    ) -> Option<SurfaceResizeHit<'_>> {
        fn interior(
            layer: SurfaceLayerRef<'_>,
            point: LogicalPoint,
        ) -> Option<SurfaceResizeHit<'_>> {
            let tree = layer.tree?;
            tree.junction_at(point)
                .map(SurfaceResizeHit::Junction)
                .or_else(|| tree.splitter_at(point).map(SurfaceResizeHit::Splitter))
        }
        if !self.bounds.contains(point) {
            return None;
        }
        let layers = || {
            self.layers_front_to_back()
                .filter(|l| excluded_root.is_none() || l.root != excluded_root)
        };
        for layer in layers() {
            match layer.owner {
                SurfaceHitOwner::Main | SurfaceHitOwner::DockedEdge(_) => break,
                _ => {}
            }
            if let Some(f) = layer.floating
                && let Some(edge) = f.resize_edge_at(point)
            {
                return Some(SurfaceResizeHit::Floating(f.id, edge));
            }
            if let Some(d) = layer.edge_dock
                && d.resize_handle.is_some_and(|r| r.contains(point))
            {
                return Some(SurfaceResizeHit::EdgeDock(d.side));
            }
            if layer.clip_bounds.contains(point) {
                return interior(layer, point);
            }
        }
        for dock in self
            .edge_docks
            .iter()
            .rev()
            .filter(|d| !d.is_island() && Some(d.root) != excluded_root)
        {
            if dock.resize_handle.is_some_and(|r| r.contains(point)) {
                return Some(SurfaceResizeHit::EdgeDock(dock.side));
            }
        }
        layers()
            .find(|l| l.clip_bounds.contains(point))
            .and_then(|l| interior(l, point))
    }
}

impl SolvedSplitter {
    /// Returns a centered visual grip rectangle clamped inside the pointer hit bounds.
    #[must_use]
    pub fn pill_bounds(&self, length: f64, thickness: f64) -> Option<LogicalRect> {
        if !(length.is_finite()
            && thickness.is_finite()
            && length > 0.0
            && thickness > 0.0
            && self.hit_bounds.width() > 0.0
            && self.hit_bounds.height() > 0.0)
        {
            return None;
        }
        let center = self.draw_bounds.center();
        let (width, height) = match self.axis {
            crate::Axis::Horizontal => (thickness, length),
            crate::Axis::Vertical => (length, thickness),
        };
        let width = width.min(self.hit_bounds.width());
        let height = height.min(self.hit_bounds.height());
        let x = (center.x() - width * 0.5).clamp(
            self.hit_bounds.x(),
            (self.hit_bounds.max().x() - width).max(self.hit_bounds.x()),
        );
        let y = (center.y() - height * 0.5).clamp(
            self.hit_bounds.y(),
            (self.hit_bounds.max().y() - height).max(self.hit_bounds.y()),
        );
        LogicalRect::new(x, y, width, height).ok()
    }

    /// Visual divider rectangle expressed relative to [`Self::hit_bounds`]'s top-left origin.
    ///
    /// Returns `None` when [`Self::draw_bounds`] has zero width or height. Skins whose splitter
    /// elements are mounted into `hit_bounds` (the expanded pointer target) can place their
    /// hairline directly at this relative rectangle instead of filling the full hit target.
    #[must_use]
    pub fn draw_bounds_in_hit_space(&self) -> Option<LogicalRect> {
        if !(self.draw_bounds.width() > 0.0 && self.draw_bounds.height() > 0.0) {
            return None;
        }
        LogicalRect::new(
            self.draw_bounds.x() - self.hit_bounds.x(),
            self.draw_bounds.y() - self.hit_bounds.y(),
            self.draw_bounds.width(),
            self.draw_bounds.height(),
        )
        .ok()
    }
}
