//! Grid compaction and empty-cell docking through the public workspace API.

use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn tabs(id: u64) -> DockNode {
    DockNode::tabs([item(id)])
}

fn fixed(rows: usize, columns: usize) -> GridShape {
    GridShape::Fixed {
        rows: NonZeroUsize::new(rows).unwrap(),
        columns: NonZeroUsize::new(columns).unwrap(),
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn bounds() -> LogicalRect {
    rect(0.0, 0.0, 900.0, 600.0)
}

fn workspace(main: DockNode) -> Dockspace {
    Dockspace::from_layout(DockLayout::single(main), DockPolicy::default()).unwrap()
}

fn main_node(ds: &Dockspace) -> DockNode {
    ds.to_layout().surfaces.remove(0).main.unwrap().node
}

fn node(ds: &Dockspace, id: u64) -> NodeId {
    ds.item_location(item(id)).unwrap().node
}

fn solve(ds: &Dockspace, direction: LayoutDirection) -> SurfaceLayout {
    ds.solve(MAIN_SURFACE, bounds(), direction, &DefaultMetrics)
        .unwrap()
}

fn close_item(ds: &mut Dockspace, id: u64) {
    assert_eq!(
        ds.request_close(CloseScope::Item(item(id))).unwrap(),
        CloseOutcome::Closed {
            items: vec![item(id)],
        }
    );
}

fn update_drag(
    ds: &mut Dockspace,
    point: LogicalPoint,
    direction: LayoutDirection,
) -> Option<DragTarget> {
    ds.update_drag(
        &DragUpdate {
            over_own_chrome: false,
            surface: Some(MAIN_SURFACE),
            local_pos: Some(point),
            surface_bounds: Some(bounds()),
            direction,
            tab_slot: None,
            modifiers: DragModifiers::default(),
            now: Duration::ZERO,
            #[cfg(feature = "multiview")]
            desktop: None,
        },
        &DefaultMetrics,
    )
    .unwrap()
    .target
}

fn center_target(node: NodeId) -> DragTarget {
    DragTarget::Node {
        surface: MAIN_SURFACE,
        node,
        zone: DropZone::Center,
    }
}

#[test]
fn closing_each_fixed_grid_corner_preserves_row_positions_and_weights() {
    let grid = DockNode::grid_with_weights(fixed(2, 2), [1.0, 3.0], [3.0, 1.0], (1..=4).map(tabs))
        .unwrap();
    for removed in 1..=4 {
        let mut ds = workspace(grid.clone());
        assert_eq!(main_node(&ds), grid);
        let before = solve(&ds, LayoutDirection::Ltr).main.unwrap();
        let ids = [1, 2, 3, 4].map(|id| node(&ds, id));

        close_item(&mut ds, removed);

        let full_row = |first| {
            DockNode::split(
                Axis::Horizontal,
                [(tabs(first), 0.75), (tabs(first + 1), 0.25)],
            )
            .unwrap()
        };
        let (top, bottom, expanded) = match removed {
            1 => (tabs(2), full_row(3), 2),
            2 => (tabs(1), full_row(3), 1),
            3 => (full_row(1), tabs(4), 4),
            4 => (full_row(1), tabs(3), 3),
            _ => unreachable!(),
        };
        assert_eq!(
            main_node(&ds),
            DockNode::split(Axis::Vertical, [(top, 0.25), (bottom, 0.75)]).unwrap(),
            "removed item {removed}"
        );
        let after = solve(&ds, LayoutDirection::Ltr).main.unwrap();
        for (index, old_node) in ids.into_iter().enumerate() {
            let id = index as u64 + 1;
            if id == removed {
                continue;
            }
            assert_eq!(node(&ds, id), old_node);
            let old_bounds = before.node_bounds[&old_node];
            let expected = if id == expanded {
                rect(
                    bounds().x(),
                    old_bounds.y(),
                    bounds().width(),
                    old_bounds.height(),
                )
            } else {
                old_bounds
            };
            assert_eq!(
                after.node_bounds[&old_node], expected,
                "item {id}, removed {removed}"
            );
        }
    }
}

#[test]
fn removing_a_whole_grid_track_keeps_shared_tracks_and_the_four_way_junction() {
    for (shape, row_weights, col_weights, removed) in [
        (fixed(3, 2), vec![1.0, 9.0, 3.0], vec![3.0, 1.0], [3, 4]),
        (fixed(2, 3), vec![1.0, 3.0], vec![3.0, 9.0, 1.0], [2, 5]),
    ] {
        // Empty central anchors survive a root close, allowing both cells of a track to
        // be removed in a single command.
        let children = (1..=6).map(|id| match id {
            id if id == removed[0] => DockNode::pane(item(id)),
            id if id == removed[1] => tabs(id),
            _ => DockNode::central_tabs([]),
        });
        let mut ds = workspace(
            DockNode::grid_with_weights(shape, row_weights, col_weights, children).unwrap(),
        );
        let before = solve(&ds, LayoutDirection::Ltr).main.unwrap();
        let grid = *before.grid_shapes.keys().next().unwrap();
        let kept: Vec<_> = before
            .tabs
            .iter()
            .filter(|tabs| tabs.is_central)
            .map(|tabs| tabs.node)
            .collect();
        assert_eq!(
            ds.request_close(CloseScope::Root(MAIN_ROOT)).unwrap(),
            CloseOutcome::Closed {
                items: removed.map(item).to_vec()
            }
        );
        assert_eq!(
            main_node(&ds),
            DockNode::grid_with_weights(
                fixed(2, 2),
                [0.25, 0.75],
                [0.75, 0.25],
                [(); 4].map(|()| DockNode::central_tabs([]))
            )
            .unwrap(),
        );
        let solved = solve(&ds, LayoutDirection::Ltr).main.unwrap();
        assert_eq!(
            solved.grid_shapes[&grid],
            ResolvedGridShape {
                rows: 2,
                columns: 2
            }
        );
        assert_eq!(
            solved.tabs.iter().map(|tabs| tabs.node).collect::<Vec<_>>(),
            kept
        );
        assert_eq!(solved.junctions.len(), 1);
        let junction = &solved.junctions[0];
        assert!(junction.operable && junction.has_horizontal && junction.has_vertical);
        assert_eq!(
            junction.id.arms,
            [Axis::Horizontal, Axis::Vertical].map(|axis| SplitterId::GridTrack {
                node: grid,
                axis,
                index: 0
            })
        );
    }
}

#[test]
fn grids_unwrap_the_last_child_after_a_close_or_detach() {
    for shape in [fixed(1, 2), GridShape::Auto] {
        let original = workspace(DockNode::grid(shape, [tabs(1), tabs(2)]).unwrap());
        let survivor = node(&original, 2);
        for detach in [false, true] {
            let mut ds = original.clone();
            if detach {
                ds.float_source(
                    DragSource::Tabs(node(&ds, 1)),
                    MAIN_SURFACE,
                    rect(30.0, 30.0, 320.0, 220.0),
                    None,
                )
                .unwrap();
            } else {
                close_item(&mut ds, 1);
            }
            assert_eq!(main_node(&ds), tabs(2));
            assert_eq!(node(&ds, 2), survivor);
            close_item(&mut ds, 2);
            assert!(ds.to_layout().surfaces[0].main.is_none());
        }
    }
}

#[test]
fn empty_central_anchor_keeps_its_grid_slot_and_survives_unwrapping() {
    let mut ds = workspace(
        DockNode::grid(
            fixed(2, 2),
            [tabs(1), tabs(2), tabs(3), DockNode::central_tabs([item(4)])],
        )
        .unwrap(),
    );
    let central = node(&ds, 4);
    close_item(&mut ds, 4);
    assert_eq!(
        main_node(&ds),
        DockNode::grid(
            fixed(2, 2),
            [tabs(1), tabs(2), tabs(3), DockNode::central_tabs([])]
        )
        .unwrap()
    );
    for id in 1..=3 {
        close_item(&mut ds, id);
    }
    assert_eq!(main_node(&ds), DockNode::central_tabs([]));
    assert!(
        solve(&ds, LayoutDirection::Ltr)
            .all_tabs()
            .any(|tabs| tabs.node == central && tabs.is_central)
    );
}

#[test]
fn a_compacted_grid_flattens_into_a_same_axis_parent_split() {
    let grid = DockNode::grid_with_weights(fixed(2, 2), [1.0, 1.0], [], (1..=4).map(tabs)).unwrap();
    let mut ds = workspace(DockNode::split(Axis::Vertical, [(tabs(5), 0.5), (grid, 0.5)]).unwrap());
    close_item(&mut ds, 4);
    let top = DockNode::split(Axis::Horizontal, [(tabs(1), 0.5), (tabs(2), 0.5)]).unwrap();
    assert_eq!(
        main_node(&ds),
        DockNode::split(
            Axis::Vertical,
            [(tabs(5), 0.5), (top, 0.25), (tabs(3), 0.25)]
        )
        .unwrap(),
    );
}

#[test]
fn tab_tabs_and_pane_drags_can_dock_into_a_sibling_cell() {
    let tab = |tabs| DragSource::Tab {
        tabs,
        key: item(1).into(),
    };
    for (source_cell, drag_source) in [
        (tabs(1), tab as fn(NodeId) -> DragSource),
        (tabs(1), DragSource::Tabs),
        (DockNode::pane(item(1)), DragSource::Pane),
    ] {
        let mut ds = workspace(
            DockNode::grid(fixed(2, 2), [source_cell, tabs(2), tabs(3), tabs(4)]).unwrap(),
        );
        ds.policy_mut().allow_split = false;
        let direction = LayoutDirection::Ltr;
        let target = node(&ds, 2);
        let bottom = [node(&ds, 3), node(&ds, 4)];
        let before = solve(&ds, direction).main.unwrap();
        let target_cell = before.node_bounds[&target];
        let source = drag_source(node(&ds, 1));
        ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
        assert_eq!(
            update_drag(&mut ds, target_cell.center(), direction),
            Some(center_target(target)),
            "{source:?}"
        );
        assert_eq!(
            ds.commit_drag(),
            Ok(DragCommitOutcome::Docked),
            "{source:?}"
        );
        assert_eq!(node(&ds, 1), target);
        assert_eq!(node(&ds, 2), target);
        assert_eq!([node(&ds, 3), node(&ds, 4)], bottom);
        assert_eq!(ds.items_in_node(target), [item(2), item(1)]);
        let after = solve(&ds, direction).main.unwrap();
        assert!(after.grid_shapes.is_empty());
        assert_eq!(
            after.node_bounds[&target],
            rect(0.0, 0.0, bounds().width(), target_cell.height())
        );
        for sibling in bottom {
            assert_eq!(after.node_bounds[&sibling], before.node_bounds[&sibling]);
        }
    }
}

fn auto_grid(count: u64) -> DockNode {
    DockNode::grid(
        GridShape::Auto,
        (1..=count).map(|id| DockNode::pane(item(id))),
    )
    .unwrap()
}

fn tail_bounds(solved: &SolvedTree, top_edge: NodeId, row_neighbor: NodeId) -> LogicalRect {
    let col = solved.node_bounds[&top_edge];
    let row = solved.node_bounds[&row_neighbor];
    rect(col.x(), row.y(), col.width(), row.height())
}

fn assert_empty_cell_preview(overlay: &SolvedOverlay, grid: NodeId, cell: LogicalRect) {
    assert!(overlay.drop_allowed);
    assert_eq!(overlay.drop_preview, Some(cell));
    let guide = overlay
        .guide_clusters
        .iter()
        .find(|guide| guide.scope == GuideClusterScope::LocalNode(grid))
        .unwrap();
    let mut enabled = guide.buttons.iter().filter(|button| button.enabled);
    let center = enabled.next().unwrap();
    assert_eq!(center.zone, DropZone::Center);
    assert_eq!(center.preview_bounds, cell);
    assert!(center.active);
    assert!(enabled.next().is_none());
}

#[test]
fn auto_grid_empty_tail_accepts_internal_tabs_and_external_data() {
    for (count, columns) in [(3, 2), (5, 3)] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let mut ds = workspace(auto_grid(count));
            ds.policy_mut().allow_tab_merge = false;
            let source_item = item(9);
            let float = ds
                .add_floating_item(
                    source_item,
                    MAIN_SURFACE,
                    rect(32.0, 40.0, 320.0, 220.0),
                    None,
                )
                .unwrap();
            let before = solve(&ds, direction).main.unwrap();
            let (&grid, &shape) = before.grid_shapes.iter().next().unwrap();
            assert_eq!(shape, ResolvedGridShape { rows: 2, columns });
            let cell = tail_bounds(&before, node(&ds, columns as u64), node(&ds, count));
            let point =
                LogicalPoint::new(cell.x() + cell.width() * 0.95, cell.center().y()).unwrap();

            let external = ds
                .update_external_drag(
                    MAIN_SURFACE,
                    point,
                    bounds(),
                    direction,
                    None,
                    &DefaultMetrics,
                    Duration::ZERO,
                )
                .unwrap();
            assert_eq!(
                external.target,
                Some(ExternalDropTarget {
                    surface: MAIN_SURFACE,
                    node: Some(grid),
                    root: None,
                    zone: DropZone::Center,
                    tab_index: None
                })
            );
            assert_empty_cell_preview(&external.overlay, grid, cell);
            ds.clear_external_drag();

            let source = DragSource::Tab {
                tabs: node(&ds, 9),
                key: source_item.into(),
            };
            ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
            assert_eq!(
                update_drag(&mut ds, point, direction),
                Some(center_target(grid))
            );
            assert_empty_cell_preview(&solve(&ds, direction).overlay.unwrap(), grid, cell);
            assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::Docked));
            assert_eq!(ds.floating_root(MAIN_SURFACE, float), None);
            assert_eq!(
                ds.items_in_node(grid),
                (1..=count)
                    .map(item)
                    .chain([source_item])
                    .collect::<Vec<_>>()
            );
            let after = solve(&ds, direction);
            let inserted = after
                .all_tabs()
                .find(|tabs| tabs.selected == Some(source_item.into()))
                .unwrap();
            assert!(inserted.header_bounds.is_some());
            assert_eq!(inserted.bounds, cell);
        }
    }
}

#[test]
fn auto_grid_tail_docking_rechecks_affinity_and_rejects_the_grid_as_its_own_source() {
    let mut ds = workspace(auto_grid(3));
    ds.add_floating_item(item(9), MAIN_SURFACE, rect(25.0, 25.0, 300.0, 200.0), None)
        .unwrap();
    let direction = LayoutDirection::Ltr;
    let before = solve(&ds, direction).main.unwrap();
    let grid = *before.grid_shapes.keys().next().unwrap();
    let point = tail_bounds(&before, node(&ds, 2), node(&ds, 3)).center();
    ds.policy_mut().allow_contained_floating = false;
    ds.begin_drag(DragSource::Root(MAIN_ROOT), LogicalPoint::ZERO, None)
        .unwrap();
    assert_eq!(update_drag(&mut ds, point, direction), None);
    ds.cancel_drag();

    let source = DragSource::Tab {
        tabs: node(&ds, 9),
        key: item(9).into(),
    };
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    assert_eq!(
        update_drag(&mut ds, point, direction),
        Some(center_target(grid))
    );
    let policy = ds.policy_mut();
    policy.enforce_class_affinity = true;
    policy.item_rules.insert(
        item(3),
        ItemPolicyRule::default().with_class(DockClassId::new("restricted")),
    );
    policy.item_rules.insert(
        item(9),
        ItemPolicyRule::default().with_class(DockClassId::new("source")),
    );
    let original = ds.to_layout();
    assert!(matches!(
        ds.commit_drag(),
        Err(DockError::PolicyRejected(_))
    ));
    assert_eq!(ds.to_layout(), original);
    assert_eq!(update_drag(&mut ds, point, direction), None);
}

#[test]
fn nested_auto_grid_tail_targets_only_the_visible_part_of_its_cell() {
    struct WideColumns(f64);

    impl LayoutMetrics for WideColumns {
        fn pane_sizing(&self, item: ItemId) -> PaneSizing {
            let width = if item.get() == 2 { 220.0 } else { self.0 };
            PaneSizing::from_minimum(LogicalSize::new(width, 0.0).unwrap())
        }
    }

    let direction = LayoutDirection::Ltr;
    for min_width in [780.0, 950.0] {
        let mut ds = workspace(DockNode::composed_tabs([auto_grid(3).named_tab("Grid")]));
        let metrics = WideColumns(min_width);
        let solved = ds
            .solve(MAIN_SURFACE, bounds(), direction, &metrics)
            .unwrap()
            .main
            .unwrap();
        let grid = *solved.grid_shapes.keys().next().unwrap();
        let tail = tail_bounds(&solved, node(&ds, 2), node(&ds, 3));
        let hover = |ds: &mut Dockspace, point| {
            ds.update_external_drag(
                MAIN_SURFACE,
                point,
                bounds(),
                direction,
                None,
                &metrics,
                Duration::ZERO,
            )
            .unwrap()
        };
        let outside = LogicalPoint::new(tail.max().x() - 1.0, tail.center().y()).unwrap();
        assert!(tail.contains(outside) && !bounds().contains(outside));
        assert_eq!(hover(&mut ds, outside).target, None);
        let visible = tail.intersect(bounds());
        assert_eq!(visible.is_some(), min_width < bounds().width());
        if let Some(visible) = visible {
            let external = hover(&mut ds, visible.center());
            assert_eq!(external.target.unwrap().node, Some(grid));
            assert_empty_cell_preview(&external.overlay, grid, visible);
        }
    }
}

#[test]
fn redundant_adjacent_sibling_and_outer_root_guides_are_disabled_in_ltr_and_rtl() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        // 1. Two-way Horizontal split with a sole-tab non-central right sibling:
        //    dragging item(2) over item(1) must disable LocalNode(left) Right and OuterRoot Right,
        //    including direct button hit, polar gap, and magnetic seam edge, while keeping other zones enabled.
        let mut ds = workspace(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([item(1)]), DockNode::tabs([item(2)])],
            )
            .unwrap(),
        );
        let left_node = node(&ds, 1);
        let right_node = node(&ds, 2);
        let solved = solve(&ds, direction);
        let left_bounds = solved
            .all_tabs()
            .find(|t| t.node == left_node)
            .unwrap()
            .bounds;

        ds.begin_drag(
            DragSource::Tab {
                tabs: right_node,
                key: item(2).into(),
            },
            LogicalPoint::ZERO,
            None,
        )
        .unwrap();
        let _ = update_drag(&mut ds, left_bounds.center(), direction);
        let overlay = solve(&ds, direction).overlay.expect("overlay");
        let local = overlay
            .guide_clusters
            .iter()
            .find(|c| c.scope == GuideClusterScope::LocalNode(left_node))
            .expect("local cluster");
        let center_btn = local
            .buttons
            .iter()
            .find(|b| b.zone == DropZone::Center)
            .expect("center button");
        assert_eq!(
            update_drag(&mut ds, center_btn.bounds.center(), direction),
            Some(center_target(left_node))
        );
        let right_btn = local
            .buttons
            .iter()
            .find(|b| b.zone == DropZone::Right)
            .expect("right button");
        assert!(
            !right_btn.enabled,
            "{direction:?}: redundant adjacent Right button must be disabled"
        );
        for zone in [
            DropZone::Center,
            DropZone::Left,
            DropZone::Top,
            DropZone::Bottom,
        ] {
            assert!(
                local
                    .buttons
                    .iter()
                    .find(|b| b.zone == zone)
                    .is_some_and(|b| b.enabled),
                "{direction:?}: {zone:?} must stay enabled"
            );
        }
        let outer = overlay
            .guide_clusters
            .iter()
            .find(|c| c.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
            .expect("outer cluster");
        let outer_right = outer
            .buttons
            .iter()
            .find(|b| b.zone == DropZone::Right)
            .expect("outer right pill");
        assert!(
            !outer_right.enabled,
            "{direction:?}: redundant OuterRoot Right pill must be disabled"
        );
        for zone in [DropZone::Left, DropZone::Top, DropZone::Bottom] {
            assert!(
                outer
                    .buttons
                    .iter()
                    .find(|b| b.zone == zone)
                    .is_some_and(|b| b.enabled),
                "{direction:?}: outer {zone:?} must stay enabled"
            );
        }

        // Hovering the disabled Right compass button, disabled outer Right pill, or facing seam edge
        // must never dock (no Node/RootEdge target); with contained floating disabled it yields None.
        let seam_x = match direction {
            LayoutDirection::Ltr => left_bounds.max().x() - 4.0,
            LayoutDirection::Rtl => left_bounds.x() + 4.0,
        };
        let seam_point = LogicalPoint::new(seam_x, left_bounds.center().y()).unwrap();
        for probe in [
            right_btn.bounds.center(),
            outer_right.bounds.center(),
            seam_point,
        ] {
            let target = update_drag(&mut ds, probe, direction);
            assert!(
                !matches!(
                    target,
                    Some(DragTarget::Node { .. } | DragTarget::RootEdge { .. })
                ),
                "{direction:?}: redundant guide point {probe:?} unexpectedly docked: {target:?}"
            );
        }
        ds.policy_mut().allow_contained_floating = false;
        for probe in [
            right_btn.bounds.center(),
            outer_right.bounds.center(),
            seam_point,
        ] {
            assert_eq!(update_drag(&mut ds, probe, direction), None);
        }
        ds.policy_mut().allow_contained_floating = true;
        ds.cancel_drag();

        // 2. Dragging the sole tab of a *central* anchor keeps adjacent Left enabled on the right sibling
        //    because the empty central anchor stays behind in the tree.
        let right_bounds = solve(&ds, direction)
            .all_tabs()
            .find(|t| t.node == right_node)
            .unwrap()
            .bounds;
        ds.begin_drag(
            DragSource::Tab {
                tabs: left_node,
                key: item(1).into(),
            },
            LogicalPoint::ZERO,
            None,
        )
        .unwrap();
        let _ = update_drag(&mut ds, right_bounds.center(), direction);
        let central_overlay = solve(&ds, direction).overlay.expect("overlay");
        let right_local = central_overlay
            .guide_clusters
            .iter()
            .find(|c| c.scope == GuideClusterScope::LocalNode(right_node))
            .expect("right local cluster");
        assert!(
            right_local
                .buttons
                .iter()
                .find(|b| b.zone == DropZone::Left)
                .is_some_and(|b| b.enabled),
            "{direction:?}: dragging sole tab of a central anchor leaves anchor behind so Left must stay enabled"
        );
        ds.cancel_drag();

        // 3. Dragging a non-vacated right sibling (2 tabs) or into a perpendicular nested split child
        //    keeps LocalNode Right enabled.
        let mut nested = workspace(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::equal_split(
                        Axis::Vertical,
                        [DockNode::tabs([item(1)]), DockNode::tabs([item(2)])],
                    )
                    .unwrap(),
                    DockNode::tabs([item(3)]),
                ],
            )
            .unwrap(),
        );
        let top_left = node(&nested, 1);
        let right_col = node(&nested, 3);
        let top_left_bounds = solve(&nested, direction)
            .all_tabs()
            .find(|t| t.node == top_left)
            .unwrap()
            .bounds;
        nested
            .begin_drag(
                DragSource::Tab {
                    tabs: right_col,
                    key: item(3).into(),
                },
                LogicalPoint::ZERO,
                None,
            )
            .unwrap();
        let _ = update_drag(&mut nested, top_left_bounds.center(), direction);
        let nested_overlay = solve(&nested, direction).overlay.expect("overlay");
        let top_left_local = nested_overlay
            .guide_clusters
            .iter()
            .find(|c| c.scope == GuideClusterScope::LocalNode(top_left))
            .expect("top-left local cluster");
        assert!(
            top_left_local
                .buttons
                .iter()
                .find(|b| b.zone == DropZone::Right)
                .is_some_and(|b| b.enabled),
            "{direction:?}: nested perpendicular child Right split genuinely changes layout and must stay enabled"
        );
        nested.cancel_drag();
    }
}
