//! Property-based invariant tests for `dockspace` v0.3.0 with independent model oracles.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use dockspace::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum ShapeOp {
    Pane,
    Tabs(usize),
    Split {
        axis: Axis,
        children: Vec<ShapeOp>,
    },
    Grid {
        rows: usize,
        cols: usize,
        children: Vec<ShapeOp>,
    },
}

fn arb_shape(depth: u32) -> impl Strategy<Value = ShapeOp> {
    if depth == 0 {
        prop_oneof![Just(ShapeOp::Pane), (1usize..=4).prop_map(ShapeOp::Tabs)].boxed()
    } else {
        prop_oneof![
            2 => Just(ShapeOp::Pane),
            2 => (1usize..=4).prop_map(ShapeOp::Tabs),
            3 => (
                prop_oneof![Just(Axis::Horizontal), Just(Axis::Vertical)],
                prop::collection::vec(arb_shape(depth - 1), 2..=4),
            ).prop_map(|(axis, children)| ShapeOp::Split { axis, children }),
            1 => (
                2usize..=3,
                2usize..=3,
                prop::collection::vec(arb_shape(depth - 1), 2..=4),
            ).prop_map(|(rows, cols, children)| ShapeOp::Grid { rows, cols, children }),
        ]
        .boxed()
    }
}

fn materialize(shape: &ShapeOp, next_id: &mut u64) -> DockNode {
    let alloc = |n: &mut u64| {
        let id = ItemId::new(*n);
        *n += 1;
        id
    };
    match shape {
        ShapeOp::Pane => DockNode::pane(alloc(next_id)),
        ShapeOp::Tabs(count) => {
            let items: Vec<ItemId> = (0..*count).map(|_| alloc(next_id)).collect();
            DockNode::tabs(items)
        }
        ShapeOp::Split { axis, children } => {
            let nodes: Vec<DockNode> = children.iter().map(|c| materialize(c, next_id)).collect();
            DockNode::equal_split(*axis, nodes).expect("split")
        }
        ShapeOp::Grid {
            rows,
            cols,
            children,
        } => {
            let nodes: Vec<DockNode> = children.iter().map(|c| materialize(c, next_id)).collect();
            let eff_cols = (*cols).max(1);
            let eff_rows = (*rows).max(nodes.len().div_ceil(eff_cols));
            DockNode::grid(
                GridShape::Fixed {
                    rows: NonZeroUsize::new(eff_rows).expect("rows"),
                    columns: NonZeroUsize::new(eff_cols).expect("cols"),
                },
                nodes,
            )
            .expect("grid")
        }
    }
}

/// Independent oracle: derives the expected active items directly from a declarative [`DockNode`]
/// (assuming all items visible and default selected = 0 on initial build).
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

fn assert_layout_invariants(ds: &Dockspace, bounds: LogicalRect, dir: LayoutDirection) {
    let solved = ds
        .solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics)
        .expect("solve must succeed");

    // 1. All items across workspace are unique.
    let all = ds.all_items();
    let set: BTreeSet<ItemId> = all.iter().copied().collect();
    assert_eq!(all.len(), set.len(), "duplicate items in workspace");

    // 2. Active items query, item_location().active, and solved panes MUST agree 100%!
    let active_query: BTreeSet<ItemId> = ds.active_items(MAIN_SURFACE).into_iter().collect();
    let solved_panes: BTreeSet<ItemId> = solved.all_panes().map(|p| p.item).collect();
    assert_eq!(
        active_query, solved_panes,
        "active_items() and solved panes must agree"
    );
    for &item in &all {
        let loc = ds.item_location(item).expect("location exists");
        if loc.surface == MAIN_SURFACE {
            assert_eq!(
                loc.active,
                active_query.contains(&item),
                "item_location({item:?}).active disagreed with active_items()"
            );
        }
    }

    // 3. All solved panes have finite, non-negative bounds inside surface_bounds (clip_bounds) and never overlap.
    if let Some(main) = &solved.main {
        let eps = 1e-4;
        for pane in &main.panes {
            assert!(pane.layout_bounds.width() >= 0.0 && pane.layout_bounds.height() >= 0.0);
            assert!(pane.clip_bounds.x() >= bounds.x() - eps);
            assert!(pane.clip_bounds.y() >= bounds.y() - eps);
            assert!(pane.clip_bounds.max().x() <= bounds.max().x() + eps);
            assert!(pane.clip_bounds.max().y() <= bounds.max().y() + eps);
        }
        for i in 0..main.panes.len() {
            for j in (i + 1)..main.panes.len() {
                if let Some(inter) = main.panes[i]
                    .clip_bounds
                    .intersect(main.panes[j].clip_bounds)
                {
                    assert!(
                        inter.width() <= 1e-3 || inter.height() <= 1e-3,
                        "overlapping panes {:?} and {:?}: {:?}",
                        main.panes[i].clip_bounds,
                        main.panes[j].clip_bounds,
                        inter
                    );
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_layouts_canonicalize_idempotently_and_solve_non_overlapping(
        shape in arb_shape(3),
        width in 240.0f64..1800.0,
        height in 180.0f64..1200.0,
        rtl in any::<bool>(),
        compress in any::<bool>(),
    ) {
        let mut next_id = 1;
        let root = materialize(&shape, &mut next_id);
        let mut expected_active = BTreeSet::new();
        expected_active_items_decl(&root, &mut expected_active);

        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default())
            .expect("valid random layout");
        ds.config_mut().overflow_policy = if compress {
            PaneOverflowPolicy::Compress
        } else {
            PaneOverflowPolicy::Clip
        };

        let dir = if rtl { LayoutDirection::Rtl } else { LayoutDirection::Ltr };
        let bounds = LogicalRect::new(0.0, 0.0, width, height).expect("bounds");
        assert_layout_invariants(&ds, bounds, dir);

        // Verify independent oracle matches solved panes exactly (zero silently dropped panes!).
        let s1 = ds.solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics).expect("s1");
        let got_active: BTreeSet<ItemId> = s1.all_panes().map(|p| p.item).collect();
        assert_eq!(got_active, expected_active, "oracle mismatch: dropped or extra panes");

        // Idempotent round-trip via `to_layout()` must preserve exact pane rects per item.
        let mut ds2 = Dockspace::from_layout(ds.to_layout(), DockPolicy::default())
            .expect("round-trip valid");
        *ds2.config_mut() = ds.config().clone();
        let s2 = ds2.solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics).expect("s2");
        let map1: BTreeMap<ItemId, LogicalRect> = s1.all_panes().map(|p| (p.item, p.layout_bounds)).collect();
        let map2: BTreeMap<ItemId, LogicalRect> = s2.all_panes().map(|p| (p.item, p.layout_bounds)).collect();
        assert_eq!(map1.len(), map2.len());
        for (id, r1) in &map1 {
            let r2 = map2.get(id).expect("item survived round-trip");
            assert!((r1.x() - r2.x()).abs() < 1e-4);
            assert!((r1.y() - r2.y()).abs() < 1e-4);
            assert!((r1.width() - r2.width()).abs() < 1e-4);
            assert!((r1.height() - r2.height()).abs() < 1e-4);
        }
    }

    #[test]
    fn random_command_sequences_preserve_invariants(
        shape in arb_shape(2),
        ops in prop::collection::vec(0u8..8, 1..25),
    ) {
        let mut next_id = 1;
        let root = materialize(&shape, &mut next_id);
        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default())
            .expect("valid");
        let bounds = LogicalRect::new(0.0, 0.0, 1200.0, 800.0).expect("bounds");
        let m = DefaultMetrics;

        for (step, op) in ops.into_iter().enumerate() {
            let items = ds.all_items();
            if items.is_empty() {
                break;
            }
            let pick = items[step % items.len()];
            match op {
                0 => { let _ = ds.activate_item(pick); }
                1 => { let _ = ds.set_item_visibility(pick, step % 2 == 0); }
                2 => {
                    if let Some(loc) = ds.item_location(pick) {
                        let _ = ds.zoom(loc.surface, ZoomTarget::Node(loc.node));
                    }
                }
                3 => { let _ = ds.unzoom(MAIN_SURFACE); }
                4 => {
                    if let Ok(solved) = ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &m)
                        && let Some(main) = solved.main
                        && let Some(sp) = main.splitters.get(step % main.splitters.len().max(1))
                    {
                        let delta = if step % 2 == 0 { 40.0 } else { -40.0 };
                        let _ = ds.adjust_splitter(
                            MAIN_SURFACE,
                            sp.id,
                            SplitterAdjustment::Delta(delta),
                            bounds,
                            LayoutDirection::Ltr,
                            &m,
                        );
                    }
                }
                5 => {
                    if items.len() > 1
                        && let Some(loc) = ds.item_location(pick)
                        && loc.root == MAIN_ROOT
                    {
                        let source = if loc.tab_index.is_some() {
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(pick),
                            }
                        } else {
                            DragSource::Pane(loc.node)
                        };
                        let _ = ds.float_source(
                            source,
                            MAIN_SURFACE,
                            LogicalRect::new(40.0, 40.0, 280.0, 200.0).expect("r"),
                            None,
                        );
                    }
                }
                6 => {
                    // Failed command must leave layout & version completely untouched.
                    let before_layout = ds.to_layout();
                    let before_ver = ds.version();
                    let err = ds.dock_back(MAIN_SURFACE, NodeId::new(999_999), DropZone::Center);
                    assert!(err.is_err());
                    assert_eq!(ds.to_layout(), before_layout);
                    assert_eq!(ds.version(), before_ver);
                }
                _ => {
                    if items.len() > 1 {
                        let _ = ds.request_close(CloseScope::Item(pick));
                    }
                }
            }
            assert_layout_invariants(&ds, bounds, LayoutDirection::Ltr);
        }
    }
}
