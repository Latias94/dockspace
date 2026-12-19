use std::time::Duration;

use dockspace::*;

const FIRST: ItemId = ItemId::const_new::<1>();
const SECOND: ItemId = ItemId::const_new::<2>();
const OTHER_BRANCH: ItemId = ItemId::const_new::<3>();
const SOURCE: ItemId = ItemId::const_new::<4>();
const DRAWER_ITEM: ItemId = ItemId::const_new::<5>();
const DRAWER_ROOT: RootId = RootId::const_new::<9>();
const START: Duration = Duration::from_millis(100);
const DWELL: Duration = Duration::from_millis(200);

fn bounds() -> LogicalRect {
    LogicalRect::new(0.0, 0.0, 900.0, 600.0).unwrap()
}

fn fixture() -> Dockspace {
    let branch = DockNode::composed_tabs([
        TabDecl::Layout {
            title: "Nested".into(),
            node: Box::new(DockNode::tabs([FIRST, SECOND])),
        },
        OTHER_BRANCH.into(),
    ]);
    let main = DockNode::equal_split(Axis::Horizontal, [branch, DockNode::pane(SOURCE)]).unwrap();
    let mut layout = DockLayout::single(main);
    layout.surfaces[0].edge_docks.push(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(DRAWER_ROOT, DockNode::tabs([DRAWER_ITEM])),
            200.0,
        )
        .with_open(false),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    ds.config_mut().hover_tab_dwell = DWELL;
    ds
}

fn node(ds: &Dockspace, item: ItemId) -> NodeId {
    ds.item_location(item).unwrap().node
}

fn solve(ds: &Dockspace) -> SurfaceLayout {
    ds.solve(
        MAIN_SURFACE,
        bounds(),
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap()
}

#[derive(Clone, Copy, Debug)]
enum DragKind {
    Standard,
    External,
}

impl DragKind {
    const ALL: [Self; 2] = [Self::Standard, Self::External];

    fn begin(self, ds: &mut Dockspace) {
        if let Self::Standard = self {
            ds.begin_drag(DragSource::Pane(node(ds, SOURCE)), LogicalPoint::ZERO, None)
                .unwrap();
        }
    }

    fn observe(
        self,
        ds: &mut Dockspace,
        target: NodeId,
        hovered_tab: Option<TabKey>,
        now: Duration,
    ) -> Option<Duration> {
        let layout = solve(ds);
        let tabs = layout.all_tabs().find(|tabs| tabs.node == target).unwrap();
        let slot = hovered_tab.map(|key| TabDropSlot {
            surface: MAIN_SURFACE,
            tabs_node: target,
            index: tabs.members.iter().position(|tab| tab.key == key).unwrap(),
            hovered_tab: Some(key),
        });
        let point = if slot.is_some() {
            tabs.header_bounds.unwrap().center()
        } else {
            tabs.content_bounds.center()
        };
        match self {
            Self::Standard => {
                let status = ds
                    .update_drag(
                        &DragUpdate {
                            over_own_chrome: false,
                            surface: Some(MAIN_SURFACE),
                            local_pos: Some(point),
                            surface_bounds: Some(bounds()),
                            direction: LayoutDirection::Ltr,
                            tab_slot: slot,
                            modifiers: DragModifiers::default(),
                            now,
                            #[cfg(feature = "multiview")]
                            desktop: None,
                        },
                        &DefaultMetrics,
                    )
                    .unwrap();
                match slot {
                    Some(slot) => assert_eq!(
                        status.target,
                        Some(DragTarget::TabGap {
                            surface: MAIN_SURFACE,
                            tabs_node: target,
                            index: slot.index,
                        })
                    ),
                    None => assert_eq!(
                        status.target,
                        Some(DragTarget::Node {
                            surface: MAIN_SURFACE,
                            node: target,
                            zone: DropZone::Center,
                        })
                    ),
                }
                status.next_timer
            }
            Self::External => {
                let preview = ds
                    .update_external_drag(
                        MAIN_SURFACE,
                        point,
                        bounds(),
                        LayoutDirection::Ltr,
                        slot,
                        &DefaultMetrics,
                        now,
                    )
                    .unwrap();
                assert_eq!(
                    preview.target,
                    Some(ExternalDropTarget {
                        surface: MAIN_SURFACE,
                        node: Some(target),
                        root: None,
                        zone: DropZone::Center,
                        tab_index: slot.map(|slot| slot.index),
                    })
                );
                assert_eq!(preview.overlay, solve(ds).overlay.unwrap());
                preview.next_timer
            }
        }
    }

    fn assert_invalidated(self, ds: &Dockspace) {
        assert_eq!(ds.next_timer_deadline(), None, "{self:?}");
        if let Some(overlay) = solve(ds).overlay {
            assert!(
                !overlay.drop_allowed
                    && overlay.guide_clusters.is_empty()
                    && overlay.drop_preview.is_none()
                    && overlay.tab_gap.is_none()
                    && overlay.floating_preview.is_none()
                    && overlay.hovered_tab_dwell.is_none(),
                "stale {self:?} overlay: {overlay:?}"
            );
        }
        let mut release = ds.clone();
        match self {
            Self::Standard => {
                assert!(ds.is_dragging());
                assert_eq!(release.commit_drag().unwrap(), DragCommitOutcome::NoOp);
            }
            Self::External => assert_eq!(release.clear_external_drag(), None),
        }
    }
}

fn assert_branch_switch_invalidates_gap(drag: DragKind) {
    let mut ds = fixture();
    let outer = node(&ds, OTHER_BRANCH);
    let nested = node(&ds, FIRST);
    drag.begin(&mut ds);
    assert_eq!(
        drag.observe(&mut ds, nested, Some(SECOND.into()), START),
        Some(START + DWELL)
    );

    assert!(ds.select_tab(outer, OTHER_BRANCH.into()).unwrap());
    drag.assert_invalidated(&ds);
    assert!(ds.select_tab(outer, TabKey::Layout(nested)).unwrap());
    drag.assert_invalidated(&ds);
    assert!(!ds.poll_timers(START + DWELL));
    assert!(ds.item_location(FIRST).unwrap().active);
}

#[test]
fn selecting_another_branch_invalidates_the_standard_tab_gap() {
    assert_branch_switch_invalidates_gap(DragKind::Standard);
}

#[test]
fn selecting_another_branch_invalidates_the_external_tab_gap() {
    assert_branch_switch_invalidates_gap(DragKind::External);
}

#[test]
fn selecting_another_branch_invalidates_the_nested_content_guide() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let outer = node(&ds, OTHER_BRANCH);
        let nested = node(&ds, FIRST);
        drag.begin(&mut ds);
        assert_eq!(drag.observe(&mut ds, nested, None, START), None);
        assert!(solve(&ds).overlay.unwrap().drop_preview.is_some());

        assert!(ds.select_tab(outer, OTHER_BRANCH.into()).unwrap());
        drag.assert_invalidated(&ds);
    }
}

#[test]
fn selecting_a_tab_that_hides_its_header_invalidates_the_gap() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let nested = node(&ds, FIRST);
        ds.policy_mut().item_rules.insert(
            SECOND,
            ItemPolicyRule::default().with_tab_bar_visibility(TabBarVisibility::Hidden),
        );
        drag.begin(&mut ds);
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START),
            Some(START + DWELL)
        );

        assert!(ds.select_tab(nested, SECOND.into()).unwrap());
        assert!(ds.item_location(SECOND).unwrap().active);
        drag.assert_invalidated(&ds);
    }
}

#[test]
fn hiding_and_showing_tabs_require_fresh_pointer_observations() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let nested = node(&ds, FIRST);
        drag.begin(&mut ds);
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START),
            Some(START + DWELL)
        );

        assert!(ds.set_item_visibility(SECOND, false).unwrap());
        drag.assert_invalidated(&ds);
        assert_eq!(drag.observe(&mut ds, nested, None, START), None);
        assert!(ds.set_item_visibility(FIRST, false).unwrap());
        assert!(ds.item_location(OTHER_BRANCH).unwrap().active);
        drag.assert_invalidated(&ds);

        assert!(ds.set_item_visibility(FIRST, true).unwrap());
        assert!(ds.set_item_visibility(SECOND, true).unwrap());
        ds.select_tab(node(&ds, OTHER_BRANCH), TabKey::Layout(nested))
            .unwrap();
        drag.assert_invalidated(&ds);
        assert!(!ds.poll_timers(START + DWELL));
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START + DWELL),
            Some(START + DWELL * 2)
        );
    }
}

#[test]
fn hiding_the_dragged_payload_cancels_the_standard_drag() {
    let mut ds = fixture();
    let nested = node(&ds, FIRST);
    DragKind::Standard.begin(&mut ds);
    assert_eq!(
        DragKind::Standard.observe(&mut ds, nested, Some(SECOND.into()), START),
        Some(START + DWELL)
    );
    assert!(ds.set_item_visibility(SOURCE, false).unwrap());
    assert!(!ds.is_dragging());
    assert_eq!(ds.next_timer_deadline(), None);
    assert!(solve(&ds).overlay.is_none());
}

#[test]
fn zoom_and_unzoom_invalidate_a_hover_even_when_the_tab_stays_reachable() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let nested = node(&ds, FIRST);
        drag.begin(&mut ds);
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START),
            Some(START + DWELL)
        );

        ds.zoom(MAIN_SURFACE, ZoomTarget::Node(nested)).unwrap();
        drag.assert_invalidated(&ds);
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START + DWELL / 2),
            Some(START + DWELL + DWELL / 2)
        );
        assert!(ds.unzoom(MAIN_SURFACE).unwrap());
        drag.assert_invalidated(&ds);
        assert!(!ds.poll_timers(START + DWELL * 2));
        assert!(ds.item_location(FIRST).unwrap().active);
    }
}

#[test]
fn dwell_can_open_a_layout_tab_and_the_drag_can_continue_into_it() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let outer = node(&ds, OTHER_BRANCH);
        let nested = node(&ds, FIRST);
        ds.select_tab(outer, OTHER_BRANCH.into()).unwrap();
        ds.drain_effects();
        drag.begin(&mut ds);
        assert_eq!(
            drag.observe(&mut ds, outer, Some(TabKey::Layout(nested)), START),
            Some(START + DWELL)
        );

        assert!(ds.poll_timers(START + DWELL));
        assert!(ds.item_location(FIRST).unwrap().active);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        let overlay = solve(&ds).overlay.unwrap();
        assert_eq!(overlay.tab_gap.unwrap().tabs_node, outer);
        assert_eq!(overlay.hovered_tab_dwell, None);
        assert_eq!(drag.observe(&mut ds, nested, None, START + DWELL), None);
        match drag {
            DragKind::Standard => {
                assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
                assert_eq!(node(&ds, SOURCE), nested);
            }
            DragKind::External => assert_eq!(ds.clear_external_drag().unwrap().node, Some(nested)),
        }
    }
}

#[test]
fn armed_dwell_progress_and_expiry_use_the_same_interval_after_config_changes() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let nested = node(&ds, FIRST);
        let deadline = START + DWELL;
        let halfway = START + DWELL / 2;
        drag.begin(&mut ds);
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START),
            Some(deadline)
        );

        ds.config_mut().hover_tab_dwell = DWELL / 4;
        assert!(!ds.poll_timers(halfway));
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), halfway),
            Some(deadline)
        );
        assert_eq!(ds.next_timer_deadline(), Some(deadline));
        assert_eq!(
            solve(&ds).overlay.unwrap().hovered_tab_dwell,
            Some(TabDwellIndicator {
                tabs_node: nested,
                tab: SECOND.into(),
                progress: 0.5,
            }),
            "{drag:?} indicator must use the armed deadline"
        );
        assert!(!ds.poll_timers(deadline.saturating_sub(Duration::from_millis(1))));
        assert!(ds.poll_timers(deadline));
        assert!(ds.item_location(SECOND).unwrap().active);
        assert_eq!(ds.next_timer_deadline(), None);

        assert_eq!(
            drag.observe(&mut ds, nested, Some(FIRST.into()), deadline),
            Some(deadline + DWELL / 4)
        );
    }
}

fn assert_focus(ds: &mut Dockspace, item: ItemId) {
    let loc = ds.item_location(item).unwrap();
    assert!(loc.visible && loc.active);
    assert!(solve(ds).all_panes().any(|pane| pane.item == item));
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item,
        }]
    );
}

#[test]
fn extending_dwell_does_not_move_an_already_armed_deadline() {
    for drag in DragKind::ALL {
        let mut ds = fixture();
        let nested = node(&ds, FIRST);
        drag.begin(&mut ds);
        let deadline = START + DWELL;
        assert_eq!(
            drag.observe(&mut ds, nested, Some(SECOND.into()), START),
            Some(deadline)
        );
        ds.config_mut().hover_tab_dwell = DWELL * 3;
        assert!(!ds.poll_timers(START + DWELL / 2));
        assert_eq!(
            solve(&ds)
                .overlay
                .unwrap()
                .hovered_tab_dwell
                .unwrap()
                .progress
                .to_bits(),
            0.5_f32.to_bits()
        );
        assert_eq!(ds.next_timer_deadline(), Some(deadline));
        assert!(ds.poll_timers(deadline));
        assert!(ds.item_location(SECOND).unwrap().active);

        ds.config_mut().hover_tab_dwell = Duration::ZERO;
        assert_eq!(
            drag.observe(&mut ds, nested, Some(FIRST.into()), deadline),
            Some(deadline)
        );
        assert_eq!(
            solve(&ds)
                .overlay
                .unwrap()
                .hovered_tab_dwell
                .unwrap()
                .progress
                .to_bits(),
            1.0_f32.to_bits()
        );
        assert!(ds.poll_timers(deadline));
        assert!(ds.item_location(FIRST).unwrap().active);
    }
}

#[test]
fn activate_item_clears_blocking_item_node_and_root_zoom() {
    let initial = fixture();
    for (target, item) in [
        (ZoomTarget::Item(FIRST), SECOND),
        (ZoomTarget::Node(node(&initial, FIRST)), SOURCE),
        (ZoomTarget::Root(MAIN_ROOT), DRAWER_ITEM),
    ] {
        let mut ds = initial.clone();
        ds.zoom(MAIN_SURFACE, target).unwrap();
        ds.drain_events();
        let version = ds.version();
        assert!(!ds.item_location(item).unwrap().active);

        assert!(ds.activate_item(item).unwrap(), "{target:?}");
        assert_eq!(ds.zoomed(MAIN_SURFACE), None, "{target:?}");
        assert_eq!(ds.version(), version + 1);
        assert_eq!(
            ds.drain_events(),
            [
                DockEvent::ZoomChanged {
                    surface: MAIN_SURFACE,
                    target: None,
                },
                DockEvent::ItemActivated { item },
                DockEvent::LayoutChanged {
                    version: version + 1,
                },
            ]
        );
        assert_focus(&mut ds, item);
    }
}

#[test]
fn reveal_and_activate_item_clears_blocking_item_node_and_root_zoom() {
    let initial = fixture();
    for (target, item) in [
        (ZoomTarget::Item(FIRST), SECOND),
        (ZoomTarget::Node(node(&initial, FIRST)), OTHER_BRANCH),
        (ZoomTarget::Root(MAIN_ROOT), DRAWER_ITEM),
    ] {
        let mut ds = initial.clone();
        assert!(ds.set_item_visibility(item, false).unwrap());
        ds.zoom(MAIN_SURFACE, target).unwrap();

        assert!(ds.reveal_and_activate_item(item).unwrap());
        assert_eq!(ds.zoomed(MAIN_SURFACE), None, "{target:?}");
        if item == DRAWER_ITEM {
            assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
        }
        assert_focus(&mut ds, item);
    }
}

#[test]
fn both_activation_commands_keep_zoom_that_can_present_the_item() {
    let initial = fixture();
    for (target, item) in [
        (ZoomTarget::Item(FIRST), FIRST),
        (ZoomTarget::Node(node(&initial, FIRST)), SECOND),
        (ZoomTarget::Root(MAIN_ROOT), SECOND),
    ] {
        let mut ds = initial.clone();
        ds.zoom(MAIN_SURFACE, target).unwrap();
        assert_eq!(ds.activate_item(item).unwrap(), item != FIRST);
        assert_eq!(ds.zoomed(MAIN_SURFACE), Some(target));
        assert_focus(&mut ds, item);

        if item != FIRST {
            assert!(ds.set_item_visibility(item, false).unwrap());
        }
        assert_eq!(ds.reveal_and_activate_item(item).unwrap(), item != FIRST);
        assert_eq!(ds.zoomed(MAIN_SURFACE), Some(target));
        assert_focus(&mut ds, item);
    }
}

#[test]
fn failed_activation_and_selection_outside_zoom_do_not_request_focus() {
    let mut ds = fixture();
    ds.set_item_visibility(DRAWER_ITEM, false).unwrap();
    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(FIRST)).unwrap();
    let version = ds.version();

    assert_eq!(
        ds.activate_item(DRAWER_ITEM),
        Err(DockError::ItemHidden(DRAWER_ITEM))
    );
    let unknown = ItemId::const_new::<99>();
    assert_eq!(
        ds.reveal_and_activate_item(unknown),
        Err(DockError::UnknownItem(unknown))
    );
    assert_eq!(ds.version(), version);
    assert!(ds.select_tab(node(&ds, SECOND), SECOND.into()).unwrap());
    assert_eq!(ds.zoomed(MAIN_SURFACE), Some(ZoomTarget::Item(FIRST)));
    assert!(!ds.item_location(SECOND).unwrap().active);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
}

#[test]
fn local_edits_preserve_other_surface_drops_and_discard_stale_splitter_targets() {
    const OTHER: SurfaceId = SurfaceId::const_new::<20>();
    const A: ItemId = ItemId::const_new::<21>();
    const B: ItemId = ItemId::const_new::<22>();
    let other = DockSurface::new(
        OTHER,
        DockRoot::new(
            RootId::const_new::<20>(),
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::tabs([A, B]),
                    DockNode::pane(ItemId::const_new::<23>()),
                ],
            )
            .unwrap(),
        ),
    )
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<24>(),
            DockNode::pane(ItemId::const_new::<24>()),
        ),
        150.0,
    ));
    let mut layout = fixture().to_layout();
    layout.surfaces.push(other);
    for kind in DragKind::ALL {
        let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let other_layout = ds
            .solve_frame(OTHER, bounds(), LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap();
        let splitter = other_layout.main.unwrap().splitters[0].id;
        let rect = LogicalRect::new(200.0, 200.0, 300.0, 200.0).unwrap();
        let lower = ds
            .add_floating_item(ItemId::const_new::<25>(), OTHER, rect, None)
            .unwrap();
        ds.add_floating_item(ItemId::const_new::<26>(), OTHER, rect, None)
            .unwrap();
        let nested = node(&ds, FIRST);
        kind.begin(&mut ds);
        kind.observe(&mut ds, nested, None, START);
        let assert_current = |ds: &Dockspace| {
            assert!(solve(ds).overlay.unwrap().drop_allowed);
            let mut release = ds.clone();
            match kind {
                DragKind::Standard => {
                    assert_eq!(release.commit_drag().unwrap(), DragCommitOutcome::Docked);
                }
                DragKind::External => {
                    assert_eq!(release.clear_external_drag().unwrap().node, Some(nested));
                }
            }
        };
        assert!(ds.bring_floating_to_front(OTHER, lower).unwrap());
        assert_current(&ds);
        assert!(ds.activate_item(B).unwrap());
        assert_current(&ds);
        ds.set_floating_bounds(OTHER, lower, rect.translate(40.0, 0.0).unwrap())
            .unwrap();
        assert_current(&ds);
        ds.set_edge_dock_size(OTHER, DockSide::Left, 175.0).unwrap();
        assert_current(&ds);
        let adjust = |ds: &mut Dockspace, surface, splitter| {
            let before = ds.revision();
            assert!(
                ds.adjust_splitter(
                    surface,
                    splitter,
                    SplitterAdjustment::Delta(20.0),
                    bounds(),
                    LayoutDirection::Ltr,
                    &DefaultMetrics
                )
                .unwrap()
            );
            assert_eq!(ds.geometry_version(), before.geometry + 1);
            assert_eq!(ds.durable_version(), before.durable + 1);
            assert_eq!(ds.z_order_version(), before.z_order);
        };
        adjust(&mut ds, OTHER, splitter);
        assert_current(&ds);
        let local = solve(&ds).main.unwrap().splitters[0].id;
        adjust(&mut ds, MAIN_SURFACE, local);
        kind.assert_invalidated(&ds);
    }
}
