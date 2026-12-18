//! Regression tests for drawer budgeting, pane overflow, and animated track geometry.

use std::num::NonZeroUsize;

use dockspace::*;

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn pane(id: u64) -> DockNode {
    DockNode::pane(item(id))
}

fn rect(width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(17.0, 23.0, width, height).unwrap()
}

fn fixed_grid(rows: usize, columns: usize) -> GridShape {
    GridShape::Fixed {
        rows: NonZeroUsize::new(rows).unwrap(),
        columns: NonZeroUsize::new(columns).unwrap(),
    }
}

fn close_to(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

struct Sizing(fn(ItemId) -> (f64, f64));

impl LayoutMetrics for Sizing {
    fn pane_sizing(&self, id: ItemId) -> PaneSizing {
        let (width, height) = (self.0)(id);
        PaneSizing::from_minimum(LogicalSize::new(width, height).unwrap())
    }
}

fn drawer(side: DockSide, id: u64, extent: f64, min: f64) -> EdgeDockSpec {
    EdgeDockSpec::new(
        side,
        DockRoot::new(RootId::try_from(id).unwrap(), pane(id)),
        extent,
    )
    .with_limits(min, None)
    .with_collapsed_strip(0.0)
    .with_auto_collapse_below_main_min(true)
}

fn workspace(main: DockNode, drawers: impl IntoIterator<Item = EdgeDockSpec>) -> DockLayout {
    let mut surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main));
    surface.edge_docks.extend(drawers);
    DockLayout::new([surface]).unwrap()
}

fn grid_shape(layout: &SurfaceLayout) -> ResolvedGridShape {
    *layout
        .main
        .as_ref()
        .unwrap()
        .grid_shapes
        .values()
        .next()
        .unwrap()
}

fn axis_rect(axis: Axis, extent: f64, cross: f64) -> LogicalRect {
    match axis {
        Axis::Horizontal => rect(extent, cross),
        Axis::Vertical => rect(cross, extent),
    }
}

fn check_auto_grid_drawers(axis: Axis, sides: [DockSide; 2], before: f64, after: f64, narrow: f64) {
    let metrics = Sizing(|id| {
        if id.get() <= 4 {
            (200.0, 250.0)
        } else {
            (0.0, 0.0)
        }
    });
    let metrics = if axis == Axis::Horizontal {
        Sizing(|id| {
            if id.get() <= 4 {
                (200.0, 70.0)
            } else {
                (0.0, 0.0)
            }
        })
    } else {
        metrics
    };
    let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for count in 1..=2 {
            let each = 180.0 / count as f64;
            let ds = Dockspace::from_layout(
                workspace(
                    grid.clone(),
                    sides
                        .into_iter()
                        .zip(10..)
                        .take(count)
                        .map(|(side, id)| drawer(side, id, each, each)),
                ),
                DockPolicy::new(),
            )
            .unwrap();
            for extent in [before, after] {
                let solved = ds
                    .solve(
                        MAIN_SURFACE,
                        axis_rect(axis, extent, 404.0),
                        direction,
                        &metrics,
                    )
                    .unwrap();
                assert!(
                    solved.auto_collapsed_edge_docks.is_empty(),
                    "{axis:?}, {count} drawers, {extent}"
                );
                assert!(solved.edge_docks.iter().all(|dock| dock.open));
                assert_eq!(
                    grid_shape(&solved),
                    ResolvedGridShape {
                        rows: 2,
                        columns: 2
                    }
                );
                close_to(solved.main_bounds.axis_extent(axis), extent - 180.0);
                let pane_min = if axis == Axis::Horizontal {
                    200.0
                } else {
                    250.0
                };
                close_to(
                    match axis {
                        Axis::Horizontal => solved.min_required_size.width(),
                        Axis::Vertical => solved.min_required_size.height(),
                    },
                    2.0 * pane_min + 181.0,
                );
                assert!(!solved.overflowed);
            }

            let solved = ds
                .solve(
                    MAIN_SURFACE,
                    axis_rect(axis, narrow, 404.0),
                    direction,
                    &metrics,
                )
                .unwrap();
            assert_eq!(solved.auto_collapsed_edge_docks, [sides[count - 1]]);
            assert!(ds.is_edge_dock_open(MAIN_SURFACE, sides[count - 1]));
            assert!(!solved.overflowed);
        }
    }
}

#[test]
fn auto_grid_measures_between_horizontal_drawers_before_collapsing() {
    check_auto_grid_drawers(
        Axis::Horizontal,
        [DockSide::Left, DockSide::Right],
        630.0,
        632.0,
        530.0,
    );
}

#[test]
fn auto_grid_measures_between_vertical_drawers_before_collapsing() {
    check_auto_grid_drawers(
        Axis::Vertical,
        [DockSide::Top, DockSide::Bottom],
        718.0,
        720.0,
        630.0,
    );
}

#[test]
fn auto_grid_can_keep_a_drawer_open_between_its_preferred_and_minimum_extents() {
    let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    let ds = Dockspace::from_layout(
        workspace(grid, [drawer(DockSide::Left, 10, 450.0, 0.0)]),
        DockPolicy::new(),
    )
    .unwrap();
    let metrics = Sizing(|id| {
        if id.get() <= 4 {
            (200.0, 180.0)
        } else {
            (0.0, 0.0)
        }
    });
    // With no drawer, 598 × 380 selects three columns and needs 602 pt in width.
    // With the full preferred drawer, 148 × 380 selects one column and needs 723 pt in height.
    // The drawer can stay open at a smaller extent if the main stage uses two columns.
    let bounds = rect(598.0, 380.0);
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics)
        .unwrap();
    assert!(solved.edge_docks[0].open);
    assert!(solved.edge_docks[0].bounds.width() > 0.0);
    assert!(solved.auto_collapsed_edge_docks.is_empty() && !solved.overflowed);
    assert_eq!(
        grid_shape(&solved),
        ResolvedGridShape {
            rows: 2,
            columns: 2
        }
    );
}

#[test]
fn auto_grid_tries_drawer_collapse_when_the_other_axis_overflows() {
    struct GridMinimums(f64, f64);
    impl LayoutMetrics for GridMinimums {
        fn pane_sizing(&self, id: ItemId) -> PaneSizing {
            if id.get() <= 4 {
                PaneSizing::from_minimum(LogicalSize::new(self.0, self.1).unwrap())
            } else {
                PaneSizing::default()
            }
        }
    }
    for (bounds, metrics, sides, drawer_extent) in [
        (
            rect(650.0, 400.0),
            GridMinimums(70.0, 130.0),
            [DockSide::Left, DockSide::Right],
            480.0,
        ),
        (
            rect(500.0, 450.0),
            GridMinimums(200.0, 130.0),
            [DockSide::Top, DockSide::Bottom],
            180.0,
        ),
    ] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for active_sides in [&sides[..1], &sides[1..], &sides[..]] {
                let extent = drawer_extent / active_sides.len() as f64;
                let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
                let ds = Dockspace::from_layout(
                    workspace(
                        grid,
                        active_sides
                            .iter()
                            .copied()
                            .zip(10..)
                            .map(|(side, id)| drawer(side, id, extent, extent)),
                    ),
                    DockPolicy::new(),
                )
                .unwrap();
                let solved = ds.solve(MAIN_SURFACE, bounds, direction, &metrics).unwrap();
                let collapsed = *active_sides.last().unwrap();
                assert_eq!(solved.auto_collapsed_edge_docks, [collapsed]);
                assert!(ds.is_edge_dock_open(MAIN_SURFACE, collapsed));
                assert!(!solved.overflowed, "{active_sides:?}, {direction:?}");
                close_to(
                    solved.main_bounds.axis_extent(collapsed.axis()),
                    bounds.axis_extent(collapsed.axis()) - extent * (active_sides.len() - 1) as f64,
                );
            }
        }
    }
}

#[test]
fn auto_grid_fits_all_four_drawers_before_considering_collapse() {
    let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    let metrics = Sizing(|id| {
        if id.get() <= 4 {
            (200.0, 180.0)
        } else {
            (0.0, 0.0)
        }
    });
    let ds = Dockspace::from_layout(
        workspace(
            grid,
            [
                drawer(DockSide::Left, 10, 290.0, 50.0),
                drawer(DockSide::Right, 11, 290.0, 50.0),
                drawer(DockSide::Top, 12, 120.0, 50.0),
                drawer(DockSide::Bottom, 13, 120.0, 50.0),
            ],
        ),
        DockPolicy::new(),
    )
    .unwrap();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let solved = ds
            .solve(MAIN_SURFACE, rect(698.0, 480.0), direction, &metrics)
            .unwrap();
        assert_eq!(solved.edge_docks.len(), 4);
        assert!(solved.edge_docks.iter().all(|drawer| drawer.open));
        assert_eq!(solved.auto_collapsed_edge_docks, [] as [DockSide; 0]);
        assert!(!solved.overflowed);
        assert_eq!(
            grid_shape(&solved),
            ResolvedGridShape {
                rows: 2,
                columns: 2
            }
        );
        assert!(solved.main_bounds.width() >= 401.0);
        assert!(solved.main_bounds.height() >= 361.0);
    }
}

#[test]
fn changing_auto_grid_shape_cannot_shrink_an_open_drawer_below_its_minimum() {
    let grid = DockNode::grid(GridShape::Auto, (1..=6).map(pane)).unwrap();
    let metrics = Sizing(|id| {
        if id == item(1) || id == item(4) {
            (250.0, 64.0)
        } else {
            (0.0, 0.0)
        }
    });
    // With two columns the wide cells are in separate tracks and require 501 points. When
    // the main area widens to three columns both cells share one track and require only 444.
    for side in [DockSide::Left, DockSide::Right] {
        let ds = Dockspace::from_layout(
            workspace(grid.clone(), [drawer(side, 10, 180.0, 100.0)]),
            DockPolicy::new(),
        )
        .unwrap();
        for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let solved = ds
                .solve(MAIN_SURFACE, rect(580.0, 450.0), dir, &metrics)
                .unwrap();
            assert!(!solved.overflowed);
            assert!(solved.edge_docks[0].open);
            assert!(solved.edge_docks[0].bounds.width() >= 100.0);
            assert_eq!(
                grid_shape(&solved),
                ResolvedGridShape {
                    rows: 2,
                    columns: 3
                }
            );
        }
    }
}

#[test]
fn live_drawer_growth_uses_the_auto_grid_shape_of_the_resize_proposal() {
    let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    let mut ds = Dockspace::from_layout(
        workspace(grid, [drawer(DockSide::Left, 10, 180.0, 140.0)]),
        DockPolicy::new(),
    )
    .unwrap();
    let bounds = rect(626.0, 400.0);
    let dir = LayoutDirection::Ltr;
    let metrics = Sizing(|id| {
        if id.get() <= 4 {
            (200.0, 72.0)
        } else {
            (0.0, 0.0)
        }
    });
    let before = ds.solve(MAIN_SURFACE, bounds, dir, &metrics).unwrap();
    let origin = before.edge_docks[0].resize_handle.unwrap().center();
    ds.begin_edge_dock_resize(MAIN_SURFACE, DockSide::Left, origin, bounds, dir, &metrics)
        .unwrap();
    let pointer = LogicalPoint::new(origin.x() + 40.0, origin.y()).unwrap();
    assert!(ds.update_resize(pointer, &metrics).unwrap());
    let after = ds.solve(MAIN_SURFACE, bounds, dir, &metrics).unwrap();
    close_to(after.edge_docks[0].bounds.width(), 220.0);
    assert_eq!(
        grid_shape(&after),
        ResolvedGridShape {
            rows: 2,
            columns: 2
        }
    );
    assert!(ds.commit_resize().unwrap());
    close_to(
        ds.edge_dock_size(MAIN_SURFACE, DockSide::Left).unwrap(),
        220.0,
    );
}

#[test]
fn resize_shares_the_solver_budget_when_the_opposite_drawer_is_hidden() {
    let pairs = [
        (DockSide::Left, DockSide::Right),
        (DockSide::Top, DockSide::Bottom),
    ];
    let metrics = Sizing(|id| {
        if id == item(1) {
            (400.0, 400.0)
        } else {
            (0.0, 0.0)
        }
    });
    let bounds = rect(700.0, 700.0);
    for (first, second) in pairs {
        for (side, opposite) in [(first, second), (second, first)] {
            for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
                let mut ds = Dockspace::from_layout(
                    workspace(
                        pane(1),
                        [
                            drawer(side, 2, 230.0, 140.0),
                            drawer(opposite, 3, 140.0, 140.0),
                        ],
                    ),
                    DockPolicy::new(),
                )
                .unwrap();
                ds.set_item_visibility(item(3), false).unwrap();
                let solve =
                    |ds: &Dockspace| ds.solve(MAIN_SURFACE, bounds, direction, &metrics).unwrap();
                let before = solve(&ds);
                assert_eq!(before.edge_docks.len(), 1);
                let shown = &before.edge_docks[0];
                close_to(shown.bounds.axis_extent(side.axis()), 230.0);
                let origin = shown.resize_handle.unwrap().center();
                let (dx, dy) = match shown.physical_side {
                    DockSide::Left => (25.0, 0.0),
                    DockSide::Right => (-25.0, 0.0),
                    DockSide::Top => (0.0, 25.0),
                    DockSide::Bottom => (0.0, -25.0),
                };
                let moved = LogicalPoint::new(origin.x() + dx, origin.y() + dy).unwrap();
                ds.begin_edge_dock_resize(MAIN_SURFACE, side, origin, bounds, direction, &metrics)
                    .unwrap();
                assert!(ds.update_resize(moved, &metrics).unwrap());
                close_to(
                    solve(&ds).edge_docks[0].bounds.axis_extent(side.axis()),
                    255.0,
                );
                assert!(ds.commit_resize().unwrap());
                close_to(ds.edge_dock_size(MAIN_SURFACE, side).unwrap(), 255.0);
            }
        }
    }
}

fn clip_solve(node: DockNode) -> SurfaceLayout {
    let ds = Dockspace::from_layout_with_config(
        DockLayout::single(node),
        DockPolicy::new(),
        LayoutConfig {
            overflow_policy: PaneOverflowPolicy::Clip,
            ..LayoutConfig::default()
        },
    )
    .unwrap();
    ds.solve(
        MAIN_SURFACE,
        rect(160.0, 120.0),
        LayoutDirection::Ltr,
        &Sizing(|_| (250.0, 210.0)),
    )
    .unwrap()
}

fn assert_clipped_minimums(solved: &SurfaceLayout, count: usize) {
    let tree = solved.main.as_ref().unwrap();
    assert_eq!(tree.panes.len(), count);
    assert!(solved.overflowed);
    for pane in &tree.panes {
        assert!(pane.layout_bounds.width() >= 250.0);
        assert!(pane.layout_bounds.height() >= 210.0);
        let slot = pane.tabs_node.map_or(tree.node_bounds[&pane.node], |node| {
            tree.tabs
                .iter()
                .find(|tabs| tabs.node == node)
                .unwrap()
                .content_bounds
        });
        assert_eq!(
            pane.clip_bounds,
            pane.layout_bounds.clamp_to(slot.clamp_to(solved.bounds))
        );
    }
}

#[test]
fn clip_preserves_both_minimums_at_root_panes_and_tab_contents() {
    for node in [
        pane(1),
        DockNode::tabs([item(1)]),
        DockNode::composed_tabs([pane(1).named_tab("Pane")]),
    ] {
        assert_clipped_minimums(&clip_solve(node), 1);
    }
}

#[test]
fn clip_preserves_cross_axis_minimums_in_splits_and_both_axes_in_grids() {
    for axis in [Axis::Horizontal, Axis::Vertical] {
        let split = DockNode::equal_split(axis, [pane(1), DockNode::tabs([item(2)])]).unwrap();
        assert_clipped_minimums(&clip_solve(split), 2);
    }
    for grid in [fixed_grid(1, 2), fixed_grid(2, 1)] {
        assert_clipped_minimums(
            &clip_solve(DockNode::grid(grid, [pane(1), DockNode::tabs([item(2)])]).unwrap()),
            2,
        );
    }
}

#[test]
fn clip_preserves_both_content_minimums_when_zoomed() {
    let initial = Dockspace::from_layout_with_config(
        DockLayout::single(DockNode::tabs([item(1), item(2)])),
        DockPolicy::new(),
        LayoutConfig {
            overflow_policy: PaneOverflowPolicy::Clip,
            ..LayoutConfig::default()
        },
    )
    .unwrap();
    for target in [
        ZoomTarget::Item(item(1)),
        ZoomTarget::Node(initial.item_location(item(1)).unwrap().node),
        ZoomTarget::Root(MAIN_ROOT),
    ] {
        let mut ds = initial.clone();
        ds.zoom(MAIN_SURFACE, target).unwrap();
        let solved = ds
            .solve(
                MAIN_SURFACE,
                rect(160.0, 120.0),
                LayoutDirection::Ltr,
                &Sizing(|_| (250.0, 210.0)),
            )
            .unwrap();
        assert_clipped_minimums(&solved, 1);
    }
}

#[test]
fn nested_extreme_minimums_keep_solver_geometry_finite() {
    for axis in [Axis::Horizontal, Axis::Vertical] {
        let shape = if axis == Axis::Horizontal {
            fixed_grid(1, 2)
        } else {
            fixed_grid(2, 1)
        };
        for count in [2, 3] {
            for policy in [PaneOverflowPolicy::Compress, PaneOverflowPolicy::Clip] {
                let grid = DockNode::grid(shape, [pane(1), pane(2)]).unwrap();
                let split = DockNode::equal_split(
                    axis,
                    [grid].into_iter().chain((3..=count + 1).map(pane)),
                )
                .unwrap();
                let ds = Dockspace::from_layout_with_config(
                    DockLayout::single(split),
                    DockPolicy::new(),
                    LayoutConfig {
                        overflow_policy: policy,
                        ..LayoutConfig::default()
                    },
                )
                .unwrap();
                let metrics = Sizing(|_| (f64::MAX, f64::MAX));
                let solved = ds
                    .solve(
                        MAIN_SURFACE,
                        rect(801.0, 801.0),
                        LayoutDirection::Ltr,
                        &metrics,
                    )
                    .unwrap();
                assert!(solved.overflowed, "{axis:?}, {policy:?}");
                assert_eq!(
                    solved.min_required_size.width().to_bits(),
                    f64::MAX.to_bits()
                );
                assert_eq!(
                    solved.min_required_size.height().to_bits(),
                    f64::MAX.to_bits()
                );
                for pane in solved.all_panes() {
                    assert!(
                        pane.layout_bounds.width().is_finite()
                            && pane.layout_bounds.height().is_finite()
                    );
                    assert_eq!(pane.clip_bounds, pane.clip_bounds.clamp_to(solved.bounds));
                    if policy == PaneOverflowPolicy::Compress {
                        assert!(pane.layout_bounds.axis_extent(axis) > 0.0);
                    }
                }
                if policy == PaneOverflowPolicy::Compress {
                    let first = solved
                        .all_panes()
                        .next()
                        .unwrap()
                        .layout_bounds
                        .axis_extent(axis);
                    let second = solved
                        .all_panes()
                        .nth(1)
                        .unwrap()
                        .layout_bounds
                        .axis_extent(axis);
                    close_to(first, second);
                }
            }
        }
    }
}

#[test]
fn compress_keeps_split_and_grid_dividers_inside_near_zero_viewports() {
    for axis in [Axis::Horizontal, Axis::Vertical] {
        for count in [2usize, 3] {
            let split = DockNode::equal_split(axis, (1..=count as u64).map(pane)).unwrap();
            let shape = if axis == Axis::Horizontal {
                fixed_grid(1, count)
            } else {
                fixed_grid(count, 1)
            };
            let grid = DockNode::grid(shape, (1..=count as u64).map(pane)).unwrap();
            for node in [split, grid] {
                let ds = Dockspace::from_layout_with_config(
                    DockLayout::single(node),
                    DockPolicy::new(),
                    LayoutConfig {
                        splitter_thickness: 6.0,
                        overflow_policy: PaneOverflowPolicy::Compress,
                        ..LayoutConfig::default()
                    },
                )
                .unwrap();
                for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
                    for bounds in [rect(0.0, 0.0), axis_rect(axis, 1.0, 100.0)] {
                        let solved = ds
                            .solve(MAIN_SURFACE, bounds, direction, &DefaultMetrics)
                            .unwrap();
                        assert!(solved.overflowed);
                        assert_eq!(solved.all_splitters().count(), count - 1);
                        for splitter in solved.all_splitters() {
                            assert!(!splitter.operable);
                            for geometry in [
                                splitter.draw_bounds,
                                splitter.hit_bounds,
                                splitter.before_bounds,
                                splitter.after_bounds,
                            ] {
                                assert_eq!(
                                    geometry.clamp_to(bounds),
                                    geometry,
                                    "{axis:?}, {bounds:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(feature = "motion")]
fn motion_frame(millis: u64) -> MotionFrame {
    use std::time::Duration;
    MotionFrame {
        now: Duration::from_millis(millis),
        settings: MotionSettings::default(),
        preference: MotionPreference::Full,
    }
}

#[test]
fn grid_track_geometry_preserves_weight_ratios_at_extreme_scales() {
    for scale in [1.0, 1e-13, f64::from_bits(1), f64::MAX / 4.0] {
        let grid = DockNode::grid_with_weights(
            fixed_grid(2, 2),
            vec![3.0 * scale, 2.0 * scale],
            vec![2.0 * scale, 3.0 * scale],
            (1..=4).map(pane),
        )
        .unwrap();
        let mut ds = Dockspace::from_layout(DockLayout::single(grid), DockPolicy::new()).unwrap();
        let bounds = rect(1001.0, 1001.0);
        for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let solved = ds
                .solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics)
                .unwrap();
            let first = solved.all_panes().find(|p| p.item == item(1)).unwrap();
            close_to(first.layout_bounds.width(), 400.0);
            close_to(first.layout_bounds.height(), 600.0);
            for axis in [Axis::Horizontal, Axis::Vertical] {
                let splitter = solved.all_splitters().find(|s| s.axis == axis).unwrap();
                let original = ds.to_layout();
                let origin = splitter.draw_bounds.center();
                ds.begin_splitter_resize(
                    MAIN_SURFACE,
                    splitter.id,
                    origin,
                    bounds,
                    dir,
                    &DefaultMetrics,
                )
                .unwrap();
                let pointer = match axis {
                    Axis::Horizontal => LogicalPoint::new(origin.x() + 20.0, origin.y()),
                    Axis::Vertical => LogicalPoint::new(origin.x(), origin.y() + 20.0),
                }
                .unwrap();
                assert!(ds.update_resize(pointer, &DefaultMetrics).unwrap());
                assert!(ds.cancel_resize());
                assert_eq!(ds.to_layout(), original);
            }
        }
    }
}

#[cfg(feature = "motion")]
#[test]
fn animated_sparse_grid_keeps_its_true_track_boundaries() {
    for (axis, shape) in [
        (Axis::Horizontal, fixed_grid(1, 3)),
        (Axis::Vertical, fixed_grid(3, 1)),
    ] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let grid = DockNode::grid(shape, [pane(1), pane(2), pane(4)]).unwrap();
            let split = DockNode::equal_split(axis, [grid, pane(3)]).unwrap();
            let mut ds =
                Dockspace::from_layout(DockLayout::single(split), DockPolicy::new()).unwrap();
            ds.set_item_visibility(item(4), false).unwrap();
            let bounds = rect(900.0, 900.0);
            let frame = |ds: &mut Dockspace, ms| {
                ds.solve_frame_animated(
                    MAIN_SURFACE,
                    bounds,
                    direction,
                    &DefaultMetrics,
                    Some(motion_frame(ms)),
                )
                .unwrap()
            };
            let before = frame(&mut ds, 0);
            ds.set_item_visibility(item(3), false).unwrap();
            let start = frame(&mut ds, 16);
            let moving = frame(&mut ds, 64);
            let target = ds
                .solve(MAIN_SURFACE, bounds, direction, &DefaultMetrics)
                .unwrap();
            assert!(start.motion_active && moving.motion_active);
            assert_eq!(
                before
                    .all_splitters()
                    .filter(|s| matches!(s.id, SplitterId::GridTrack { .. }))
                    .count(),
                2
            );
            for initial in before
                .all_splitters()
                .filter(|s| matches!(s.id, SplitterId::GridTrack { .. }))
            {
                let at_start = start
                    .all_splitters()
                    .find(|s| s.id == initial.id)
                    .expect("track must survive motion");
                let during = moving.all_splitters().find(|s| s.id == initial.id).unwrap();
                let end = target.all_splitters().find(|s| s.id == initial.id).unwrap();
                assert_eq!(at_start.draw_bounds, initial.draw_bounds);
                assert!(!during.operable);
                assert_ne!(during.draw_bounds, initial.draw_bounds);
                assert_ne!(during.draw_bounds, end.draw_bounds);
                assert_eq!(
                    during.after_bounds.clamp_to(moving.main_bounds),
                    during.after_bounds
                );
            }
            assert_eq!(frame(&mut ds, 5000), target);
        }
    }
}

#[cfg(feature = "motion")]
#[test]
fn drawer_animation_keeps_the_solved_auto_grid_shape_during_reflow() {
    let grid = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    let mut ds = Dockspace::from_layout(
        workspace(
            grid,
            [drawer(DockSide::Left, 10, 375.0, 140.0).with_open(false)],
        ),
        DockPolicy::new(),
    )
    .unwrap();
    let bounds = rect(900.0, 400.0);
    let dir = LayoutDirection::Ltr;
    let frame = |ds: &mut Dockspace, ms| {
        ds.solve_frame_animated(
            MAIN_SURFACE,
            bounds,
            dir,
            &DefaultMetrics,
            Some(motion_frame(ms)),
        )
        .unwrap()
    };
    assert_eq!(
        grid_shape(&frame(&mut ds, 0)),
        ResolvedGridShape {
            rows: 2,
            columns: 3
        }
    );
    ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, true)
        .unwrap();
    let target = ds
        .solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics)
        .unwrap();
    assert_eq!(
        grid_shape(&target),
        ResolvedGridShape {
            rows: 2,
            columns: 2
        }
    );
    for ms in [16, 64, 128] {
        let animated = frame(&mut ds, ms);
        assert!(animated.motion_active);
        assert_eq!(grid_shape(&animated), grid_shape(&target));
        assert_eq!(
            animated.main.unwrap().splitters.len(),
            target.main.as_ref().unwrap().splitters.len()
        );
    }
    assert_eq!(frame(&mut ds, 5000), target);
}

#[test]
fn custom_floating_title_height_clamps_solve_drag_and_set_bounds_consistently() {
    struct TallTitleMetrics(f64);
    impl LayoutMetrics for TallTitleMetrics {
        fn floating_title_height(
            &self,
            _query: FloatingChromeQuery<'_>,
            _config: &LayoutConfig,
        ) -> f64 {
            self.0
        }
    }
    struct CountingMetrics<'a>(&'a std::cell::Cell<usize>, f64);
    impl LayoutMetrics for CountingMetrics<'_> {
        fn floating_title_height(
            &self,
            _query: FloatingChromeQuery<'_>,
            _config: &LayoutConfig,
        ) -> f64 {
            self.0.set(self.0.get() + 1);
            self.1
        }
    }

    let surface = rect(800.0, 500.0);
    let mut ds = Dockspace::from_layout(DockLayout::single(pane(1)), DockPolicy::new()).unwrap();
    let fl = ds
        .add_floating_item(
            item(2),
            MAIN_SURFACE,
            LogicalRect::new(100.0, 100.0, 260.0, 180.0).unwrap(),
            Some("Tall".into()),
        )
        .unwrap();
    let metrics = TallTitleMetrics(56.0);
    let border = ds.config().floating_border_width;
    let expected_max_y = surface.max().y() - border - 56.0;

    let first = ds
        .solve_frame(MAIN_SURFACE, surface, LayoutDirection::Ltr, &metrics)
        .unwrap();
    assert_eq!(first.contained[0].title_bounds.height(), 56.0);

    // Dragging downward far past the bottom must keep the full 56px title bar reachable.
    ds.begin_floating_move(MAIN_SURFACE, fl, LogicalPoint::new(150.0, 120.0).unwrap())
        .unwrap();
    ds.update_resize(LogicalPoint::new(150.0, 900.0).unwrap(), &metrics)
        .unwrap();
    ds.commit_resize().unwrap();
    let after_move = ds.floating_bounds(MAIN_SURFACE, fl).unwrap();
    close_to(after_move.y(), expected_max_y);

    // Solving the frame preserves that exact y without drifting back to config's 30px default.
    let solved = ds
        .solve_frame(MAIN_SURFACE, surface, LayoutDirection::Ltr, &metrics)
        .unwrap();
    close_to(solved.contained[0].outer_bounds.y(), expected_max_y);
    close_to(
        solved.contained[0].title_bounds.max().y(),
        surface.max().y(),
    );

    // Direct set_floating_bounds uses the cached 56px title height too.
    ds.set_floating_bounds(
        MAIN_SURFACE,
        fl,
        LogicalRect::new(100.0, 900.0, 260.0, 180.0).unwrap(),
    )
    .unwrap();
    let after_set = ds.floating_bounds(MAIN_SURFACE, fl).unwrap();
    close_to(after_set.y(), expected_max_y);

    // P2-2: solve_frame must query floating_title_height exactly once per float.
    let queries = std::cell::Cell::new(0usize);
    ds.solve_frame(
        MAIN_SURFACE,
        surface,
        LayoutDirection::Ltr,
        &CountingMetrics(&queries, 56.0),
    )
    .unwrap();
    assert_eq!(queries.get(), 1);

    // P2-5: cancel_resize must not pollute the cached title height with temporary drag metrics.
    ds.begin_floating_move(MAIN_SURFACE, fl, LogicalPoint::new(150.0, 450.0).unwrap())
        .unwrap();
    ds.update_resize(
        LogicalPoint::new(150.0, 900.0).unwrap(),
        &TallTitleMetrics(80.0),
    )
    .unwrap();
    assert!(ds.cancel_resize());
    ds.set_floating_bounds(
        MAIN_SURFACE,
        fl,
        LogicalRect::new(100.0, 900.0, 260.0, 180.0).unwrap(),
    )
    .unwrap();
    close_to(
        ds.floating_bounds(MAIN_SURFACE, fl).unwrap().y(),
        expected_max_y,
    );

    // P2-1: transitioning from valid 56px to NaN overwrites the stale cache with config default.
    ds.solve_frame(
        MAIN_SURFACE,
        surface,
        LayoutDirection::Ltr,
        &TallTitleMetrics(f64::NAN),
    )
    .unwrap();
    ds.set_floating_bounds(
        MAIN_SURFACE,
        fl,
        LogicalRect::new(100.0, 900.0, 260.0, 180.0).unwrap(),
    )
    .unwrap();
    close_to(
        ds.floating_bounds(MAIN_SURFACE, fl).unwrap().y(),
        surface.max().y() - border - ds.config().floating_title_height,
    );

    // P2-3: config_mut invalidates stale cached title height immediately.
    ds.solve_frame(MAIN_SURFACE, surface, LayoutDirection::Ltr, &metrics)
        .unwrap();
    ds.config_mut().floating_title_height = 80.0;
    ds.set_floating_bounds(
        MAIN_SURFACE,
        fl,
        LogicalRect::new(100.0, 900.0, 260.0, 180.0).unwrap(),
    )
    .unwrap();
    close_to(
        ds.floating_bounds(MAIN_SURFACE, fl).unwrap().y(),
        surface.max().y() - border - 80.0,
    );
}
