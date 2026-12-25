#![no_main]

use std::collections::BTreeSet;
use std::time::Duration;

use arbitrary::Arbitrary;
use dockspace::*;
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct FuzzInput {
    initial_items: u8,
    rtl: bool,
    compress_overflow: bool,
    confirm_even_items: bool,
    ops: Vec<FuzzOp>,
}

#[derive(Arbitrary, Debug)]
struct SourcePick {
    index: u8,
    layout: bool,
}

#[derive(Arbitrary, Debug)]
enum FuzzOp {
    Activate(u8),
    SelectTab(u8, u8),
    SetVisibility(u8, bool),
    AddItem {
        target: u8,
        zone: u8,
        tab_index: Option<u8>,
    },
    AddItemAtRootEdge(u8),
    RemoveItem(u8),
    SwapNodes(u8, u8),
    DockAtRootEdge(SourcePick, u8),
    Zoom(u8),
    Unzoom(u8),
    SetEdgeDock {
        side: u8,
        auto_collapse: bool,
        size: u16,
    },
    ToggleEdgeDock(u8),
    SetEdgeDockSize(u8, u16),
    ResizeSplitter {
        idx: u8,
        dx: i16,
        dy: i16,
        commit: bool,
    },
    ResizeJunction {
        idx: u8,
        dx: i16,
        dy: i16,
        commit: bool,
    },
    ResizeEdgeDock {
        side: u8,
        delta: i16,
        commit: bool,
    },
    AdjustSplitter {
        idx: u8,
        mode: u8,
        delta: i16,
    },
    InteractiveDrag {
        source: SourcePick,
        tx: u16,
        ty: u16,
        shift: bool,
        alt: bool,
        use_tab_slot: bool,
        use_desktop: bool,
        over_foreign: bool,
        over_own_chrome: bool,
        samples: Vec<(i16, i16, u8)>,
        commit: bool,
    },
    ExternalDrag {
        tx: u16,
        ty: u16,
        use_tab_slot: bool,
        commit: bool,
    },
    FloatSource(SourcePick),
    MoveOrResizeFloat {
        idx: u8,
        resize: bool,
        edge: u8,
        dx: i16,
        dy: i16,
        commit: bool,
    },
    PopOut(SourcePick),
    DockBack {
        pop_idx: u8,
        target_idx: u8,
        zone: u8,
    },
    RequestClose {
        scope_kind: u8,
        pick: u8,
    },
    ResolvePendingClose {
        idx: u8,
        approve: bool,
    },
    DocumentRoundTrip,
    ToggleEdgeDockMode(u8),
    RebaseFloats(u16, u16, bool),
    SolveWithMotion {
        ts_ms: u32,
        width: u16,
        height: u16,
        use_spring: bool,
    },
    DockBackToPrimary(u8),
    DockFloatingBack(u8),
    SplitTab(SourcePick, u8),
    Pin(u8, bool),
    ZoomMember(u8, u8),
    Transaction(u8, bool, bool),
    BeginDrag(SourcePick),
    BeginResize(u8),
    Pointer(u16, u16),
    Finish(bool),
}

fn zone_from_u8(v: u8) -> DropZone {
    match v % 5 {
        0 => DropZone::Center,
        1 => DropZone::Left,
        2 => DropZone::Right,
        3 => DropZone::Top,
        _ => DropZone::Bottom,
    }
}

fn side_from_u8(v: u8) -> DockSide {
    match v % 4 {
        0 => DockSide::Left,
        1 => DockSide::Right,
        2 => DockSide::Top,
        _ => DockSide::Bottom,
    }
}

fn pick<T: Copy>(choices: &[T], index: u8) -> Option<T> {
    choices
        .get(usize::from(index) % choices.len().max(1))
        .copied()
}

fn pick_source(
    ds: &Dockspace,
    items: &[ItemId],
    source: SourcePick,
    bounds: LogicalRect,
    dir: LayoutDirection,
) -> Option<(SurfaceId, DragSource)> {
    if source.layout {
        let mut candidates = Vec::new();
        for surface in ds.surfaces() {
            let solved = ds.solve(surface, bounds, dir, &DefaultMetrics).unwrap();
            for tabs in solved.all_tabs() {
                for member in &tabs.members {
                    if member.visible && matches!(member.key, TabKey::Layout(_)) {
                        candidates.push((
                            surface,
                            DragSource::Tab {
                                tabs: tabs.node,
                                key: member.key,
                            },
                        ));
                    }
                }
            }
        }
        return pick(&candidates, source.index);
    }

    let item = pick(items, source.index)?;
    let loc = ds.item_location(item)?;
    let source = if loc.tab_index.is_some() {
        DragSource::Tab {
            tabs: loc.node,
            key: TabKey::Item(item),
        }
    } else {
        DragSource::Pane(loc.node)
    };
    Some((loc.surface, source))
}

fn allow_explicit_pane(ds: &Dockspace, source: DragSource, allowed_bare: &mut BTreeSet<ItemId>) {
    if let DragSource::Pane(node) = source {
        allowed_bare.extend(ds.items_in_node(node));
    }
}

// Publish multiple independent viewport snapshots, including windows on monitors left of
// and above the primary display. Their local dimensions and scale factors deliberately differ.
fn desktop_input(
    surfaces: &[SurfaceId],
    cursor: PhysicalPoint,
    over_foreign: bool,
    over_own_chrome: bool,
) -> DesktopDragInput {
    let viewports: Vec<_> = surfaces
        .iter()
        .enumerate()
        .map(|(index, &surface)| {
            let (x, y, scale) = match index % 3 {
                0 => (0.0, 0.0, 1.0),
                1 => (-1700.0, -350.0, 1.5),
                _ => (1160.0, -900.0, 2.0),
            };
            let logical = LogicalRect::new(
                0.0,
                0.0,
                if index == 0 { 1100.0 } else { 680.0 },
                480.0 + 80.0 * index as f64,
            )
            .unwrap();
            let physical =
                PhysicalRect::new(x, y, logical.width() * scale, logical.height() * scale).unwrap();
            let units = ScaleFactor::new(scale).unwrap();
            ViewportSnapshot::from_element_bounds(
                surface,
                physical,
                physical,
                logical,
                units,
                units,
                index == 0,
            )
        })
        .collect();
    let hovered = if over_foreign {
        None
    } else {
        viewports
            .iter()
            .rev()
            .find(|viewport| viewport.client_bounds.contains(cursor))
    };
    let hovered_surface = hovered.map(|viewport| viewport.surface);
    let hovered_local_pos = hovered.map(|viewport| viewport.desktop_to_local(cursor).unwrap());
    let monitors = [
        (-1920.0, -600.0, 1920.0, 1440.0, 1.5),
        (0.0, 0.0, 1920.0, 1080.0, 1.0),
        (1920.0, -1080.0, 2560.0, 1440.0, 2.0),
    ]
    .into_iter()
    .map(|(x, y, w, h, scale)| {
        let bounds = PhysicalRect::new(x, y, w, h).unwrap();
        MonitorWorkArea::physical(bounds, bounds, ScaleFactor::new(scale).unwrap(), x == 0.0)
    })
    .collect();
    DesktopDragInput {
        cursor,
        hovered_surface,
        hovered_local_pos,
        over_foreign_window: over_foreign,
        over_own_chrome,
        monitors,
        viewports,
    }
}

#[derive(Default)]
struct PreviewOracle {
    created: Option<SurfaceId>,
    visible: bool,
    closed: bool,
}

impl PreviewOracle {
    fn observe(&mut self, ds: &Dockspace, effects: Vec<DockEffect>) {
        for effect in effects {
            match effect {
                DockEffect::CreateProvisionalSurface { surface, .. } => {
                    assert!(
                        self.created.replace(surface).is_none(),
                        "preview created more than once per drag"
                    );
                    assert_eq!(ds.surface_kind(surface), Some(SurfaceKind::Provisional));
                    self.visible = true;
                }
                DockEffect::SetSurfaceVisible { surface, visible }
                    if self.created == Some(surface) =>
                {
                    assert!(!self.closed);
                    assert_ne!(self.visible, visible, "redundant preview visibility effect");
                    self.visible = visible;
                }
                DockEffect::MoveSurface { surface, .. } if self.created == Some(surface) => {
                    assert!(!self.closed && self.visible);
                }
                DockEffect::CloseSurface { surface } if self.created == Some(surface) => {
                    assert!(!self.closed);
                    self.closed = true;
                    self.visible = false;
                    assert_eq!(ds.surface_kind(surface), None);
                }
                _ => {}
            }
        }
    }

    fn finish(&self, ds: &Dockspace) {
        if let Some(surface) = self.created {
            assert!(
                self.closed && !self.visible,
                "gesture leaked a provisional preview"
            );
            assert_eq!(ds.surface_kind(surface), None);
            assert!(!ds.surfaces().contains(&surface));
        }
    }
}

fn collect_decl_items(node: &DockNode, out: &mut Vec<ItemId>) {
    match node {
        DockNode::Pane(id) => out.push(*id),
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                match tab {
                    TabDecl::Item(id) => out.push(*id),
                    TabDecl::Layout { node: sub, .. } => collect_decl_items(sub, out),
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                collect_decl_items(child, out);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                collect_decl_items(child, out);
            }
        }
    }
}

fn collect_bare_panes(node: &DockNode, bare: &mut BTreeSet<ItemId>) {
    match node {
        DockNode::Pane(item) => {
            bare.insert(*item);
        }
        DockNode::Tabs { .. } => {}
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                collect_bare_panes(child, bare);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                collect_bare_panes(child, bare);
            }
        }
    }
}

fn assert_interactive_chrome(ds: &Dockspace, allowed_bare: &mut BTreeSet<ItemId>, step: usize) {
    let layout = ds.to_layout();
    let mut bare = BTreeSet::new();
    for surface in &layout.surfaces {
        for root in surface
            .main
            .iter()
            .chain(surface.edge_docks.iter().map(|dock| &dock.root))
        {
            collect_bare_panes(&root.node, &mut bare);
        }
    }
    assert!(
        bare.is_subset(allowed_bare),
        "step {step} stranded panes without Tabs or Floating chrome: {:?}",
        bare.difference(allowed_bare).collect::<Vec<_>>()
    );
    *allowed_bare = bare;
}

fn assert_tree_valid(tree: &SolvedTree, clip: LogicalRect) {
    let eps = 1e-3;
    for pane in &tree.panes {
        assert!(pane.layout_bounds.x().is_finite() && pane.layout_bounds.y().is_finite());
        assert!(
            pane.layout_bounds.width().is_finite()
                && pane.layout_bounds.width() >= 0.0
                && pane.layout_bounds.height().is_finite()
                && pane.layout_bounds.height() >= 0.0
        );
        assert!(pane.clip_bounds.x() >= clip.x() - eps);
        assert!(pane.clip_bounds.y() >= clip.y() - eps);
        assert!(pane.clip_bounds.max().x() <= clip.max().x() + eps);
        assert!(pane.clip_bounds.max().y() <= clip.max().y() + eps);
    }
    for i in 0..tree.panes.len() {
        for j in (i + 1)..tree.panes.len() {
            let a = tree.panes[i].clip_bounds;
            let b = tree.panes[j].clip_bounds;
            let ox = a.max().x().min(b.max().x()) - a.x().max(b.x());
            let oy = a.max().y().min(b.max().y()) - a.y().max(b.y());
            assert!(
                ox <= eps || oy <= eps,
                "overlapping panes in solved tree: {a:?} vs {b:?}"
            );
        }
    }
}

fn assert_workspace_invariants(
    ds: &Dockspace,
    expected_items: &BTreeSet<ItemId>,
    bounds: LogicalRect,
    dir: LayoutDirection,
) {
    assert_eq!(ds.surface_kind(MAIN_SURFACE), Some(SurfaceKind::Main));
    let all = ds.all_items();
    let live: BTreeSet<ItemId> = all.iter().copied().collect();
    assert_eq!(all.len(), live.len(), "duplicate items in workspace");
    assert_eq!(
        &live, expected_items,
        "workspace items diverged from reference oracle"
    );

    let m = DefaultMetrics;
    for sid in ds.surfaces() {
        let solved = ds
            .solve(sid, bounds, dir, &m)
            .expect("solve must succeed for every live surface");
        assert!(
            solved.min_required_size.width().is_finite()
                && solved.min_required_size.height().is_finite()
        );

        let active_query: BTreeSet<ItemId> = ds.active_items(sid).into_iter().collect();
        let solved_panes: BTreeSet<ItemId> = solved.all_panes().map(|p| p.item).collect();
        assert!(
            solved_panes.is_subset(&active_query),
            "solved panes contained inactive item"
        );
        let mut auto_collapsed_roots: BTreeSet<RootId> = BTreeSet::new();
        for d in &solved.edge_docks {
            let expected_auto = !d.open && d.tree.is_none() && ds.is_edge_dock_open(sid, d.side);
            assert_eq!(d.auto_collapsed, expected_auto);
            if d.auto_collapsed {
                auto_collapsed_roots.insert(d.root);
            }
        }
        for missing in active_query.difference(&solved_panes) {
            let loc = ds.item_location(*missing).expect("missing active item");
            assert!(
                auto_collapsed_roots.contains(&loc.root),
                "active item {missing:?} missing from solved panes without viewport auto-collapse"
            );
        }

        for &item in &all {
            let loc = ds.item_location(item).expect("location exists");
            if loc.surface == sid {
                assert_eq!(loc.active, active_query.contains(&item));
            }
        }

        if let Some(main) = &solved.main {
            assert_tree_valid(main, bounds);
        }
        for dock in &solved.edge_docks {
            if let Some(tree) = &dock.tree {
                assert_tree_valid(tree, bounds);
            }
        }
        for fl in &solved.contained {
            assert_tree_valid(&fl.tree, fl.clip_bounds);
        }
    }
}

fuzz_target!(|input: FuzzInput| {
    let initial_count = usize::from(input.initial_items % 5) + 1;
    let initial_vec: Vec<ItemId> = (1..=initial_count as u64)
        .map(|id| ItemId::try_from(id).unwrap())
        .collect();
    let compare_items = [initial_count as u64 + 1, initial_count as u64 + 2]
        .map(|id| ItemId::try_from(id).unwrap());
    let floating_item = ItemId::try_from(initial_count as u64 + 3).unwrap();
    let mut next_id = floating_item.get() + 1;
    let mut next_edge_root = 1000u64;

    let mut policy = DockPolicy::default();
    if input.confirm_even_items {
        for raw in (2u64..=64).step_by(2) {
            policy = policy.with_item_rule(
                ItemId::try_from(raw).unwrap(),
                ItemPolicyRule {
                    close: Some(ClosePolicy::Confirm),
                    ..ItemPolicyRule::default()
                },
            );
        }
    }

    let compare = if input.initial_items & 0x80 == 0 {
        DockNode::equal_split(Axis::Horizontal, compare_items.map(DockNode::pane))
    } else {
        let shape = if input.initial_items & 0x40 == 0 {
            GridShape::Auto
        } else {
            GridShape::Fixed {
                rows: 1.try_into().unwrap(),
                columns: 2.try_into().unwrap(),
            }
        };
        DockNode::grid(shape, compare_items.map(DockNode::pane))
    }
    .unwrap()
    .named_tab("Compare");
    let central = DockNode::central_composed_tabs([initial_vec[0].into(), compare]);
    let root = if initial_vec.len() >= 2 {
        DockNode::equal_split(
            Axis::Horizontal,
            [central, DockNode::tabs(initial_vec[1..].iter().copied())],
        )
        .expect("initial split")
    } else {
        central
    };

    let float_bounds = LogicalRect::new(40.0, 40.0, 320.0, 220.0).unwrap();
    let layout = DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, root)).with_floating(
            FloatingSpec::new(
                FloatingId::const_new::<1>(),
                DockRoot::new(RootId::const_new::<2>(), DockNode::pane(floating_item)),
                float_bounds,
            ),
        ),
    ])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, policy).expect("init workspace");
    ds.config_mut().overflow_policy = if input.compress_overflow {
        PaneOverflowPolicy::Compress
    } else {
        PaneOverflowPolicy::Clip
    };

    let mut expected_items: BTreeSet<ItemId> = initial_vec
        .into_iter()
        .chain(compare_items)
        .chain([floating_item])
        .collect();
    let mut allowed_bare = BTreeSet::new();
    let mut pending_tokens: Vec<CloseToken> = Vec::new();
    let bounds = LogicalRect::new(0.0, 0.0, 1100.0, 720.0).expect("bounds");
    let dir = if input.rtl {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    };
    let m = DefaultMetrics;
    let mut now = Duration::from_secs(1);

    for (step, op) in input.ops.into_iter().take(48).enumerate() {
        now += Duration::from_millis(50);
        let items = ds.all_items();

        match op {
            FuzzOp::Pin(i, pinned) => {
                if let Some(item) = pick(&items, i)
                    && let Some(loc) = ds.item_location(item)
                    && ds.set_tab_pinned(loc.node, item.into(), pinned).is_ok()
                {
                    assert_eq!(ds.is_tab_pinned(loc.node, item.into()), pinned);
                }
            }
            FuzzOp::ZoomMember(i, kind) => {
                if let Some(item) = pick(&items, i)
                    && let Some(loc) = ds.item_location(item)
                {
                    let _ = match kind % 3 {
                        0 => ds.zoom(loc.surface, ZoomTarget::Root(loc.root)),
                        1 => ds.zoom(loc.surface, ZoomTarget::Item(item)),
                        _ => ds.zoom_tab(loc.surface, loc.node, item.into()),
                    };
                }
            }
            FuzzOp::Transaction(i, commit, undo) => {
                if let Some(item) = pick(&items, i) {
                    let mut history = LayoutHistory::with_initial(2, &ds);
                    let before = ds.to_layout();
                    let result = ds.try_transaction(|stage| {
                        stage.set_item_visibility(item, !stage.is_item_open(item))?;
                        assert!(history.record(stage));
                        if undo {
                            assert!(history.apply_undo(stage)?);
                        }
                        if commit {
                            Ok(())
                        } else {
                            Err(DockError::InvalidMove("rollback"))
                        }
                    });
                    if result.is_err() {
                        assert_eq!(before, ds.to_layout());
                        assert_eq!(history.len(), 1);
                    }
                    assert_eq!(history.current(), Some(&ds.to_layout()));
                }
            }
            FuzzOp::BeginDrag(source) => {
                if let Some((_, src)) = pick_source(&ds, &items, source, bounds, dir) {
                    let _ = ds.begin_drag(src, LogicalPoint::ZERO, None);
                }
            }
            FuzzOp::BeginResize(i) => {
                let layout = ds.solve(MAIN_SURFACE, bounds, dir, &m).unwrap();
                let arms: Vec<_> = layout
                    .all_splitters()
                    .filter(|s| s.operable)
                    .copied()
                    .collect();
                if let Some(arm) = pick(&arms, i) {
                    let _ = ds.begin_splitter_resize(
                        MAIN_SURFACE,
                        arm.id,
                        arm.hit_bounds.center(),
                        bounds,
                        dir,
                        &m,
                    );
                } else if let Some(fl) = layout.contained.first() {
                    let _ = ds.begin_floating_move(MAIN_SURFACE, fl.id, fl.title_bounds.center());
                }
            }
            FuzzOp::Pointer(x, y) => {
                let pt = LogicalPoint::new(f64::from(x % 1100), f64::from(y % 720)).unwrap();
                if ds.is_dragging() {
                    let _ =
                        ds.update_drag(&DragUpdate::local(MAIN_SURFACE, pt, bounds, dir, now), &m);
                } else if ds.active_resize_target().is_some() {
                    let before = ds.to_layout();
                    let _ = ds.update_resize(pt, &m);
                    assert_eq!(before, ds.to_layout());
                }
            }
            FuzzOp::Finish(commit) => {
                if !commit {
                    let before = ds.to_layout();
                    ds.cancel_all_gestures();
                    assert_eq!(before, ds.to_layout());
                } else if let Some(src) = ds.active_drag_source() {
                    allow_explicit_pane(&ds, src, &mut allowed_bare);
                    let _ = ds.commit_drag();
                } else {
                    let _ = ds.commit_resize();
                }
                assert!(!ds.has_active_gesture());
            }
            FuzzOp::Activate(i) if !items.is_empty() => {
                let _ = ds.activate_item(items[usize::from(i) % items.len()]);
            }
            FuzzOp::SelectTab(i, tab_idx) if !items.is_empty() => {
                if let Some(loc) = ds.item_location(items[usize::from(i) % items.len()])
                    && let Some(members) = ds.tabs_members(loc.node)
                    && !members.is_empty()
                {
                    let key = members[usize::from(tab_idx) % members.len()].key;
                    let _ = ds.select_tab(loc.node, key);
                }
            }
            FuzzOp::SetVisibility(i, visible) if !items.is_empty() => {
                let _ = ds.set_item_visibility(items[usize::from(i) % items.len()], visible);
            }
            FuzzOp::AddItem {
                target,
                zone,
                tab_index,
            } if !items.is_empty() && items.len() < 24 => {
                if let Some(loc) = ds.item_location(items[usize::from(target) % items.len()]) {
                    let id = ItemId::try_from(next_id).unwrap();
                    next_id += 1;
                    if ds
                        .add_item(id, loc.node, zone_from_u8(zone), tab_index.map(usize::from))
                        .is_ok()
                    {
                        expected_items.insert(id);
                    }
                }
            }
            FuzzOp::AddItemAtRootEdge(side) if items.len() < 24 => {
                let id = ItemId::try_from(next_id).unwrap();
                next_id += 1;
                if ds
                    .add_item_at_root_edge(id, MAIN_ROOT, side_from_u8(side))
                    .is_ok()
                {
                    expected_items.insert(id);
                }
            }
            FuzzOp::RemoveItem(i) if items.len() > 1 => {
                let id = items[usize::from(i) % items.len()];
                if ds.remove_item(id).is_ok() {
                    expected_items.remove(&id);
                }
            }
            FuzzOp::SwapNodes(a, b) if items.len() >= 2 => {
                let left = items[usize::from(a) % items.len()];
                let right = items[usize::from(b) % items.len()];
                let left_loc = ds.item_location(left).unwrap();
                let right_loc = ds.item_location(right).unwrap();
                if ds.swap_nodes(left_loc.node, right_loc.node).is_ok() {
                    if left_loc.tab_index.is_none() {
                        allowed_bare.insert(left);
                    }
                    if right_loc.tab_index.is_none() {
                        allowed_bare.insert(right);
                    }
                }
            }
            FuzzOp::DockAtRootEdge(source, side) if items.len() > 1 => {
                if let Some((_, src)) = pick_source(&ds, &items, source, bounds, dir) {
                    allow_explicit_pane(&ds, src, &mut allowed_bare);
                    let _ = ds.dock_source_at_root_edge(src, MAIN_ROOT, side_from_u8(side));
                }
            }
            FuzzOp::Zoom(i) if !items.is_empty() => {
                if let Some(loc) = ds.item_location(items[usize::from(i) % items.len()]) {
                    let _ = ds.zoom(loc.surface, ZoomTarget::Node(loc.node));
                }
            }
            FuzzOp::Unzoom(index) => {
                let zoomed: Vec<_> = ds
                    .surfaces()
                    .into_iter()
                    .filter(|&surface| ds.zoomed(surface).is_some())
                    .collect();
                if let Some(surface) = pick(&zoomed, index) {
                    ds.unzoom(surface).unwrap();
                }
            }
            FuzzOp::SetEdgeDock {
                side,
                auto_collapse,
                size,
            } if items.len() < 24 => {
                let side = side_from_u8(side);
                let mut old_items = Vec::new();
                if let Some(surf) = ds
                    .to_layout()
                    .surfaces
                    .iter()
                    .find(|s| s.id == MAIN_SURFACE)
                    && let Some(dock) = surf.edge_docks.iter().find(|d| d.side == side)
                {
                    collect_decl_items(&dock.root.node, &mut old_items);
                }
                let new_item = ItemId::try_from(next_id).unwrap();
                next_id += 1;
                let rid = RootId::try_from(next_edge_root).unwrap();
                next_edge_root += 1;
                let extent = f64::from(size % 320) + 80.0;
                let spec =
                    EdgeDockSpec::new(side, DockRoot::new(rid, DockNode::tabs([new_item])), extent)
                        .with_auto_collapse_below_main_min(auto_collapse);
                if ds.set_edge_dock(MAIN_SURFACE, spec).is_ok() {
                    for old in old_items {
                        expected_items.remove(&old);
                    }
                    expected_items.insert(new_item);
                }
            }
            FuzzOp::RebaseFloats(width, height, proportional) => {
                let work = LogicalRect::new(
                    24.0,
                    32.0,
                    f64::from(width.max(1)),
                    f64::from(height.max(1)),
                )
                .unwrap();
                let mode = if proportional {
                    FloatingRebaseMode::Proportional
                } else {
                    FloatingRebaseMode::PreserveOriginOffset
                };
                let ids = ds.contained_floatings(MAIN_SURFACE);
                ds.rebase_floating_bounds(MAIN_SURFACE, bounds, work, mode)
                    .expect("valid surface and finite work rects must rebase");
                assert_eq!(ds.contained_floatings(MAIN_SURFACE), ids);
                assert_eq!(
                    ds.rebase_floating_bounds(MAIN_SURFACE, work, work, mode),
                    Ok(0)
                );
            }
            FuzzOp::ToggleEdgeDockMode(side) => {
                let side = side_from_u8(side);
                let previous = ds.edge_dock_mode(MAIN_SURFACE, side);
                let allowed = ds.can_change_edge_dock_mode(MAIN_SURFACE, side);
                match ds.toggle_edge_dock_mode(MAIN_SURFACE, side) {
                    Ok(mode) => {
                        assert!(allowed, "toggle succeeded when mode change was disallowed");
                        assert_ne!(previous, Some(mode));
                        assert_eq!(ds.edge_dock_mode(MAIN_SURFACE, side), Some(mode));
                        assert_eq!(ds.set_edge_dock_mode(MAIN_SURFACE, side, mode), Ok(false));
                    }
                    Err(DockError::PolicyRejected(_)) => {
                        assert!(!allowed && previous.is_some());
                        assert_eq!(ds.edge_dock_mode(MAIN_SURFACE, side), previous);
                    }
                    Err(DockError::InvalidLayout(_)) => {
                        assert!(!allowed && previous.is_none());
                        assert_eq!(ds.edge_dock_mode(MAIN_SURFACE, side), None);
                    }
                    Err(other) => panic!("unexpected toggle_edge_dock_mode error: {other:?}"),
                }
            }
            FuzzOp::ToggleEdgeDock(side) => {
                let _ = ds.toggle_edge_dock(MAIN_SURFACE, side_from_u8(side));
            }
            FuzzOp::SetEdgeDockSize(side, size) => {
                let _ = ds.set_edge_dock_size(
                    MAIN_SURFACE,
                    side_from_u8(side),
                    f64::from(size % 400) + 40.0,
                );
            }
            FuzzOp::ResizeSplitter {
                idx,
                dx,
                dy,
                commit,
            } => {
                if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                    let splitters: Vec<_> = solved.all_splitters().filter(|s| s.operable).collect();
                    if !splitters.is_empty() {
                        let before = ds.to_layout();
                        let sp = splitters[usize::from(idx) % splitters.len()];
                        let start = sp.hit_bounds.center();
                        if ds
                            .begin_splitter_resize(MAIN_SURFACE, sp.id, start, bounds, dir, &m)
                            .is_ok()
                        {
                            if let Ok(pt) = LogicalPoint::new(
                                start.x() + f64::from(dx % 400),
                                start.y() + f64::from(dy % 400),
                            ) {
                                let _ = ds.update_resize(pt, &m);
                            }
                            assert_eq!(
                                ds.to_layout(),
                                before,
                                "resize preview leaked into committed layout"
                            );
                            if commit {
                                let _ = ds.commit_resize();
                            } else {
                                assert!(ds.cancel_resize());
                                assert_eq!(ds.to_layout(), before);
                            }
                        }
                    }
                }
            }
            FuzzOp::ResizeJunction {
                idx,
                dx,
                dy,
                commit,
            } => {
                if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                    let junctions: Vec<_> = solved.all_junctions().filter(|j| j.operable).collect();
                    if !junctions.is_empty() {
                        let before = ds.to_layout();
                        let j = junctions[usize::from(idx) % junctions.len()];
                        let start = j.hit_bounds.center();
                        if ds
                            .begin_junction_resize(
                                MAIN_SURFACE,
                                j.id.clone(),
                                start,
                                bounds,
                                dir,
                                &m,
                            )
                            .is_ok()
                        {
                            if let Ok(pt) = LogicalPoint::new(
                                start.x() + f64::from(dx % 400),
                                start.y() + f64::from(dy % 400),
                            ) {
                                let _ = ds.update_resize(pt, &m);
                            }
                            assert_eq!(
                                ds.to_layout(),
                                before,
                                "resize preview leaked into committed layout"
                            );
                            if commit {
                                let _ = ds.commit_resize();
                            } else {
                                assert!(ds.cancel_resize());
                                assert_eq!(ds.to_layout(), before);
                            }
                        }
                    }
                }
            }
            FuzzOp::ResizeEdgeDock {
                side,
                delta,
                commit,
            } => {
                let side = side_from_u8(side);
                if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m)
                    && let Some(dock) = solved.edge_docks.iter().find(|d| d.side == side)
                    && let Some(handle) = dock.resize_handle
                {
                    let before = ds.to_layout();
                    let start = handle.center();
                    if ds
                        .begin_edge_dock_resize(MAIN_SURFACE, side, start, bounds, dir, &m)
                        .is_ok()
                    {
                        if let Ok(pt) = LogicalPoint::new(
                            start.x() + f64::from(delta % 300),
                            start.y() + f64::from(delta % 300),
                        ) {
                            let _ = ds.update_resize(pt, &m);
                        }
                        if commit {
                            let _ = ds.commit_resize();
                        } else {
                            assert!(ds.cancel_resize());
                            assert_eq!(ds.to_layout(), before);
                        }
                    }
                }
            }
            FuzzOp::AdjustSplitter { idx, mode, delta } => {
                if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                    let splitters: Vec<_> = solved.all_splitters().filter(|s| s.operable).collect();
                    if !splitters.is_empty() {
                        let sp = splitters[usize::from(idx) % splitters.len()];
                        let adj = match mode % 4 {
                            0 => SplitterAdjustment::Delta(f64::from(delta % 240)),
                            1 => SplitterAdjustment::Equalize { all: false },
                            2 => SplitterAdjustment::Equalize { all: true },
                            _ => SplitterAdjustment::Preferred,
                        };
                        let _ = ds.adjust_splitter(MAIN_SURFACE, sp.id, adj, bounds, dir, &m);
                    }
                }
            }
            FuzzOp::InteractiveDrag {
                source,
                tx,
                ty,
                shift,
                alt,
                use_tab_slot,
                use_desktop,
                over_foreign,
                over_own_chrome,
                samples,
                commit,
            } if items.len() > 1 => {
                if let Some((_, src)) = pick_source(&ds, &items, source, bounds, dir)
                    && ds
                        .begin_drag(src, LogicalPoint::ZERO, Some((320.0, 220.0)))
                        .is_ok()
                {
                    let lx = f64::from(tx % 1400) - 100.0;
                    let ly = f64::from(ty % 900) - 80.0;
                    let local_pt = LogicalPoint::new(lx, ly).ok();
                    let tab_slot = if use_tab_slot {
                        ds.solve(MAIN_SURFACE, bounds, dir, &m).ok().and_then(|s| {
                            let t = s.all_tabs().next()?;
                            let inactive = t
                                .members
                                .iter()
                                .find(|mem| mem.visible && Some(mem.key) != t.selected)
                                .map(|mem| mem.key);
                            Some(TabDropSlot {
                                surface: MAIN_SURFACE,
                                tabs_node: t.node,
                                index: t.members.len(),
                                hovered_tab: inactive,
                            })
                        })
                    } else {
                        None
                    };
                    // Drains from earlier structural commands must not be interpreted as preview effects.
                    ds.drain_effects();
                    let mut preview = PreviewOracle::default();
                    let mut update = DragUpdate {
                        surface: Some(MAIN_SURFACE),
                        local_pos: local_pt,
                        surface_bounds: Some(bounds),
                        direction: dir,
                        tab_slot,
                        modifiers: DragModifiers {
                            suppress_docking: shift,
                            preserve_group_as_layout_tab: alt,
                        },
                        now,
                        over_own_chrome: false,
                        desktop: None,
                    };
                    let surfaces = ds.surfaces();
                    // Guarantee tear-off, mixed-DPI boundary traversal and sampling drop-out coverage
                    // on desktop gestures, then let the arbitrary tail explore their interleavings.
                    let mut observations = Vec::new();
                    if use_desktop {
                        // Cover NativeTearOff -> desktop-only OwnChrome (without top-level short-circuit,
                        // hiding visible provisional once) -> repeated desktop-only OwnChrome
                        // -> top-level OwnChrome -> mixed-DPI traversal -> local fallback drop-out.
                        observations.extend([
                            (-1800.0, -580.0, false, false, false, true, false),
                            (-1800.0, -580.0, false, true, false, true, true),
                            (-1800.0, -580.0, false, true, false, true, true),
                            (-1800.0, -580.0, false, false, true, true, true),
                            (-1550.0, -150.0, false, false, false, true, false),
                            (lx, ly, false, false, false, false, false),
                        ]);
                    }
                    observations.push((
                        lx,
                        ly,
                        over_foreign,
                        use_desktop && over_own_chrome,
                        !use_desktop && over_own_chrome,
                        use_desktop,
                        false,
                    ));
                    observations.extend(samples.into_iter().take(12).map(|(x, y, flags)| {
                        (
                            f64::from(x) % 3500.0,
                            f64::from(y) % 1800.0,
                            (flags & 1) != 0,
                            (flags & 2) != 0,
                            (flags & 4) != 0,
                            (flags & 8) != 0,
                            false,
                        )
                    }));
                    for (x, y, foreign, desktop_own, top_own, use_desktop, require_ok) in
                        observations
                    {
                        update.now += Duration::from_millis(16);
                        update.desktop = use_desktop.then(|| {
                            desktop_input(
                                &surfaces,
                                PhysicalPoint::new(x, y).unwrap(),
                                foreign,
                                desktop_own,
                            )
                        });
                        if let Some(desktop) = &update.desktop {
                            update.surface = desktop.hovered_surface;
                            update.local_pos = desktop.hovered_local_pos;
                            update.surface_bounds = desktop
                                .hovered_surface
                                .and_then(|id| desktop.viewport(id).map(|v| v.logical_bounds));
                        } else {
                            update.surface = Some(MAIN_SURFACE);
                            update.local_pos = LogicalPoint::new(x, y).ok();
                            update.surface_bounds = Some(bounds);
                        }
                        update.over_own_chrome = if use_desktop {
                            top_own
                        } else {
                            foreign || top_own
                        };
                        let expect_own_chrome =
                            update.over_own_chrome || (use_desktop && desktop_own);
                        let status = ds.update_drag(&update, &m);
                        let effects = ds.drain_effects();
                        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
                        if require_ok {
                            let status =
                                status.expect("valid desktop OwnChrome sample must succeed");
                            assert_eq!(status.hover_state, DragHoverState::OwnChrome);
                            assert!(status.target.is_none());
                            assert!(status.next_timer.is_none());
                            preview.observe(&ds, effects);
                            assert!(!preview.visible);
                        } else if let Ok(status) = status {
                            assert_eq!(
                                status.target.is_some(),
                                status.hover_state == DragHoverState::Target
                            );
                            if expect_own_chrome {
                                assert_eq!(status.hover_state, DragHoverState::OwnChrome);
                                assert!(status.target.is_none());
                                assert!(status.next_timer.is_none());
                            }
                            preview.observe(&ds, effects);
                            let native =
                                matches!(status.target, Some(DragTarget::NativeTearOff { .. }));
                            assert_eq!(preview.visible, native);
                            if !use_desktop || expect_own_chrome {
                                assert!(
                                    !preview.visible,
                                    "desktop preview leaked into local fallback or own chrome"
                                );
                            }
                        } else {
                            preview.observe(&ds, effects);
                            assert!(!preview.visible, "error path must hide provisional preview");
                        }
                        assert_eq!(
                            ds.all_items().into_iter().collect::<BTreeSet<_>>(),
                            expected_items
                        );
                    }
                    let _ = ds.poll_timers(update.now.saturating_add(Duration::from_secs(1)));
                    if commit {
                        allow_explicit_pane(&ds, src, &mut allowed_bare);
                        let _ = ds.commit_drag();
                    } else {
                        assert!(ds.cancel_drag());
                    }
                    let effects = ds.drain_effects();
                    preview.observe(&ds, effects);
                    preview.finish(&ds);
                }
            }
            FuzzOp::ExternalDrag {
                tx,
                ty,
                use_tab_slot,
                commit,
            } => {
                let pt = LogicalPoint::new(f64::from(tx % 1100), f64::from(ty % 720)).expect("pt");
                let tab_slot = if use_tab_slot {
                    ds.solve(MAIN_SURFACE, bounds, dir, &m).ok().and_then(|s| {
                        let t = s.all_tabs().next()?;
                        let inactive = t
                            .members
                            .iter()
                            .find(|mem| mem.visible && Some(mem.key) != t.selected)
                            .map(|mem| mem.key);
                        Some(TabDropSlot {
                            surface: MAIN_SURFACE,
                            tabs_node: t.node,
                            index: 0,
                            hovered_tab: inactive,
                        })
                    })
                } else {
                    None
                };
                let mut update = DragUpdate::local(MAIN_SURFACE, pt, bounds, dir, now);
                update.tab_slot = tab_slot;
                let preview = ds.update_external_drag_sample(&update, &m).unwrap();
                assert_eq!(
                    preview.target,
                    ds.resolve_external_drop(&update, &m).unwrap().target
                );
                if commit {
                    let _ = ds.poll_timers(now + Duration::from_secs(1));
                }
                let released = ds.clear_external_drag();
                if !commit {
                    assert_eq!(released, preview.target);
                }
                if let Some(target) = released {
                    assert_eq!(target.surface, MAIN_SURFACE);
                    if let Some(node) = target.node {
                        assert_eq!(ds.node_location(node).unwrap().0, target.surface);
                        if let Some(index) = target.tab_index {
                            assert!(index <= ds.tabs_members(node).unwrap().len());
                        }
                    } else {
                        assert_eq!(ds.main_root(target.surface), target.root);
                    }
                }
                assert!(!ds.has_external_drag());
            }
            FuzzOp::FloatSource(source) if items.len() > 1 => {
                if let Some((MAIN_SURFACE, src)) = pick_source(&ds, &items, source, bounds, dir) {
                    allow_explicit_pane(&ds, src, &mut allowed_bare);
                    let _ = ds.float_source(src, MAIN_SURFACE, float_bounds, None);
                }
            }
            FuzzOp::MoveOrResizeFloat {
                idx,
                resize,
                edge,
                dx,
                dy,
                commit,
            } => {
                if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m)
                    && !solved.contained.is_empty()
                {
                    let fl = &solved.contained[usize::from(idx) % solved.contained.len()];
                    let _ = ds.bring_floating_to_front(MAIN_SURFACE, fl.id);
                    let before = ds.to_layout();
                    let start = fl.title_bounds.center();
                    let started = if resize {
                        let re = ResizeEdge::ALL[usize::from(edge) % ResizeEdge::ALL.len()];
                        ds.begin_floating_resize(MAIN_SURFACE, fl.id, re, start)
                            .is_ok()
                    } else {
                        ds.begin_floating_move(MAIN_SURFACE, fl.id, start).is_ok()
                    };
                    if started {
                        if let Ok(pt) = LogicalPoint::new(
                            start.x() + f64::from(dx % 300),
                            start.y() + f64::from(dy % 300),
                        ) {
                            let _ = ds.update_resize(pt, &m);
                        }
                        if commit {
                            let _ = ds.commit_resize();
                        } else {
                            assert!(ds.cancel_resize());
                            assert_eq!(ds.to_layout(), before);
                        }
                    }
                }
            }
            FuzzOp::PopOut(source) if items.len() > 1 => {
                if let Some((MAIN_SURFACE, src)) = pick_source(&ds, &items, source, bounds, dir)
                    && ds.surfaces().len() < 4
                {
                    allow_explicit_pane(&ds, src, &mut allowed_bare);
                    let _ = ds.pop_out(
                        src,
                        Some(PhysicalRect::new(100.0, 100.0, 480.0, 320.0).expect("pr")),
                        None,
                    );
                }
            }
            FuzzOp::DockBack {
                pop_idx,
                target_idx,
                zone,
            } => {
                let popouts: Vec<SurfaceId> = ds
                    .surfaces()
                    .into_iter()
                    .filter(|&s| s != MAIN_SURFACE)
                    .collect();
                if !popouts.is_empty() {
                    let pop = popouts[usize::from(pop_idx) % popouts.len()];
                    if let Some(target_item) = items
                        .iter()
                        .copied()
                        .filter(|&id| {
                            ds.item_location(id)
                                .is_some_and(|l| l.surface == MAIN_SURFACE)
                        })
                        .nth(usize::from(target_idx) % items.len().max(1))
                        && let Some(loc) = ds.item_location(target_item)
                    {
                        let _ = ds.dock_back(pop, loc.node, zone_from_u8(zone));
                    }
                }
            }
            FuzzOp::DockBackToPrimary(index) => {
                let popouts: Vec<_> = ds
                    .surfaces()
                    .into_iter()
                    .filter(|&surface| ds.surface_kind(surface) == Some(SurfaceKind::PopOut))
                    .collect();
                if let Some(surface) = pick(&popouts, index) {
                    let _ = ds.dock_back_to_primary(surface);
                }
            }
            FuzzOp::DockFloatingBack(index) => {
                if let Some(id) = pick(&ds.contained_floatings(MAIN_SURFACE), index) {
                    let _ = ds.dock_floating_back(MAIN_SURFACE, id, None);
                }
            }
            FuzzOp::SplitTab(source, zone) => {
                if let Some((_, DragSource::Tab { tabs, key })) =
                    pick_source(&ds, &items, source, bounds, dir)
                {
                    let _ = ds.split_tab(tabs, key, zone_from_u8(zone % 4 + 1));
                }
            }
            FuzzOp::RequestClose { scope_kind, pick } if items.len() > 1 => {
                let target_item = items[usize::from(pick) % items.len()];
                if let Some(loc) = ds.item_location(target_item) {
                    let scope = match scope_kind % 4 {
                        1 => CloseScope::Node(loc.node),
                        2 if loc.root != MAIN_ROOT => CloseScope::Root(loc.root),
                        3 if loc.surface != MAIN_SURFACE => CloseScope::Surface(loc.surface),
                        _ => CloseScope::Item(target_item),
                    };
                    if let Ok(outcome) = ds.request_close(scope) {
                        match outcome {
                            CloseOutcome::Closed { items: closed } => {
                                for id in closed {
                                    expected_items.remove(&id);
                                }
                            }
                            CloseOutcome::Pending(plan) => {
                                for item in plan.pending_items {
                                    pending_tokens.push(item.token);
                                }
                            }
                            CloseOutcome::Vetoed => {}
                        }
                    }
                }
            }
            FuzzOp::ResolvePendingClose { idx, approve } if !pending_tokens.is_empty() => {
                let token = pending_tokens.remove(usize::from(idx) % pending_tokens.len());
                let dec = if approve {
                    CloseDecision::Approve
                } else {
                    CloseDecision::Veto
                };
                if let CloseResolution::Completed { closed_items, .. } =
                    ds.resolve_close(token, dec)
                {
                    for id in closed_items {
                        expected_items.remove(&id);
                    }
                }
            }
            FuzzOp::DocumentRoundTrip => {
                let mut keys = ItemKeyMap::new();
                for &id in &expected_items {
                    keys.bind(id, ExternalKey::new(format!("k{}", id.get())))
                        .expect("bind");
                }
                let doc = ds.save_document(&keys, Some(1)).expect("save_document");
                let json = serde_json::to_string(&doc).expect("serialize");
                let parsed: DockDocument = serde_json::from_str(&json).expect("deserialize");
                ds.load_document(parsed, &mut keys, |_| true)
                    .expect("round-trip load_document");
                assert_eq!(
                    ds.all_items().into_iter().collect::<BTreeSet<_>>(),
                    expected_items
                );
                pending_tokens.clear();
            }
            FuzzOp::SolveWithMotion {
                ts_ms,
                width,
                height,
                use_spring,
            } => {
                let w = f64::from(width % 1600) + 120.0;
                let h = f64::from(height % 1000) + 120.0;
                let frame_bounds = LogicalRect::new(0.0, 0.0, w, h).expect("fb");
                let mut settings = MotionSettings::default();
                if use_spring {
                    settings.layout = Transition::CriticalSpring {
                        response: Duration::from_millis(180),
                    };
                }
                let solved = ds
                    .solve_frame_animated(
                        MAIN_SURFACE,
                        frame_bounds,
                        dir,
                        &m,
                        Some(MotionFrame {
                            now: Duration::from_millis(u64::from(ts_ms)),
                            settings,
                            preference: MotionPreference::Full,
                        }),
                    )
                    .expect("solve_frame_animated");
                for pane in solved.all_panes() {
                    assert!(
                        pane.layout_bounds.x().is_finite() && pane.layout_bounds.y().is_finite()
                    );
                    assert!(
                        pane.layout_bounds.width() >= 0.0 && pane.layout_bounds.height() >= 0.0
                    );
                }
            }
            _ => {}
        }

        // Verify ALL workspace invariants & reference oracle after EVERY SINGLE step!
        assert_interactive_chrome(&ds, &mut allowed_bare, step);
        assert_workspace_invariants(&ds, &expected_items, bounds, dir);
        // A settled solve, including overlays, is identical to a static solve. Use a clone
        // so checking this invariant does not discard the state machine's running trajectories.
        let mut settled = ds.clone();
        let settings = MotionSettings::default();
        for surface in settled.surfaces() {
            let expected = settled.solve(surface, bounds, dir, &m).unwrap();
            let actual = settled
                .solve_frame_animated(
                    surface,
                    bounds,
                    dir,
                    &m,
                    Some(MotionFrame {
                        now: Duration::MAX,
                        settings,
                        preference: MotionPreference::Full,
                    }),
                )
                .unwrap();
            assert_eq!(
                actual, expected,
                "settled motion diverged from static layout"
            );
        }
    }
});
