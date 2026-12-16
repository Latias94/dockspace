//! Real-workbench interactive operability and chaos monkey invariant suite.
//!
//! Exercises the exact initial layouts shipped by all three desktop workbenches (`gpui-demo`,
//! `gpui_kit_dockspace/examples/workbench.rs`, `egui_dockspace/examples/eframe_workbench.rs`)
//! across drag, close, split, outer-root, float, pop-out, dock-back, zoom, and edge-dock
//! sequences. Every panel must retain a tab bar or floating title bar, and every fixed grid
//! must have a child for each cell.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;

const THROUGHPUT: ItemId = ItemId::const_new::<3>();
const LATENCY: ItemId = ItemId::const_new::<4>();
const QUEUE_DEPTH: ItemId = ItemId::const_new::<5>();
const FLEET_HEALTH: ItemId = ItemId::const_new::<6>();

fn bounds() -> LogicalRect {
    LogicalRect::new(0.0, 0.0, 1280.0, 800.0).expect("valid bounds")
}

fn relay_workbench_layout() -> DockLayout {
    let two = NonZeroUsize::new(2).unwrap();
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [THROUGHPUT, LATENCY, QUEUE_DEPTH, FLEET_HEALTH].map(|item| DockNode::tabs([item])),
    )
    .unwrap();
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [ItemId::const_new::<10>(), ItemId::const_new::<11>()].map(DockNode::pane),
    )
    .unwrap();
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (
                DockNode::central_composed_tabs([
                    ItemId::const_new::<1>().into(),
                    ItemId::const_new::<2>().into(),
                    compare.named_tab("Compare Split"),
                ]),
                0.53,
            ),
            (grid, 0.47),
        ],
    )
    .unwrap();
    let explorer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<2>(),
            DockNode::tabs([ItemId::const_new::<7>()]),
        )
        .with_title("Explorer"),
        180.0,
    )
    .with_collapsed_strip(28.0)
    .with_limits(120.0, Some(300.0));
    let diagnostics = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(
            RootId::const_new::<3>(),
            DockNode::tabs([ItemId::const_new::<8>()]),
        )
        .with_title("Diagnostics"),
        132.0,
    )
    .with_collapsed_strip(28.0)
    .with_limits(64.0, Some(300.0));
    let palette = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(
            RootId::const_new::<4>(),
            DockNode::pane(ItemId::const_new::<9>()),
        )
        .with_title("Command palette"),
        LogicalRect::new(230.0, 365.0, 305.0, 138.0).unwrap(),
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(explorer)
            .with_edge_dock(diagnostics)
            .with_floating(palette),
    ])
    .unwrap()
}

fn eframe_workbench_layout() -> DockLayout {
    let two = NonZeroUsize::new(2).unwrap();
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [ItemId::const_new::<6>(), ItemId::const_new::<7>()].map(DockNode::pane),
    )
    .unwrap();
    let telemetry = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [
            ItemId::const_new::<8>(),
            ItemId::const_new::<9>(),
            ItemId::const_new::<10>(),
            ItemId::const_new::<11>(),
        ]
        .map(|item| DockNode::tabs([item])),
    )
    .unwrap();
    let center = DockNode::central_composed_tabs([
        ItemId::const_new::<3>().into(),
        ItemId::const_new::<4>().into(),
        ItemId::const_new::<5>().into(),
        compare.named_tab("Compare Split"),
        telemetry.named_tab("Telemetry 2x2"),
    ]);
    let right = DockNode::tabs([ItemId::const_new::<12>(), ItemId::const_new::<13>()]);
    let main = DockNode::split(Axis::Horizontal, [(center, 0.72), (right, 0.28)]).unwrap();
    let explorer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::tabs([ItemId::const_new::<1>(), ItemId::const_new::<2>()]),
        ),
        220.0,
    );
    let terminal = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(
            RootId::const_new::<11>(),
            DockNode::tabs([
                ItemId::const_new::<14>(),
                ItemId::const_new::<15>(),
                ItemId::const_new::<16>(),
            ]),
        ),
        180.0,
    );
    let palette = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(
            RootId::const_new::<12>(),
            DockNode::tabs([ItemId::const_new::<17>()]),
        )
        .with_title("Quick Palette"),
        LogicalRect::new(930.0, 420.0, 290.0, 175.0).unwrap(),
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(explorer)
            .with_edge_dock(terminal)
            .with_floating(palette),
    ])
    .unwrap()
}

fn inspect_workbench_node(
    node: &DockNode,
    inside_chrome: bool,
    trapped: &mut Vec<ItemId>,
    step: &str,
) {
    match node {
        DockNode::Pane(item) => {
            if !inside_chrome {
                trapped.push(*item);
            }
        }
        DockNode::Tabs { tabs, .. } => {
            for entry in tabs {
                if let TabDecl::Layout { title, node } = entry {
                    assert!(
                        !title.trim().is_empty(),
                        "every nested layout tab must keep a non-empty title"
                    );
                    inspect_workbench_node(node, true, trapped, step);
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                inspect_workbench_node(child, inside_chrome, trapped, step);
            }
        }
        DockNode::Grid {
            shape, children, ..
        } => {
            if let GridShape::Fixed { rows, columns } = shape {
                assert_eq!(
                    children.len(),
                    rows.get().saturating_mul(columns.get()),
                    "step `{step}` left uncovered cells in a fixed grid: {node:#?}"
                );
            }
            for child in children {
                inspect_workbench_node(child, inside_chrome, trapped, step);
            }
        }
    }
}

fn assert_all_items_operable(ds: &Dockspace, dir: LayoutDirection, step: &str) {
    let layout = ds.to_layout();
    let mut trapped = Vec::new();
    for surface in &layout.surfaces {
        if let Some(main) = &surface.main {
            inspect_workbench_node(&main.node, false, &mut trapped, step);
        }
        for dock in &surface.edge_docks {
            inspect_workbench_node(&dock.root.node, false, &mut trapped, step);
        }
        for fl in &surface.floating {
            inspect_workbench_node(&fl.root.node, true, &mut trapped, step);
        }
    }
    assert!(
        trapped.is_empty(),
        "step `{step}` produced trapped bare Pane(s) with no Tabs or Floating chrome: {trapped:?}\nlayout={layout:#?}"
    );

    let metrics = DefaultMetrics;
    for surface in ds.surfaces() {
        let solved = ds
            .solve(surface, bounds(), dir, &metrics)
            .expect("solve must succeed");
        for pane in solved.all_panes() {
            assert!(
                pane.layout_bounds.width().is_finite() && pane.layout_bounds.height().is_finite()
            );
        }
        // Every visible pane in main/edge trees must be enclosed by a solved Tabs container
        // (either directly via `tabs_node` or inside a selected `TabKey::Layout` ancestor).
        let mut enclosed_by_tabs = BTreeSet::new();
        for tabs in solved.main.iter().flat_map(|t| &t.tabs).chain(
            solved
                .edge_docks
                .iter()
                .filter_map(|d| d.tree.as_ref())
                .flat_map(|t| &t.tabs),
        ) {
            for item in ds.items_in_node(tabs.node) {
                enclosed_by_tabs.insert(item);
            }
        }
        for pane in solved.main.iter().flat_map(|t| &t.panes).chain(
            solved
                .edge_docks
                .iter()
                .filter_map(|d| d.tree.as_ref())
                .flat_map(|t| &t.panes),
        ) {
            assert!(
                enclosed_by_tabs.contains(&pane.item),
                "step `{step}` left visible pane {:?} without any enclosing Tabs header in solved layout",
                pane.item
            );
        }
    }
}

fn find_layout_tab(ds: &Dockspace, expected_title: &str) -> Option<(SurfaceId, NodeId, TabKey)> {
    let metrics = DefaultMetrics;
    for surface in ds.surfaces() {
        let solved = ds
            .solve(surface, bounds(), LayoutDirection::Ltr, &metrics)
            .ok()?;
        for tabs in solved.all_tabs() {
            for member in &tabs.members {
                if matches!(member.key, TabKey::Layout(_))
                    && member.layout_title.as_deref() == Some(expected_title)
                {
                    return Some((surface, tabs.node, member.key));
                }
            }
        }
    }
    None
}

#[test]
fn relay_telemetry_compacts_after_fleet_health_leaves_and_can_split_it_back_in() {
    #[derive(Clone, Copy, Debug)]
    enum Removal {
        Drag,
        Float,
        PopOut,
        Close,
    }

    let dir = LayoutDirection::Ltr;
    let solve_main = |ds: &Dockspace| {
        ds.solve(MAIN_SURFACE, bounds(), dir, &DefaultMetrics)
            .unwrap()
            .main
            .unwrap()
    };
    let drag_update = |local_pos, suppress_docking| DragUpdate {
        over_own_chrome: false,
        surface: Some(MAIN_SURFACE),
        local_pos: Some(local_pos),
        surface_bounds: Some(bounds()),
        direction: dir,
        tab_slot: None,
        modifiers: DragModifiers {
            suppress_docking,
            ..DragModifiers::default()
        },
        now: Duration::ZERO,
        #[cfg(feature = "multiview")]
        desktop: None,
    };
    let split_in_half = |axis, children: [DockNode; 2]| {
        DockNode::split(axis, children.map(|child| (child, 0.5))).unwrap()
    };

    for removal in [
        Removal::Drag,
        Removal::Float,
        Removal::PopOut,
        Removal::Close,
    ] {
        let mut ds =
            Dockspace::from_layout(relay_workbench_layout(), DockPolicy::default()).unwrap();
        let [throughput, latency, queue, fleet] = [THROUGHPUT, LATENCY, QUEUE_DEPTH, FLEET_HEALTH]
            .map(|item| ds.item_location(item).unwrap().node);
        let before = solve_main(&ds);
        let grid = *before.grid_shapes.keys().next().unwrap();
        let source = DragSource::Tab {
            tabs: fleet,
            key: FLEET_HEALTH.into(),
        };
        match removal {
            Removal::Drag => {
                ds.begin_drag(source, LogicalPoint::ZERO, Some((320.0, 220.0)))
                    .unwrap();
                let update = drag_update(LogicalPoint::new(70.0, 85.0).unwrap(), true);
                assert!(matches!(
                    ds.update_drag(&update, &DefaultMetrics).unwrap().target,
                    Some(DragTarget::ContainedFloat { .. })
                ));
                assert!(matches!(
                    ds.commit_drag().unwrap(),
                    DragCommitOutcome::Floated(_)
                ));
            }
            Removal::Float => {
                ds.float_source(
                    source,
                    MAIN_SURFACE,
                    LogicalRect::new(70.0, 85.0, 320.0, 220.0).unwrap(),
                    None,
                )
                .unwrap();
            }
            Removal::PopOut => {
                ds.pop_out(source, None, None).unwrap();
            }
            Removal::Close => {
                assert_eq!(
                    ds.request_close(CloseScope::Item(FLEET_HEALTH)),
                    Ok(CloseOutcome::Closed {
                        items: vec![FLEET_HEALTH]
                    })
                );
            }
        }
        assert_all_items_operable(&ds, dir, &format!("removed Fleet health via {removal:?}"));
        let after = solve_main(&ds);
        let old_queue = before.node_bounds[&queue];
        let grid_bounds = before.node_bounds[&grid];
        let queue_bounds = LogicalRect::new(
            grid_bounds.x(),
            old_queue.y(),
            grid_bounds.width(),
            old_queue.height(),
        )
        .unwrap();
        assert_eq!(after.node_bounds[&queue], queue_bounds);
        assert_eq!(
            after.node_bounds[&throughput],
            before.node_bounds[&throughput]
        );
        assert_eq!(after.node_bounds[&latency], before.node_bounds[&latency]);
        let layout = ds.to_layout();
        let DockNode::Split {
            axis: Axis::Horizontal,
            children,
        } = &layout.surfaces[0].main.as_ref().unwrap().node
        else {
            panic!("Relay Workbench must retain its outer horizontal split");
        };
        let top = split_in_half(
            Axis::Horizontal,
            [THROUGHPUT, LATENCY].map(|item| DockNode::tabs([item])),
        );
        assert_eq!(
            children[1].0,
            split_in_half(Axis::Vertical, [top.clone(), DockNode::tabs([QUEUE_DEPTH])])
        );

        let Some(fleet) = ds.item_location(FLEET_HEALTH) else {
            assert!(matches!(removal, Removal::Close));
            continue;
        };
        ds.begin_drag(
            DragSource::Tab {
                tabs: fleet.node,
                key: FLEET_HEALTH.into(),
            },
            LogicalPoint::ZERO,
            None,
        )
        .unwrap();
        let point = LogicalPoint::new(
            queue_bounds.x() + queue_bounds.width() * 0.9,
            queue_bounds.center().y(),
        )
        .unwrap();
        assert_eq!(
            ds.update_drag(&drag_update(point, false), &DefaultMetrics)
                .unwrap()
                .target,
            Some(DragTarget::Node {
                surface: MAIN_SURFACE,
                node: queue,
                zone: DropZone::Right
            })
        );
        assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::Docked));
        assert_all_items_operable(&ds, dir, "docked Fleet health beside Queue depth");
        let layout = ds.to_layout();
        let DockNode::Split { children, .. } = &layout.surfaces[0].main.as_ref().unwrap().node
        else {
            panic!("Relay Workbench must retain its outer split");
        };
        let bottom = split_in_half(
            Axis::Horizontal,
            [QUEUE_DEPTH, FLEET_HEALTH].map(|item| DockNode::tabs([item])),
        );
        assert_eq!(children[1].0, split_in_half(Axis::Vertical, [top, bottom]));
    }
}

#[test]
fn compare_split_full_lifecycle_never_strands_bare_panes() {
    let mut ds = Dockspace::from_layout(relay_workbench_layout(), DockPolicy::default()).unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "initial");

    // 1. Split Compare Split out of the central tab bar to the right.
    let (_, central_tabs, compare_key) =
        find_layout_tab(&ds, "Compare Split").expect("initial Compare Split tab");
    assert!(
        ds.split_tab(central_tabs, compare_key, DropZone::Right)
            .unwrap()
    );
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "split_tab right");
    let (_, split_tabs, compare_key) = find_layout_tab(&ds, "Compare Split")
        .expect("Compare Split must keep its tab bar after splitting out");
    assert_ne!(split_tabs, central_tabs);

    // 2. Drag Compare Split to an outer root edge.
    ds.dock_source_at_root_edge(
        DragSource::Tab {
            tabs: split_tabs,
            key: compare_key,
        },
        MAIN_ROOT,
        DockSide::Top,
    )
    .unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "dock_source_at_root_edge top");
    let (_, edge_tabs, compare_key) = find_layout_tab(&ds, "Compare Split")
        .expect("Compare Split must keep its tab bar after outer-root drop");

    // 3. Float Compare Split: single floating titlebar, hidden inner tab bar, zero double headers.
    let fl_id = ds
        .float_source(
            DragSource::Tab {
                tabs: edge_tabs,
                key: compare_key,
            },
            MAIN_SURFACE,
            LogicalRect::new(120.0, 120.0, 420.0, 260.0).unwrap(),
            None,
        )
        .unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "float_source");
    let solved = ds
        .solve(
            MAIN_SURFACE,
            bounds(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let fl = solved
        .contained
        .iter()
        .find(|f| f.id == fl_id)
        .expect("floating Compare Split");
    assert_eq!(fl.title.as_deref(), Some("Compare Split"));
    assert_eq!(fl.tree.tabs.len(), 1);
    assert!(
        fl.tree.tabs[0].header_bounds.is_none(),
        "single-tab floating Compare Split should hide redundant inner tab bar"
    );

    // 4. Dock floating Compare Split back into main workspace, then pop out & dock back again.
    ds.dock_floating_back(MAIN_SURFACE, fl_id, None).unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "dock_floating_back");
    let (_, docked_tabs, compare_key) = find_layout_tab(&ds, "Compare Split")
        .expect("Compare Split must remain a named layout tab after dock_floating_back");

    let pop_surface = ds
        .pop_out(
            DragSource::Tab {
                tabs: docked_tabs,
                key: compare_key,
            },
            None,
            None,
        )
        .unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "pop_out");
    let (pop_found_surface, _, _) = find_layout_tab(&ds, "Compare Split")
        .expect("popped-out Compare Split must retain a visible tab bar");
    assert_eq!(pop_found_surface, pop_surface);

    ds.dock_back_to_primary(pop_surface).unwrap();
    assert_all_items_operable(&ds, LayoutDirection::Ltr, "dock_back_to_primary");
    assert!(
        find_layout_tab(&ds, "Compare Split").is_some(),
        "Compare Split must merge back cleanly as a named layout tab"
    );
}

#[test]
fn host_constructed_floating_bare_split_never_strands_panes_on_dock_back() {
    for title in [Some("Diff Float"), None] {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let c = ItemId::const_new::<3>();
        let mut float_root = DockRoot::new(
            RootId::const_new::<2>(),
            DockNode::equal_split(Axis::Horizontal, [DockNode::pane(b), DockNode::pane(c)])
                .unwrap(),
        );
        if let Some(t) = title {
            float_root = float_root.with_title(t);
        }
        let layout = DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a])),
        )
        .with_floating(FloatingSpec::new(
            FloatingId::const_new::<1>(),
            float_root,
            LogicalRect::new(100.0, 100.0, 360.0, 220.0).unwrap(),
        ))])
        .unwrap();

        let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let a_node = ds.item_location(a).unwrap().node;
        ds.dock_floating_back(
            MAIN_SURFACE,
            FloatingId::const_new::<1>(),
            Some((a_node, DropZone::Right)),
        )
        .unwrap();
        assert_all_items_operable(&ds, LayoutDirection::Ltr, "dock_floating_back split");
        assert!(
            find_layout_tab(&ds, title.unwrap_or("Split")).is_some(),
            "docking a bare-pane floating split into main must wrap it in a named layout tab"
        );
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn pick(&mut self, len: usize) -> usize {
        (self.next() as usize) % len
    }
}

#[test]
fn real_workbench_chaos_monkey_preserves_interactive_operability() {
    let metrics = DefaultMetrics;
    for (name, builder) in [
        ("relay", relay_workbench_layout as fn() -> DockLayout),
        ("eframe", eframe_workbench_layout as fn() -> DockLayout),
    ] {
        for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for seed in [1u64, 7, 42, 2026] {
                let mut rng = XorShift64(seed);
                let mut ds = Dockspace::from_layout(builder(), DockPolicy::default()).unwrap();
                let mut clock_ms = 0u64;

                for step in 0..60 {
                    clock_ms += 150;
                    let solved = ds.solve(MAIN_SURFACE, bounds(), dir, &metrics).unwrap();
                    let all_tabs: Vec<_> = solved.all_tabs().collect();
                    let action = rng.pick(9);
                    match action {
                        0 if !all_tabs.is_empty() => {
                            // Split a random tab (Item or Layout) in a random direction.
                            let tabs = all_tabs[rng.pick(all_tabs.len())];
                            if !tabs.members.is_empty() {
                                let key = tabs.members[rng.pick(tabs.members.len())].key;
                                let zone = [
                                    DropZone::Left,
                                    DropZone::Right,
                                    DropZone::Top,
                                    DropZone::Bottom,
                                ][rng.pick(4)];
                                let _ = ds.split_tab(tabs.node, key, zone);
                            }
                        }
                        1 if !all_tabs.is_empty() => {
                            // Interactive drag of a random tab (Item or Layout) onto a random point.
                            let tabs = all_tabs[rng.pick(all_tabs.len())];
                            if !tabs.members.is_empty() {
                                let key = tabs.members[rng.pick(tabs.members.len())].key;
                                let src = DragSource::Tab {
                                    tabs: tabs.node,
                                    key,
                                };
                                if ds
                                    .begin_drag(src, LogicalPoint::ZERO, Some((320.0, 220.0)))
                                    .is_ok()
                                {
                                    let x = (rng.pick(1240) + 20) as f64;
                                    let y = (rng.pick(760) + 20) as f64;
                                    let shift = rng.pick(5) == 0;
                                    let alt = rng.pick(6) == 0;
                                    let _ = ds.update_drag(
                                        &DragUpdate {
                                            over_own_chrome: false,
                                            surface: Some(MAIN_SURFACE),
                                            local_pos: LogicalPoint::new(x, y).ok(),
                                            surface_bounds: Some(bounds()),
                                            direction: dir,
                                            tab_slot: None,
                                            modifiers: DragModifiers {
                                                suppress_docking: shift,
                                                preserve_group_as_layout_tab: alt,
                                            },
                                            now: Duration::from_millis(clock_ms),
                                            #[cfg(feature = "multiview")]
                                            desktop: None,
                                        },
                                        &metrics,
                                    );
                                    let _ = ds.commit_drag();
                                }
                            }
                        }
                        2 if !all_tabs.is_empty() => {
                            // Dock a random tab to an outer root edge.
                            let tabs = all_tabs[rng.pick(all_tabs.len())];
                            if !tabs.members.is_empty() {
                                let key = tabs.members[rng.pick(tabs.members.len())].key;
                                let side = [
                                    DockSide::Left,
                                    DockSide::Right,
                                    DockSide::Top,
                                    DockSide::Bottom,
                                ][rng.pick(4)];
                                let _ = ds.dock_source_at_root_edge(
                                    DragSource::Tab {
                                        tabs: tabs.node,
                                        key,
                                    },
                                    MAIN_ROOT,
                                    side,
                                );
                            }
                        }
                        3 if !all_tabs.is_empty() => {
                            // Float or pop out a random tab.
                            let tabs = all_tabs[rng.pick(all_tabs.len())];
                            if !tabs.members.is_empty() {
                                let key = tabs.members[rng.pick(tabs.members.len())].key;
                                let src = DragSource::Tab {
                                    tabs: tabs.node,
                                    key,
                                };
                                if rng.pick(2) == 0 {
                                    let _ = ds.float_source(
                                        src,
                                        MAIN_SURFACE,
                                        LogicalRect::new(80.0, 80.0, 340.0, 220.0).unwrap(),
                                        None,
                                    );
                                } else {
                                    let _ = ds.pop_out(src, None, None);
                                }
                            }
                        }
                        4 if !solved.contained.is_empty() => {
                            // Dock back a random contained floating window (either auto or onto a split).
                            let fl = &solved.contained[rng.pick(solved.contained.len())];
                            let target = if rng.pick(2) == 0 && !all_tabs.is_empty() {
                                let t = all_tabs[rng.pick(all_tabs.len())];
                                let z = [
                                    DropZone::Center,
                                    DropZone::Left,
                                    DropZone::Right,
                                    DropZone::Top,
                                    DropZone::Bottom,
                                ][rng.pick(5)];
                                Some((t.node, z))
                            } else {
                                None
                            };
                            let _ = ds.dock_floating_back(MAIN_SURFACE, fl.id, target);
                        }
                        5 => {
                            // Dock back any open pop-out surface.
                            if let Some(pop) = ds
                                .surfaces()
                                .into_iter()
                                .find(|&s| ds.surface_kind(s) == Some(SurfaceKind::PopOut))
                            {
                                let _ = ds.dock_back_to_primary(pop);
                            }
                        }
                        6 => {
                            // Toggle zoom or edge dock.
                            if ds.can_unzoom(MAIN_SURFACE) {
                                let _ = ds.unzoom(MAIN_SURFACE);
                            } else if !all_tabs.is_empty() {
                                let t = all_tabs[rng.pick(all_tabs.len())];
                                let _ = ds.zoom(MAIN_SURFACE, ZoomTarget::Node(t.node));
                            }
                        }
                        8 if !all_tabs.is_empty() => {
                            let tabs = all_tabs[rng.pick(all_tabs.len())];
                            if let Some(item) = tabs.selected.and_then(TabKey::item) {
                                let _ = ds.request_close(CloseScope::Item(item));
                            }
                        }
                        _ => {
                            let side = [DockSide::Left, DockSide::Bottom][rng.pick(2)];
                            let _ = ds.toggle_edge_dock(MAIN_SURFACE, side);
                        }
                    }

                    let _ = ds.drain_events();
                    let _ = ds.drain_effects();
                    assert_all_items_operable(
                        &ds,
                        dir,
                        &format!("{name}/{dir:?}/seed={seed}/step={step}/act={action}"),
                    );
                }

                #[cfg(feature = "serde")]
                {
                    let mut keys = ItemKeyMap::new();
                    for item in ds.all_items() {
                        keys.bind(item, ExternalKey::new(format!("k-{}", item.get())))
                            .unwrap();
                    }
                    let doc = ds.save_document(&keys, None).unwrap();
                    let json = doc.to_json().unwrap();
                    let parsed = DockDocument::from_json(&json).unwrap();
                    ds.load_document(parsed, &mut keys, |_| true).unwrap();
                    assert_all_items_operable(
                        &ds,
                        dir,
                        &format!("{name}/{dir:?}/seed={seed}/post-reload"),
                    );
                }
            }
        }
    }
}
