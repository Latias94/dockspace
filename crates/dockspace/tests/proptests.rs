//! High-intensity property-based invariant & stateful command-machine tests for `dockspace` v0.3.0.
//!
//! Covers:
//! 1. Deep random composable layouts (nested layout tabs, weighted splits, Fixed & Auto grids,
//!    edge docks with auto-collapse, contained floats, `PaneSizing`, `Clip`/`Compress`, LTR/RTL)
//!    checked against an independent active-item oracle and exact `to_layout()` round-trip.
//! 2. Full stateful command-sequence machine with an independent reference model tracking exact
//!    live item membership across drags, resizes, junctions, floats, pop-outs, edge docks,
//!    deferred close plans/tokens, `swap_nodes`, `dock_source_at_root_edge`, and persistence.
//! 3. Exact weight and geometry restoration on `cancel_resize` for splitters, junctions, and edge docks.
//! 4. Analytic motion timeline stability under non-monotonic/jumping timestamps and retargets.
//! 5. Adversarial/malformed `DockDocument` JSON resilience and atomic error rollback.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum ShapeOp {
    Pane,
    Tabs {
        direct_count: usize,
        nested_layout: Option<Box<ShapeOp>>,
    },
    Split {
        axis: Axis,
        children: Vec<(ShapeOp, f64)>,
    },
    Grid {
        auto: bool,
        rows: usize,
        cols: usize,
        children: Vec<ShapeOp>,
    },
}

fn arb_shape(depth: u32) -> impl Strategy<Value = ShapeOp> {
    if depth == 0 {
        prop_oneof![
            2 => Just(ShapeOp::Pane),
            3 => (1usize..=4).prop_map(|direct_count| ShapeOp::Tabs {
                direct_count,
                nested_layout: None,
            }),
        ]
        .boxed()
    } else {
        prop_oneof![
            2 => Just(ShapeOp::Pane),
            3 => (
                1usize..=3,
                prop::option::weighted(0.3, arb_shape(depth - 1).prop_map(Box::new)),
            ).prop_map(|(direct_count, nested_layout)| ShapeOp::Tabs {
                direct_count,
                nested_layout,
            }),
            3 => (
                prop_oneof![Just(Axis::Horizontal), Just(Axis::Vertical)],
                prop::collection::vec((arb_shape(depth - 1), 0.1f64..10.0), 2..=4),
            ).prop_map(|(axis, children)| ShapeOp::Split { axis, children }),
            2 => (
                any::<bool>(),
                2usize..=3,
                2usize..=3,
                prop::collection::vec(arb_shape(depth - 1), 2..=4),
            ).prop_map(|(auto, rows, cols, children)| ShapeOp::Grid {
                auto,
                rows,
                cols,
                children,
            }),
        ]
        .boxed()
    }
}

fn materialize(shape: &ShapeOp, next_id: &mut u64) -> DockNode {
    let alloc = |n: &mut u64| {
        let id = ItemId::try_from(*n).unwrap();
        *n += 1;
        id
    };
    match shape {
        ShapeOp::Pane => DockNode::pane(alloc(next_id)),
        ShapeOp::Tabs {
            direct_count,
            nested_layout,
        } => {
            let mut entries: Vec<TabDecl> = (0..*direct_count)
                .map(|_| TabDecl::Item(alloc(next_id)))
                .collect();
            if let Some(sub) = nested_layout {
                let sub_node = materialize(sub, next_id);
                entries.push(sub_node.named_tab("Nested"));
            }
            DockNode::composed_tabs(entries)
        }
        ShapeOp::Split { axis, children } => {
            let nodes: Vec<(DockNode, f64)> = children
                .iter()
                .map(|(c, w)| (materialize(c, next_id), *w))
                .collect();
            DockNode::split(*axis, nodes).expect("valid weighted split")
        }
        ShapeOp::Grid {
            auto,
            rows,
            cols,
            children,
        } => {
            let nodes: Vec<DockNode> = children.iter().map(|c| materialize(c, next_id)).collect();
            let shape = if *auto {
                GridShape::Auto
            } else {
                let eff_cols = (*cols).max(1);
                let eff_rows = (*rows).max(nodes.len().div_ceil(eff_cols));
                GridShape::Fixed {
                    rows: NonZeroUsize::new(eff_rows).expect("rows"),
                    columns: NonZeroUsize::new(eff_cols).expect("cols"),
                }
            };
            DockNode::grid(shape, nodes).expect("valid grid")
        }
    }
}

fn collect_items_with_chrome(node: &DockNode, inside_chrome: bool, out: &mut BTreeSet<ItemId>) {
    match node {
        DockNode::Pane(id) => {
            if inside_chrome {
                out.insert(*id);
            }
        }
        DockNode::Tabs { tabs, .. } => {
            for entry in tabs {
                match entry {
                    TabDecl::Item(id) => {
                        out.insert(*id);
                    }
                    TabDecl::Layout { node, .. } => {
                        collect_items_with_chrome(node, true, out);
                    }
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                collect_items_with_chrome(child, inside_chrome, out);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                collect_items_with_chrome(child, inside_chrome, out);
            }
        }
    }
}

fn items_with_interactive_chrome(layout: &DockLayout) -> BTreeSet<ItemId> {
    let mut out = BTreeSet::new();
    for surface in &layout.surfaces {
        if let Some(main) = &surface.main {
            collect_items_with_chrome(&main.node, false, &mut out);
        }
        for dock in &surface.edge_docks {
            collect_items_with_chrome(&dock.root.node, false, &mut out);
        }
        for fl in &surface.floating {
            collect_items_with_chrome(&fl.root.node, true, &mut out);
        }
    }
    out
}

/// Independent oracle: derives expected active items directly from a declarative [`DockNode`]
/// when all items are visible and initial selection is index 0.
fn expected_active_items_decl(node: &DockNode, out: &mut BTreeSet<ItemId>) {
    match node {
        DockNode::Pane(id) => {
            out.insert(*id);
        }
        DockNode::Tabs { tabs, selected, .. } => {
            if let Some(tab) = tabs.get(*selected).or_else(|| tabs.first()) {
                match tab {
                    TabDecl::Item(id) => {
                        out.insert(*id);
                    }
                    TabDecl::Layout { node: sub, .. } => expected_active_items_decl(sub, out),
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                expected_active_items_decl(child, out);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                expected_active_items_decl(child, out);
            }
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

struct PropMetrics {
    sizings: BTreeMap<ItemId, PaneSizing>,
}

impl LayoutMetrics for PropMetrics {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.sizings.get(&item).copied().unwrap_or_default()
    }
}

fn assert_tree_non_overlapping(tree: &SolvedTree, clip: LogicalRect) {
    let eps = 1e-3;
    for pane in &tree.panes {
        assert!(pane.layout_bounds.x().is_finite() && pane.layout_bounds.y().is_finite());
        assert!(pane.layout_bounds.width() >= 0.0 && pane.layout_bounds.height() >= 0.0);
        assert!(pane.clip_bounds.x() >= clip.x() - eps);
        assert!(pane.clip_bounds.y() >= clip.y() - eps);
        assert!(pane.clip_bounds.max().x() <= clip.max().x() + eps);
        assert!(pane.clip_bounds.max().y() <= clip.max().y() + eps);
    }
    for i in 0..tree.panes.len() {
        for j in (i + 1)..tree.panes.len() {
            if let Some(inter) = tree.panes[i]
                .clip_bounds
                .intersect(tree.panes[j].clip_bounds)
            {
                assert!(
                    inter.width() <= 1e-2 || inter.height() <= 1e-2,
                    "overlapping panes {:?} and {:?}: {:?}",
                    tree.panes[i].clip_bounds,
                    tree.panes[j].clip_bounds,
                    inter
                );
            }
        }
    }
}

fn assert_full_workspace_invariants(
    ds: &Dockspace,
    bounds: LogicalRect,
    dir: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    expected_items: Option<&BTreeSet<ItemId>>,
) {
    // 1. Primary surface MUST exist and export at index 0 as `SurfaceKind::Main`.
    let exported = ds.to_layout();
    assert!(!exported.surfaces.is_empty(), "workspace lost all surfaces");
    assert_eq!(
        ds.surface_kind(exported.surfaces[0].id),
        Some(SurfaceKind::Main),
        "primary surface must always be first and SurfaceKind::Main"
    );
    assert_eq!(
        exported
            .surfaces
            .iter()
            .filter(|s| ds.surface_kind(s.id) == Some(SurfaceKind::Main))
            .count(),
        1,
        "workspace must have exactly one Main surface"
    );

    // 2. All items across workspace are unique and match reference oracle when supplied.
    let all = ds.all_items();
    let set: BTreeSet<ItemId> = all.iter().copied().collect();
    assert_eq!(all.len(), set.len(), "duplicate items in workspace");
    if let Some(expected) = expected_items {
        assert_eq!(
            &set, expected,
            "workspace items diverged from independent reference oracle"
        );
    }

    // 3. Every surface solves cleanly, agrees on active items, and preserves non-overlapping geometry.
    for sid in ds.surfaces() {
        let solved = ds
            .solve(sid, bounds, dir, metrics)
            .expect("solve must succeed for every live surface");
        assert!(
            solved.min_required_size.width().is_finite()
                && solved.min_required_size.height().is_finite()
        );

        let active_query: BTreeSet<ItemId> = ds.active_items(sid).into_iter().collect();
        let solved_panes: BTreeSet<ItemId> = solved.all_panes().map(|p| p.item).collect();
        assert!(
            solved_panes.is_subset(&active_query),
            "solved panes ({solved_panes:?}) contained item not in active_items({sid:?}) ({active_query:?})"
        );
        // Any logically active item omitted from solved panes MUST come from an edge dock
        // that was temporarily auto-collapsed for narrow viewport bounds.
        let mut auto_collapsed_roots: BTreeSet<RootId> = BTreeSet::new();
        for d in &solved.edge_docks {
            let expected_auto = !d.open && d.tree.is_none() && ds.is_edge_dock_open(sid, d.side);
            assert_eq!(
                d.auto_collapsed, expected_auto,
                "SolvedEdgeDock::auto_collapsed must match narrow-viewport auto-collapse state"
            );
            if d.auto_collapsed {
                auto_collapsed_roots.insert(d.root);
            }
        }
        for missing in active_query.difference(&solved_panes) {
            let loc = ds
                .item_location(*missing)
                .expect("missing active item exists");
            assert!(
                auto_collapsed_roots.contains(&loc.root),
                "active item {missing:?} (root {:?}) omitted from solved panes without viewport auto-collapse",
                loc.root
            );
        }
        if auto_collapsed_roots.is_empty() {
            assert_eq!(
                active_query, solved_panes,
                "active_items({sid:?}) disagreed with solved panes"
            );
        }
        for &item in &all {
            let loc = ds.item_location(item).expect("location exists");
            if loc.surface == sid {
                assert_eq!(
                    loc.active,
                    active_query.contains(&item),
                    "item_location({item:?}).active disagreed with active_items({sid:?})"
                );
            }
        }

        if let Some(main) = &solved.main {
            assert_tree_non_overlapping(main, bounds);
        }
        for dock in &solved.edge_docks {
            if let Some(tree) = &dock.tree {
                assert_tree_non_overlapping(tree, bounds);
            }
        }
        for fl in &solved.contained {
            assert_tree_non_overlapping(&fl.tree, fl.clip_bounds);
        }
    }
}

#[derive(Clone, Debug)]
enum MachineOp {
    Activate(usize),
    SelectTab(usize, usize),
    SetVisibility(usize, bool),
    AddItem {
        target: usize,
        zone_idx: u8,
        use_tab_idx: bool,
    },
    AddItemAtRootEdge(u8),
    RemoveItem(usize),
    SwapNodes(usize, usize),
    DockSourceAtRootEdge(usize, u8),
    Zoom(usize),
    Unzoom,
    ToggleEdgeDock(u8),
    SetEdgeDock(u8, bool),
    SplitterResizeCommit {
        splitter_idx: usize,
        dx: f64,
        dy: f64,
    },
    JunctionResizeCommit {
        junction_idx: usize,
        dx: f64,
        dy: f64,
    },
    EdgeDockResizeCommit {
        side_idx: u8,
        delta: f64,
    },
    AdjustSplitter {
        splitter_idx: usize,
        mode: u8,
        delta: f64,
    },
    InteractiveDrag {
        item_idx: usize,
        tx: f64,
        ty: f64,
        shift: bool,
        alt: bool,
        use_tab_slot: bool,
        commit: bool,
    },
    FloatSource(usize),
    MoveOrResizeFloat {
        float_idx: usize,
        resize: bool,
        edge_idx: u8,
        dx: f64,
        dy: f64,
    },
    PopOut(usize),
    DockBack {
        target_idx: usize,
        zone_idx: u8,
    },
    RequestClose {
        scope_kind: u8,
        pick: usize,
    },
    ResolveToken {
        token_idx: usize,
        approve: bool,
    },
    #[cfg(feature = "serde")]
    SaveAndReload {
        policy_idx: u8,
        drop_one_known: bool,
    },
    SplitAnyTab {
        tabs_idx: usize,
        member_idx: usize,
        zone_idx: u8,
    },
    DragAnyTab {
        tabs_idx: usize,
        member_idx: usize,
        tx: f64,
        ty: f64,
        shift: bool,
        alt: bool,
    },
    FloatOrPopOutAnyTab {
        tabs_idx: usize,
        member_idx: usize,
        pop_out: bool,
    },
    DockFloatingBack {
        float_idx: usize,
    },
    FailedOpAtomicity,
}

fn arb_machine_op() -> impl Strategy<Value = MachineOp> {
    prop_oneof![
        3 => (0usize..32).prop_map(MachineOp::Activate),
        2 => (0usize..32, 0usize..8).prop_map(|(a, b)| MachineOp::SelectTab(a, b)),
        3 => (0usize..32, any::<bool>()).prop_map(|(i, v)| MachineOp::SetVisibility(i, v)),
        3 => (0usize..32, 0u8..5, any::<bool>()).prop_map(|(target, zone_idx, use_tab_idx)| {
            MachineOp::AddItem {
                target,
                zone_idx,
                use_tab_idx,
            }
        }),
        2 => (0u8..4).prop_map(MachineOp::AddItemAtRootEdge),
        2 => (0usize..32).prop_map(MachineOp::RemoveItem),
        3 => (0usize..32, 0usize..32).prop_map(|(a, b)| MachineOp::SwapNodes(a, b)),
        2 => (0usize..32, 0u8..4).prop_map(|(i, s)| MachineOp::DockSourceAtRootEdge(i, s)),
        2 => (0usize..32).prop_map(MachineOp::Zoom),
        2 => Just(MachineOp::Unzoom),
        2 => (0u8..4).prop_map(MachineOp::ToggleEdgeDock),
        2 => (0u8..4, any::<bool>()).prop_map(|(s, auto)| MachineOp::SetEdgeDock(s, auto)),
        3 => (0usize..16, -240.0f64..240.0, -240.0f64..240.0).prop_map(|(splitter_idx, dx, dy)| {
            MachineOp::SplitterResizeCommit { splitter_idx, dx, dy }
        }),
        2 => (0usize..8, -160.0f64..160.0, -160.0f64..160.0).prop_map(|(junction_idx, dx, dy)| {
            MachineOp::JunctionResizeCommit { junction_idx, dx, dy }
        }),
        2 => (0u8..4, -200.0f64..200.0).prop_map(|(side_idx, delta)| {
            MachineOp::EdgeDockResizeCommit { side_idx, delta }
        }),
        2 => (0usize..16, 0u8..4, -150.0f64..150.0).prop_map(|(splitter_idx, mode, delta)| {
            MachineOp::AdjustSplitter { splitter_idx, mode, delta }
        }),
        4 => (
            0usize..32,
            0.0f64..1200.0,
            0.0f64..800.0,
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        ).prop_map(|(item_idx, tx, ty, shift, alt, use_tab_slot, commit)| {
            MachineOp::InteractiveDrag {
                item_idx,
                tx,
                ty,
                shift,
                alt,
                use_tab_slot,
                commit,
            }
        }),
        2 => (0usize..32).prop_map(MachineOp::FloatSource),
        2 => (0usize..8, any::<bool>(), 0u8..8, -120.0f64..120.0, -120.0f64..120.0).prop_map(
            |(float_idx, resize, edge_idx, dx, dy)| MachineOp::MoveOrResizeFloat {
                float_idx,
                resize,
                edge_idx,
                dx,
                dy,
            },
        ),
        2 => (0usize..32).prop_map(MachineOp::PopOut),
        2 => (0usize..32, 0u8..5).prop_map(|(target_idx, zone_idx)| MachineOp::DockBack {
            target_idx,
            zone_idx,
        }),
        3 => (0u8..4, 0usize..32).prop_map(|(scope_kind, pick)| MachineOp::RequestClose {
            scope_kind,
            pick,
        }),
        3 => (0usize..16, any::<bool>()).prop_map(|(token_idx, approve)| MachineOp::ResolveToken {
            token_idx,
            approve,
        }),
        2 => (0u8..3, any::<bool>()).prop_map(|(policy_idx, drop_one_known)| {
            #[cfg(feature = "serde")]
            {
                MachineOp::SaveAndReload {
                    policy_idx,
                    drop_one_known,
                }
            }
            #[cfg(not(feature = "serde"))]
            {
                let _ = (policy_idx, drop_one_known);
                MachineOp::FailedOpAtomicity
            }
        }),
        3 => (0usize..16, 0usize..8, 1u8..5).prop_map(|(tabs_idx, member_idx, zone_idx)| {
            MachineOp::SplitAnyTab {
                tabs_idx,
                member_idx,
                zone_idx,
            }
        }),
        3 => (
            0usize..16,
            0usize..8,
            0.0f64..1200.0,
            0.0f64..800.0,
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(tabs_idx, member_idx, tx, ty, shift, alt)| MachineOp::DragAnyTab {
                tabs_idx,
                member_idx,
                tx,
                ty,
                shift,
                alt,
            }),
        2 => (0usize..16, 0usize..8, any::<bool>()).prop_map(
            |(tabs_idx, member_idx, pop_out)| MachineOp::FloatOrPopOutAnyTab {
                tabs_idx,
                member_idx,
                pop_out,
            },
        ),
        2 => (0usize..8).prop_map(|float_idx| MachineOp::DockFloatingBack { float_idx }),
        2 => Just(MachineOp::FailedOpAtomicity),
    ]
}

const fn side_from_u8(v: u8) -> DockSide {
    match v % 4 {
        0 => DockSide::Left,
        1 => DockSide::Right,
        2 => DockSide::Top,
        _ => DockSide::Bottom,
    }
}

const fn zone_from_u8(v: u8) -> DropZone {
    match v % 5 {
        0 => DropZone::Center,
        1 => DropZone::Left,
        2 => DropZone::Right,
        3 => DropZone::Top,
        _ => DropZone::Bottom,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn random_layouts_with_nested_tabs_edge_docks_and_sizing_preserve_oracle_and_roundtrip(
        shape in arb_shape(3),
        edge_mask in 0u8..16,
        edge_auto_collapse in any::<bool>(),
        add_float in any::<bool>(),
        width in 180.0f64..2000.0,
        height in 140.0f64..1400.0,
        rtl in any::<bool>(),
        compress in any::<bool>(),
        min_w_seed in 60.0f64..260.0,
        min_h_seed in 40.0f64..180.0,
    ) {
        let mut next_id = 1;
        let root = materialize(&shape, &mut next_id);
        let mut expected_main_active = BTreeSet::new();
        expected_active_items_decl(&root, &mut expected_main_active);

        let mut surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, root));
        let mut edge_items: BTreeMap<DockSide, ItemId> = BTreeMap::new();
        let mut next_root_id = 10u64;
        for bit in 0u8..4 {
            if (edge_mask & (1 << bit)) != 0 {
                let side = side_from_u8(bit);
                let item = ItemId::try_from(next_id).unwrap();
                next_id += 1;
                edge_items.insert(side, item);
                let spec = EdgeDockSpec::new(
                    side,
                    DockRoot::new(RootId::try_from(next_root_id).unwrap(), DockNode::tabs([item])),
                    160.0,
                )
                .with_auto_collapse_below_main_min(edge_auto_collapse);
                next_root_id += 1;
                surface = surface.with_edge_dock(spec);
            }
        }
        let mut float_item = None;
        if add_float {
            let item = ItemId::try_from(next_id).unwrap();
            float_item = Some(item);
            surface = surface.with_floating(FloatingSpec::new(
                FloatingId::const_new::<1>(),
                DockRoot::new(RootId::try_from(next_root_id).unwrap(), DockNode::tabs([item])),
                LogicalRect::new(20.0, 20.0, 260.0, 180.0).expect("float"),
            ));
        }

        let mut ds = Dockspace::from_layout(DockLayout::new([surface]).expect("layout"), DockPolicy::default())
            .expect("valid random layout");
        ds.config_mut().overflow_policy = if compress {
            PaneOverflowPolicy::Compress
        } else {
            PaneOverflowPolicy::Clip
        };

        let mut sizings = BTreeMap::new();
        for (idx, item) in ds.all_items().into_iter().enumerate() {
            if idx % 3 == 0 {
                let min_w = min_w_seed + ((idx % 4) as f64) * 20.0;
                let min_h = min_h_seed + ((idx % 3) as f64) * 15.0;
                if let Ok(sz) = PaneSizing::builder()
                    .min_width(min_w)
                    .min_height(min_h)
                    .max_width(min_w + 500.0)
                    .max_height(min_h + 400.0)
                    .build()
                {
                    sizings.insert(item, sz);
                }
            }
        }
        let metrics = PropMetrics { sizings };
        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };
        let bounds = LogicalRect::new(0.0, 0.0, width, height).expect("bounds");
        assert_full_workspace_invariants(&ds, bounds, dir, &metrics, None);

        // Verify independent oracle agrees with solved panes (taking auto-collapsed edge docks into account).
        let s1 = ds.solve(MAIN_SURFACE, bounds, dir, &metrics).expect("s1");
        let mut expected_active = expected_main_active;
        for (side, item) in &edge_items {
            if !s1.auto_collapsed_edge_docks.contains(side) {
                expected_active.insert(*item);
            }
        }
        if let Some(fi) = float_item {
            expected_active.insert(fi);
        }
        let got_active: BTreeSet<ItemId> = s1.all_panes().map(|p| p.item).collect();
        assert_eq!(got_active, expected_active, "oracle mismatch");

        // Exact round-trip via `to_layout()` preserves every pane rect to `< 1e-4`.
        let mut ds2 = Dockspace::from_layout(ds.to_layout(), DockPolicy::default()).expect("rt");
        *ds2.config_mut() = ds.config().clone();
        let s2 = ds2.solve(MAIN_SURFACE, bounds, dir, &metrics).expect("s2");
        let map1: BTreeMap<ItemId, LogicalRect> = s1.all_panes().map(|p| (p.item, p.layout_bounds)).collect();
        let map2: BTreeMap<ItemId, LogicalRect> = s2.all_panes().map(|p| (p.item, p.layout_bounds)).collect();
        assert_eq!(map1.len(), map2.len());
        for (id, r1) in &map1 {
            let r2 = map2.get(id).expect("survived round-trip");
            assert!((r1.x() - r2.x()).abs() < 1e-4);
            assert!((r1.y() - r2.y()).abs() < 1e-4);
            assert!((r1.width() - r2.width()).abs() < 1e-4);
            assert!((r1.height() - r2.height()).abs() < 1e-4);
        }
    }

    #[test]
    fn full_stateful_command_machine_preserves_reference_oracle_and_invariants(
        shape in arb_shape(2),
        ops in prop::collection::vec(arb_machine_op(), 1..45),
        rtl in any::<bool>(),
    ) {
        let mut next_id = 1u64;
        let root = materialize(&shape, &mut next_id);

        // Assign mixed ClosePolicy rules (`Immediate`, `Confirm`, `Disabled`) to exercise close schedules!
        let mut policy = DockPolicy::default();
        for raw in 1..next_id {
            let item = ItemId::try_from(raw).unwrap();
            let close = match raw % 5 {
                0 => ClosePolicy::Disabled,
                1 => ClosePolicy::Confirm,
                _ => ClosePolicy::Immediate,
            };
            policy = policy.with_item_rule(
                item,
                ItemPolicyRule {
                    close: Some(close),
                    ..ItemPolicyRule::default()
                },
            );
        }

        let mut ds = Dockspace::from_layout(DockLayout::single(root), policy).expect("valid");
        let mut live_items: BTreeSet<ItemId> = ds.all_items().into_iter().collect();
        let mut chromed_items: BTreeSet<ItemId> = items_with_interactive_chrome(&ds.to_layout());
        let mut pending_tokens: Vec<CloseToken> = Vec::new();
        let mut next_edge_root = 500u64;
        let bounds = LogicalRect::new(0.0, 0.0, 1200.0, 800.0).expect("bounds");
        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };
        let m = DefaultMetrics;
        let mut clock_ms = 100u64;

        for op in ops {
            let op_debug = format!("{op:?}");
            clock_ms += 250;
            let now = Duration::from_millis(clock_ms);
            let items: Vec<ItemId> = ds.all_items();

            match op {
                MachineOp::Activate(i) if !items.is_empty() => {
                    let _ = ds.activate_item(items[i % items.len()]);
                }
                MachineOp::SelectTab(i, tab_pick) if !items.is_empty() => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let tabs: Vec<_> = solved.all_tabs().collect();
                        if !tabs.is_empty() {
                            let t = tabs[i % tabs.len()];
                            if !t.members.is_empty() {
                                let key = t.members[tab_pick % t.members.len()].key;
                                let _ = ds.select_tab(t.node, key);
                            }
                        }
                    }
                }
                MachineOp::SetVisibility(i, vis) if !items.is_empty() => {
                    let _ = ds.set_item_visibility(items[i % items.len()], vis);
                }
                MachineOp::AddItem {
                    target,
                    zone_idx,
                    use_tab_idx,
                } if !items.is_empty() => {
                    let anchor = items[target % items.len()];
                    if let Some(loc) = ds.item_location(anchor) {
                        let new_item = ItemId::try_from(next_id).unwrap();
                        next_id += 1;
                        let tab_idx = use_tab_idx.then_some(0);
                        if ds
                            .add_item(new_item, loc.node, zone_from_u8(zone_idx), tab_idx)
                            .is_ok()
                        {
                            live_items.insert(new_item);
                        }
                    }
                }
                MachineOp::AddItemAtRootEdge(side_idx) => {
                    let new_item = ItemId::try_from(next_id).unwrap();
                    next_id += 1;
                    if ds
                        .add_item_at_root_edge(new_item, MAIN_ROOT, side_from_u8(side_idx))
                        .is_ok()
                    {
                        live_items.insert(new_item);
                    }
                }
                MachineOp::RemoveItem(i) if items.len() > 1 => {
                    let pick = items[i % items.len()];
                    if ds.remove_item(pick).unwrap_or(false) {
                        live_items.remove(&pick);
                    }
                }
                MachineOp::SwapNodes(a, b) if items.len() >= 2 => {
                    let item_a = items[a % items.len()];
                    let item_b = items[b % items.len()];
                    let loc_a = ds.item_location(item_a);
                    let loc_b = ds.item_location(item_b);
                    if let (Some(la), Some(lb)) = (loc_a, loc_b)
                        && ds.swap_nodes(la.node, lb.node).is_ok()
                    {
                        if la.tab_index.is_none() {
                            chromed_items.remove(&item_a);
                        }
                        if lb.tab_index.is_none() {
                            chromed_items.remove(&item_b);
                        }
                    }
                }
                MachineOp::DockSourceAtRootEdge(i, side_idx) if items.len() > 1 => {
                    let pick = items[i % items.len()];
                    if let Some(loc) = ds.item_location(pick) {
                        let src = if loc.tab_index.is_some() {
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(pick),
                            }
                        } else {
                            DragSource::Pane(loc.node)
                        };
                        if ds
                            .dock_source_at_root_edge(src, MAIN_ROOT, side_from_u8(side_idx))
                            .is_ok()
                            && matches!(src, DragSource::Pane(_))
                        {
                            chromed_items.remove(&pick);
                        }
                    }
                }
                MachineOp::Zoom(i) if !items.is_empty() => {
                    if let Some(loc) = ds.item_location(items[i % items.len()]) {
                        let _ = ds.zoom(loc.surface, ZoomTarget::Node(loc.node));
                    }
                }
                MachineOp::Unzoom => {
                    let _ = ds.unzoom(MAIN_SURFACE);
                }
                MachineOp::ToggleEdgeDock(s) => {
                    let _ = ds.toggle_edge_dock(MAIN_SURFACE, side_from_u8(s));
                }
                MachineOp::SetEdgeDock(s, auto_collapse) => {
                    let side = side_from_u8(s);
                    // Inspect the model (not `solve()`, which hides edge docks while zoomed).
                    let mut old_edge_items = Vec::new();
                    if let Some(surface) = ds
                        .to_layout()
                        .surfaces
                        .iter()
                        .find(|surf| surf.id == MAIN_SURFACE)
                        && let Some(dock) = surface.edge_docks.iter().find(|d| d.side == side)
                    {
                        collect_decl_items(&dock.root.node, &mut old_edge_items);
                    }
                    let new_item = ItemId::try_from(next_id).unwrap();
                    next_id += 1;
                    let rid = RootId::try_from(next_edge_root).unwrap();
                    next_edge_root += 1;
                    let spec = EdgeDockSpec::new(
                        side,
                        DockRoot::new(rid, DockNode::tabs([new_item])),
                        180.0,
                    )
                    .with_auto_collapse_below_main_min(auto_collapse);
                    if ds.set_edge_dock(MAIN_SURFACE, spec).is_ok() {
                        for old in old_edge_items {
                            live_items.remove(&old);
                        }
                        live_items.insert(new_item);
                    }
                }
                MachineOp::SplitterResizeCommit {
                    splitter_idx,
                    dx,
                    dy,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let splitters: Vec<_> = solved.all_splitters().filter(|s| s.operable).collect();
                        if !splitters.is_empty() {
                            let sp = splitters[splitter_idx % splitters.len()];
                            let start = sp.hit_bounds.center();
                            if ds
                                .begin_splitter_resize(MAIN_SURFACE, sp.id, start, bounds, dir, &m)
                                .is_ok()
                            {
                                if let Ok(pt) = LogicalPoint::new(start.x() + dx, start.y() + dy) {
                                    let _ = ds.update_resize(pt, &m);
                                }
                                let _ = ds.commit_resize();
                            }
                        }
                    }
                }
                MachineOp::JunctionResizeCommit {
                    junction_idx,
                    dx,
                    dy,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let junctions: Vec<_> = solved.all_junctions().filter(|j| j.operable).collect();
                        if !junctions.is_empty() {
                            let j = junctions[junction_idx % junctions.len()];
                            let start = j.hit_bounds.center();
                            if ds
                                .begin_junction_resize(MAIN_SURFACE, j.id.clone(), start, bounds, dir, &m)
                                .is_ok()
                            {
                                if let Ok(pt) = LogicalPoint::new(start.x() + dx, start.y() + dy) {
                                    let _ = ds.update_resize(pt, &m);
                                }
                                let _ = ds.commit_resize();
                            }
                        }
                    }
                }
                MachineOp::EdgeDockResizeCommit { side_idx, delta } => {
                    let side = side_from_u8(side_idx);
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m)
                        && let Some(dock) = solved.edge_docks.iter().find(|d| d.side == side)
                        && let Some(handle) = dock.resize_handle
                    {
                        let start = handle.center();
                        if ds
                            .begin_edge_dock_resize(MAIN_SURFACE, side, start, bounds, dir, &m)
                            .is_ok()
                        {
                            if let Ok(pt) = LogicalPoint::new(start.x() + delta, start.y() + delta) {
                                let _ = ds.update_resize(pt, &m);
                            }
                            let _ = ds.commit_resize();
                        }
                    }
                }
                MachineOp::AdjustSplitter {
                    splitter_idx,
                    mode,
                    delta,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let splitters: Vec<_> = solved.all_splitters().filter(|s| s.operable).collect();
                        if !splitters.is_empty() {
                            let sp = splitters[splitter_idx % splitters.len()];
                            let adj = match mode % 4 {
                                0 => SplitterAdjustment::Delta(delta),
                                1 => SplitterAdjustment::Equalize { all: false },
                                2 => SplitterAdjustment::Equalize { all: true },
                                _ => SplitterAdjustment::Preferred,
                            };
                            let _ = ds.adjust_splitter(MAIN_SURFACE, sp.id, adj, bounds, dir, &m);
                        }
                    }
                }
                MachineOp::InteractiveDrag {
                    item_idx,
                    tx,
                    ty,
                    shift,
                    alt,
                    use_tab_slot,
                    commit,
                } if items.len() > 1 => {
                    let pick = items[item_idx % items.len()];
                    if let Some(loc) = ds.item_location(pick) {
                        let source = if loc.tab_index.is_some() {
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(pick),
                            }
                        } else {
                            DragSource::Pane(loc.node)
                        };
                        let before_cancel_layout = ds.to_layout();
                        if ds
                            .begin_drag(source, LogicalPoint::ZERO, Some((300.0, 220.0)))
                            .is_ok()
                        {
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
                            let update = DragUpdate {
                                over_own_chrome: false,
                                surface: Some(MAIN_SURFACE),
                                local_pos: LogicalPoint::new(tx, ty).ok(),
                                surface_bounds: Some(bounds),
                                direction: dir,
                                tab_slot,
                                modifiers: DragModifiers {
                                    suppress_docking: shift,
                                    preserve_group_as_layout_tab: alt,
                                },
                                now,
                                #[cfg(feature = "multiview")]
                                desktop: None,
                            };
                            let _ = ds.update_drag(&update, &m);
                            let _ = ds.poll_timers(now + Duration::from_secs(1));
                            if commit {
                                if ds.commit_drag().is_ok() && matches!(source, DragSource::Pane(_))
                                {
                                    chromed_items.remove(&pick);
                                }
                            } else {
                                assert!(ds.cancel_drag());
                                // Cancelled drag MUST NOT alter item set (dwell may have switched a tab).
                                let after: BTreeSet<ItemId> = ds.all_items().into_iter().collect();
                                assert_eq!(after, live_items);
                                if !use_tab_slot {
                                    assert_eq!(ds.to_layout(), before_cancel_layout);
                                }
                            }
                        }
                    }
                }
                MachineOp::FloatSource(i) if items.len() > 1 => {
                    let pick = items[i % items.len()];
                    if let Some(loc) = ds.item_location(pick)
                        && loc.root == MAIN_ROOT
                    {
                        let src = if loc.tab_index.is_some() {
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(pick),
                            }
                        } else {
                            DragSource::Pane(loc.node)
                        };
                        let _ = ds.float_source(
                            src,
                            MAIN_SURFACE,
                            LogicalRect::new(40.0, 40.0, 320.0, 220.0).expect("r"),
                            None,
                        );
                    }
                }
                MachineOp::MoveOrResizeFloat {
                    float_idx,
                    resize,
                    edge_idx,
                    dx,
                    dy,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m)
                        && !solved.contained.is_empty()
                    {
                        let fl = &solved.contained[float_idx % solved.contained.len()];
                        let _ = ds.bring_floating_to_front(MAIN_SURFACE, fl.id);
                        let start = fl.title_bounds.center();
                        let started = if resize {
                            let edge = ResizeEdge::ALL[(edge_idx as usize) % ResizeEdge::ALL.len()];
                            ds.begin_floating_resize(MAIN_SURFACE, fl.id, edge, start)
                                .is_ok()
                        } else {
                            ds.begin_floating_move(MAIN_SURFACE, fl.id, start).is_ok()
                        };
                        if started {
                            if let Ok(pt) = LogicalPoint::new(start.x() + dx, start.y() + dy) {
                                let _ = ds.update_resize(pt, &m);
                            }
                            let _ = ds.commit_resize();
                        }
                    }
                }
                MachineOp::PopOut(i) if items.len() > 1 => {
                    let pick = items[i % items.len()];
                    if let Some(loc) = ds.item_location(pick)
                        && loc.surface == MAIN_SURFACE
                    {
                        let src = if loc.tab_index.is_some() {
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(pick),
                            }
                        } else {
                            DragSource::Pane(loc.node)
                        };
                        if ds
                            .pop_out(src, None, Some("Pop".into()))
                            .is_ok()
                            && matches!(src, DragSource::Pane(_))
                        {
                            chromed_items.remove(&pick);
                        }
                    }
                }
                MachineOp::DockBack {
                    target_idx,
                    zone_idx,
                } => {
                    let popouts: Vec<SurfaceId> = ds
                        .surfaces()
                        .into_iter()
                        .filter(|&s| ds.surface_kind(s) == Some(SurfaceKind::PopOut))
                        .collect();
                    if let Some(&pop) = popouts.first()
                        && let Some(target_item) = items
                            .iter()
                            .copied()
                            .filter(|&id| ds.item_location(id).is_some_and(|l| l.surface == MAIN_SURFACE))
                            .nth(target_idx % items.len().max(1))
                        && let Some(loc) = ds.item_location(target_item)
                    {
                        let _ = ds.dock_back(pop, loc.node, zone_from_u8(zone_idx));
                    }
                }
                MachineOp::RequestClose { scope_kind, pick } if items.len() > 1 => {
                    let target_item = items[pick % items.len()];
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
                                        live_items.remove(&id);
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
                MachineOp::ResolveToken { token_idx, approve } if !pending_tokens.is_empty() => {
                    let idx = token_idx % pending_tokens.len();
                    let token = pending_tokens.swap_remove(idx);
                    let dec = if approve {
                        CloseDecision::Approve
                    } else {
                        CloseDecision::Veto
                    };
                    if let CloseResolution::Completed { closed_items, .. } =
                        ds.resolve_close(token, dec)
                    {
                        for id in closed_items {
                            live_items.remove(&id);
                        }
                    }
                }
                #[cfg(feature = "serde")]
                MachineOp::SaveAndReload {
                    policy_idx,
                    drop_one_known,
                } if !items.is_empty() => {
                    let mut keys = ItemKeyMap::new();
                    for &id in &items {
                        keys.bind(id, ExternalKey::new(format!("item-{}", id.get())))
                            .expect("bind");
                    }
                    let doc = ds.save_document(&keys, Some(1)).expect("save");
                    let drop_key = if drop_one_known && items.len() > 1 {
                        Some(format!("item-{}", items[0].get()))
                    } else {
                        None
                    };
                    let u_policy = match policy_idx % 3 {
                        0 => UnknownKeyPolicy::KeepVisible,
                        1 => UnknownKeyPolicy::HidePlaceholder,
                        _ => UnknownKeyPolicy::Prune,
                    };
                    if ds
                        .load_document_with_policy(doc, &mut keys, u_policy, |k| {
                            drop_key.as_deref() != Some(k.as_str())
                        })
                        .is_ok()
                    {
                        // Reload resets pending close plans and may prune unknown items.
                        pending_tokens.clear();
                        if u_policy == UnknownKeyPolicy::Prune
                            && drop_key.is_some()
                        {
                            live_items.remove(&items[0]);
                        }
                    }
                }
                MachineOp::SplitAnyTab {
                    tabs_idx,
                    member_idx,
                    zone_idx,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let tabs: Vec<_> = solved.all_tabs().collect();
                        if !tabs.is_empty() {
                            let t = tabs[tabs_idx % tabs.len()];
                            if !t.members.is_empty() {
                                let key = t.members[member_idx % t.members.len()].key;
                                let zone = match zone_idx % 4 {
                                    0 => DropZone::Left,
                                    1 => DropZone::Right,
                                    2 => DropZone::Top,
                                    _ => DropZone::Bottom,
                                };
                                let _ = ds.split_tab(t.node, key, zone);
                            }
                        }
                    }
                }
                MachineOp::DragAnyTab {
                    tabs_idx,
                    member_idx,
                    tx,
                    ty,
                    shift,
                    alt,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let tabs: Vec<_> = solved.all_tabs().collect();
                        if !tabs.is_empty() {
                            let t = tabs[tabs_idx % tabs.len()];
                            if !t.members.is_empty() {
                                let key = t.members[member_idx % t.members.len()].key;
                                let src = DragSource::Tab { tabs: t.node, key };
                                if ds
                                    .begin_drag(src, LogicalPoint::ZERO, Some((300.0, 220.0)))
                                    .is_ok()
                                {
                                    let update = DragUpdate {
                                        over_own_chrome: false,
                                        surface: Some(MAIN_SURFACE),
                                        local_pos: LogicalPoint::new(tx, ty).ok(),
                                        surface_bounds: Some(bounds),
                                        direction: dir,
                                        tab_slot: None,
                                        modifiers: DragModifiers {
                                            suppress_docking: shift,
                                            preserve_group_as_layout_tab: alt,
                                        },
                                        now,
                                        #[cfg(feature = "multiview")]
                                        desktop: None,
                                    };
                                    let _ = ds.update_drag(&update, &m);
                                    let _ = ds.commit_drag();
                                }
                            }
                        }
                    }
                }
                MachineOp::FloatOrPopOutAnyTab {
                    tabs_idx,
                    member_idx,
                    pop_out,
                } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m) {
                        let tabs: Vec<_> = solved.all_tabs().collect();
                        if !tabs.is_empty() {
                            let t = tabs[tabs_idx % tabs.len()];
                            if !t.members.is_empty() {
                                let key = t.members[member_idx % t.members.len()].key;
                                let src = DragSource::Tab { tabs: t.node, key };
                                if pop_out {
                                    let _ = ds.pop_out(src, None, None);
                                } else {
                                    let _ = ds.float_source(
                                        src,
                                        MAIN_SURFACE,
                                        LogicalRect::new(40.0, 40.0, 320.0, 220.0).expect("r"),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
                MachineOp::DockFloatingBack { float_idx } => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, dir, &m)
                        && !solved.contained.is_empty()
                    {
                        let fl = &solved.contained[float_idx % solved.contained.len()];
                        let _ = ds.dock_floating_back(MAIN_SURFACE, fl.id, None);
                    }
                }
                MachineOp::FailedOpAtomicity => {
                    let before_layout = ds.to_layout();
                    let before_ver = ds.version();
                    let err = ds.dock_back(MAIN_SURFACE, NodeId::const_new::<999_999>(), DropZone::Center);
                    assert!(err.is_err());
                    assert_eq!(ds.to_layout(), before_layout);
                    assert_eq!(ds.version(), before_ver);
                }
                _ => {}
            }

            let _ = ds.drain_events();
            let _ = ds.drain_effects();
            // Interactive operability invariant: no live item that possessed a Tabs or Floating
            // handle may ever degrade into a trapped bare Pane outside Tabs and Floating frames.
            let now_chromed = items_with_interactive_chrome(&ds.to_layout());
            for item in &chromed_items {
                if live_items.contains(item) {
                    assert!(
                        now_chromed.contains(item),
                        "item {item:?} lost its Tabs/Floating interactive chrome after {op_debug} and became a trapped bare Pane"
                    );
                }
            }
            chromed_items = now_chromed;
            assert_full_workspace_invariants(&ds, bounds, dir, &m, Some(&live_items));
        }
    }

    #[test]
    fn splitter_cancel_restores_exact_geometry_and_weights(
        shape in arb_shape(2),
        deltas in prop::collection::vec((-1500.0f64..1500.0, -1500.0f64..1500.0), 1..6),
        rtl in any::<bool>(),
        outward in any::<bool>(),
        pick in 0usize..16,
    ) {
        let mut next_id = 1u64;
        let root = materialize(&shape, &mut next_id);
        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default())
            .expect("valid");
        ds.config_mut().resize_propagation = if outward {
            ResizePropagation::Outward
        } else {
            ResizePropagation::Adjacent
        };

        let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 800.0).expect("bounds");
        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };
        let m = DefaultMetrics;
        let before_layout = ds.to_layout();
        let before_solved = ds.solve(MAIN_SURFACE, bounds, dir, &m).expect("before");
        let splitters: Vec<_> = before_solved.all_splitters().filter(|s| s.operable).collect();
        if !splitters.is_empty() {
            let splitter = splitters[pick % splitters.len()];
            let start = splitter.hit_bounds.center();
            ds.begin_splitter_resize(MAIN_SURFACE, splitter.id, start, bounds, dir, &m)
                .expect("operable splitter starts a resize");
            for (dx, dy) in deltas {
                let pointer = LogicalPoint::new(start.x() + dx, start.y() + dy).expect("pointer");
                ds.update_resize(pointer, &m).expect("update splitter");
            }
            assert!(ds.cancel_resize());
            assert_eq!(ds.to_layout(), before_layout);
            assert_eq!(ds.solve(MAIN_SURFACE, bounds, dir, &m).expect("after"), before_solved);
        }
    }

    #[test]
    fn junction_cancel_restores_exact_geometry_and_weights_after_moving_both_tracks(
        row_weight in 0.8f64..1.8,
        column_weight in 0.8f64..1.8,
        dx in 20.0f64..180.0,
        dy in 20.0f64..120.0,
        rtl in any::<bool>(),
    ) {
        // Every case has an operable junction with room to move on both axes.
        let two = NonZeroUsize::new(2).unwrap();
        let root = DockNode::grid_with_weights(
            GridShape::Fixed { rows: two, columns: two },
            [row_weight, 1.0],
            [column_weight, 1.0],
            (1..=4).map(|id| DockNode::pane(ItemId::try_from(id).unwrap())),
        ).expect("weighted 2x2 grid");
        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default())
            .expect("valid");
        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };
        let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 800.0).expect("bounds");
        let m = DefaultMetrics;
        let before_layout = ds.to_layout();
        let before_solved = ds.solve(MAIN_SURFACE, bounds, dir, &m).expect("before");
        let junction = before_solved.all_junctions().find(|j| j.operable).expect("operable junction");
        let start = junction.hit_bounds.center();
        let pointer = LogicalPoint::new(start.x() + dx, start.y() + dy).expect("pointer");
        ds.begin_junction_resize(MAIN_SURFACE, junction.id.clone(), start, bounds, dir, &m)
            .expect("begin junction resize");
        assert!(ds.update_resize(pointer, &m).expect("update junction"));

        let during = ds.solve(MAIN_SURFACE, bounds, dir, &m).expect("resize preview");
        let first = ItemId::const_new::<1>();
        let old = before_solved.all_panes().find(|pane| pane.item == first).unwrap().layout_bounds;
        let new = during.all_panes().find(|pane| pane.item == first).unwrap().layout_bounds;
        let expected_dx = if rtl { -dx } else { dx };
        prop_assert!((new.width() - old.width() - expected_dx).abs() < 1e-6);
        prop_assert!((new.height() - old.height() - dy).abs() < 1e-6);

        assert!(ds.cancel_resize());
        assert_eq!(ds.to_layout(), before_layout);
        assert_eq!(ds.solve(MAIN_SURFACE, bounds, dir, &m).expect("after"), before_solved);
    }

    #[cfg(feature = "motion")]
    #[test]
    fn motion_timeline_arbitrary_timestamps_and_retargets_always_stay_finite_and_settle(
        shape in arb_shape(2),
        timestamps_ms in prop::collection::vec(0u64..100_000, 1..24),
        widths in prop::collection::vec(320.0f64..1600.0, 1..6),
        pref_idx in 0u8..3,
        use_spring in any::<bool>(),
    ) {
        let mut next_id = 1u64;
        let root = materialize(&shape, &mut next_id);
        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default())
            .expect("valid");
        let (preference, mode) = match pref_idx {
            0 => (MotionPreference::Full, MotionMode::System),
            1 => (MotionPreference::Reduced, MotionMode::System),
            _ => (MotionPreference::Unknown, MotionMode::Off),
        };
        let mut settings = MotionSettings {
            mode,
            ..MotionSettings::default()
        };
        if use_spring {
            settings.layout = Transition::CriticalSpring {
                response: Duration::from_millis(200),
            };
        } else {
            settings.layout = Transition::Tween {
                duration: Duration::from_millis(160),
                curve: Curve::EaseOut,
            };
        }

        let m = DefaultMetrics;
        let mut max_ts = 0u64;
        let mut last_bounds = LogicalRect::new(0.0, 0.0, widths[0], 720.0).expect("bounds");
        for (idx, ts) in timestamps_ms.into_iter().enumerate() {
            max_ts = max_ts.max(ts);
            let w = widths[idx % widths.len()];
            let bounds = LogicalRect::new(0.0, 0.0, w, 720.0).expect("bounds");
            last_bounds = bounds;
            if idx % 4 == 2 {
                let items = ds.all_items();
                if items.len() >= 2 {
                    let a = ds.item_location(items[0]).map(|l| l.node);
                    let b = ds.item_location(items[items.len() - 1]).map(|l| l.node);
                    if let (Some(na), Some(nb)) = (a, b) {
                        let _ = ds.swap_nodes(na, nb);
                    }
                }
            }
            let solved = ds
                .solve_frame_animated(
                    MAIN_SURFACE,
                    bounds,
                    LayoutDirection::Ltr,
                    &m,
                    Some(MotionFrame {
                        now: Duration::from_millis(ts),
                        settings,
                        preference,
                    }),
                )
                .expect("solve_frame must succeed");
            for pane in solved.all_panes() {
                assert!(pane.layout_bounds.x().is_finite() && pane.layout_bounds.y().is_finite());
                assert!(
                    pane.layout_bounds.width().is_finite()
                        && pane.layout_bounds.width() >= 0.0
                        && pane.layout_bounds.height().is_finite()
                        && pane.layout_bounds.height() >= 0.0
                );
            }
        }

        // Advancing well past deadline with stable layout MUST settle completely (zero runaway loops!).
        let settled = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                last_bounds,
                LayoutDirection::Ltr,
                &m,
                Some(MotionFrame {
                    now: Duration::from_millis(max_ts.saturating_add(20_000)),
                    settings,
                    preference,
                }),
            )
            .expect("settled frame");
        assert!(
            !settled.motion_active,
            "motion MUST settle after advancing far beyond animation duration"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn adversarial_dock_document_json_never_panics_and_preserves_state_on_error(
        mutation in 0u8..9,
        invalid_schema in prop_oneof![Just(0u32), Just(1), Just(2), Just(3), Just(5), Just(999)],
        bad_weight in -10.0f64..=0.0,
        policy_idx in 0u8..3,
    ) {
        use dockspace::PersistenceError;
        use serde_json::json;

        let baseline = DockLayout::single(DockNode::equal_split(
            Axis::Horizontal, [DockNode::pane(ItemId::const_new::<1>()), DockNode::pane(ItemId::const_new::<2>())],
        ).unwrap());
        let mut ds = Dockspace::from_layout(baseline, DockPolicy::new()).unwrap();
        let mut keys = ItemKeyMap::new();
        keys.bind(ItemId::const_new::<1>(), "a").unwrap();
        keys.bind(ItemId::const_new::<2>(), "b").unwrap();
        keys.bind(ItemId::const_new::<3>(), "drawer").unwrap();
        ds.set_edge_dock(MAIN_SURFACE, EdgeDockSpec::new(
            DockSide::Left, DockRoot::new(RootId::const_new::<10>(), DockNode::pane(ItemId::const_new::<3>())), 200.0,
        )).unwrap();
        let original = ds.save_document(&keys, None).unwrap();
        let mut json = serde_json::to_value(&original).unwrap();
        let main_root_idx = json["surfaces"][0]["main"]["root"].as_u64().unwrap() as usize;
        let drawer_root_idx = json["surfaces"][0]["edge_docks"][0]["root"]["root"].as_u64().unwrap() as usize;
        let second_child_idx = json["nodes"][main_root_idx]["children"][1].as_u64().unwrap() as usize;
        let first_child_idx = json["nodes"][main_root_idx]["children"][0].as_u64().unwrap() as usize;
        // The known but unbound key would allocate a new ID during several failed restores.
        json["nodes"][drawer_root_idx]["item"] = json!("unbound");
        let expected = match mutation {
            0 => {
                json["schema_version"] = json!(invalid_schema);
                DockError::Persistence(PersistenceError::UnsupportedVersion {
                    found: invalid_schema,
                    supported: DOCK_DOCUMENT_SCHEMA_VERSION,
                })
            }
            1 => {
                json["nodes"][main_root_idx]["weights"] = json!([bad_weight, 1.0]);
                DockError::InvalidWeights
            }
            2 => {
                json["nodes"][second_child_idx]["item"] = json!("a");
                DockError::DuplicateItem(ItemId::const_new::<1>())
            }
            3 => {
                let extra_idx = json["nodes"].as_array().unwrap().len();
                json["nodes"].as_array_mut().unwrap().push(json!({ "k": "pane", "item": "second-drawer" }));
                let mut duplicate = json["surfaces"][0]["edge_docks"][0].clone();
                duplicate["root"]["id"] = json!(11);
                duplicate["root"]["root"] = json!(extra_idx);
                json["surfaces"][0]["edge_docks"].as_array_mut().unwrap().push(duplicate);
                DockError::InvalidLayout("duplicate edge dock side on surface")
            }
            4 => {
                json["surfaces"][0]["edge_docks"][0]["size"] = json!(-20.0);
                DockError::InvalidLayout("invalid edge dock size limits")
            }
            5 => {
                json["nodes"][main_root_idx] = json!({
                    "k": "grid",
                    "shape": { "Fixed": { "rows": 1, "columns": 1 } },
                    "children": [first_child_idx, second_child_idx]
                });
                DockError::InvalidLayout("grid children exceed fixed grid capacity")
            }
            6 => {
                json["nodes"][main_root_idx]["children"] = json!([first_child_idx, main_root_idx]);
                DockError::Persistence(PersistenceError::CycleDetected { index: main_root_idx })
            }
            7 => {
                json["nodes"][main_root_idx]["children"] = json!([first_child_idx, first_child_idx]);
                DockError::Persistence(PersistenceError::AliasedNodeRef { index: first_child_idx })
            }
            _ => {
                let oob = json["nodes"].as_array().unwrap().len() + 7;
                json["nodes"][main_root_idx]["children"] = json!([first_child_idx, oob]);
                DockError::Persistence(PersistenceError::InvalidNodeRef {
                    index: oob,
                    node_count: json["nodes"].as_array().unwrap().len(),
                })
            }
        };
        let doc: DockDocument = serde_json::from_str(&json.to_string()).expect("valid document JSON");
        assert!(doc.surfaces[0].main.is_some());
        let unknown_policy = match policy_idx {
            0 => UnknownKeyPolicy::KeepVisible,
            1 => UnknownKeyPolicy::HidePlaceholder,
            _ => UnknownKeyPolicy::Prune,
        };
        let before = ds.to_layout();
        let version = ds.version();
        let before_keys = keys.clone();
        ds.drain_events();
        ds.drain_effects();
        assert_eq!(ds.load_document_with_policy(doc, &mut keys, unknown_policy, |_| true), Err(expected));
        assert_eq!(ds.to_layout(), before);
        assert_eq!(ds.version(), version);
        assert_eq!(keys, before_keys);
        assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        assert_eq!(ds.save_document(&keys, None).unwrap(), original);
    }
}
