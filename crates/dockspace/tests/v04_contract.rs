//! Regression tests for the v0.4 workspace contracts.

use std::num::NonZeroU64;
use std::time::Duration;

use dockspace::*;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const POP_OUT: SurfaceId = SurfaceId::const_new::<10>();
const POP_ROOT: RootId = RootId::const_new::<10>();

fn point(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).unwrap()
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn split_layout() -> DockLayout {
    DockLayout::single(
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(A), DockNode::pane(B)]).unwrap(),
    )
}

fn pop_out_layout() -> DockLayout {
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A, B])),
        ),
        DockSurface::new(POP_OUT, DockRoot::new(POP_ROOT, DockNode::tabs([C]))),
    ])
    .unwrap()
}

#[test]
fn identifiers_convert_without_panicking_on_raw_zero() {
    const NONZERO: NonZeroU64 = A.as_nonzero();
    const ID: ItemId = ItemId::new(NONZERO);
    assert_eq!(ID, MAIN_ROOT.as_nonzero().into());
    assert_eq!(NonZeroU64::from(ID), NONZERO);
    assert_eq!(ItemId::try_from(1), Ok(A));
    assert_eq!(ItemId::try_from(0), Err(ZeroIdError));
    assert_eq!(ItemId::try_new(0), None);
}

#[test]
fn cycle_tab_wraps_visible_members_and_only_emits_for_changes() {
    let layout = DockLayout::single(DockNode::tabs([A, B, C])).with_hidden_items([B]);
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let tabs_node = ds.item_location(A).unwrap().node;
    let version = ds.version();

    assert_eq!(ds.cycle_tab(tabs_node, isize::MIN).unwrap(), Some(A.into()));
    assert_eq!(ds.cycle_tab(tabs_node, 0).unwrap(), Some(A.into()));
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);

    assert_eq!(ds.cycle_tab(tabs_node, -1).unwrap(), Some(C.into()));
    assert_eq!(
        ds.drain_events(),
        [
            DockEvent::TabSelected {
                node: tabs_node,
                tab: C.into()
            },
            DockEvent::LayoutChanged {
                version: version + 1
            },
        ]
    );
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: C
        }]
    );
    assert_eq!(ds.cycle_tab(tabs_node, 3).unwrap(), Some(A.into()));
    ds.set_item_visibility(A, false).unwrap();
    ds.set_item_visibility(C, false).unwrap();
    assert_eq!(ds.cycle_tab(tabs_node, 1).unwrap(), None);
}

#[test]
fn split_tab_docks_beside_its_container_with_one_layout_change_and_focus() {
    for zone in [
        DropZone::Left,
        DropZone::Right,
        DropZone::Top,
        DropZone::Bottom,
    ] {
        let mut ds = Dockspace::from_layout(
            DockLayout::single(DockNode::central_tabs([A, B])),
            DockPolicy::new(),
        )
        .unwrap();
        let tabs_node = ds.item_location(A).unwrap().node;
        let version = ds.version();
        ds.can_split_tab(tabs_node, B.into()).unwrap();
        assert!(ds.split_tab(tabs_node, B.into(), zone).unwrap());
        assert_eq!(ds.item_location(A).unwrap().node, tabs_node);
        assert_ne!(ds.item_location(B).unwrap().node, tabs_node);
        let layout = ds
            .solve(
                MAIN_SURFACE,
                rect(0.0, 0.0, 800.0, 600.0),
                LayoutDirection::Ltr,
                &DefaultMetrics,
            )
            .unwrap();
        let panes: Vec<_> = layout.all_panes().map(|pane| pane.item).collect();
        let side = zone.side().unwrap();
        let before = matches!(side, DockSide::Left | DockSide::Top);
        assert_eq!(panes, if before { [B, A] } else { [A, B] });
        let splitter = layout.all_splitters().next().unwrap();
        assert_eq!(splitter.axis, side.axis());
        assert_eq!(
            ds.drain_effects(),
            [DockEffect::FocusItem {
                surface: MAIN_SURFACE,
                item: B
            }]
        );
        assert_eq!(
            ds.drain_events(),
            [DockEvent::LayoutChanged {
                version: version + 1
            }]
        );
    }
}

#[test]
fn split_tab_exits_container_zoom_in_the_same_edit_before_focusing_the_split() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([A, B])),
        DockPolicy::new(),
    )
    .unwrap();
    let tabs_node = ds.item_location(A).unwrap().node;
    ds.zoom(MAIN_SURFACE, ZoomTarget::Node(tabs_node)).unwrap();
    ds.drain_events();
    let version = ds.version();

    assert!(ds.split_tab(tabs_node, B.into(), DropZone::Right).unwrap());
    assert_eq!(ds.zoomed(MAIN_SURFACE), None);
    assert_eq!(
        ds.drain_events(),
        [
            DockEvent::ZoomChanged {
                surface: MAIN_SURFACE,
                target: None
            },
            DockEvent::LayoutChanged {
                version: version + 1
            },
        ]
    );
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(solved.all_panes().any(|pane| pane.item == B));
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: B
        }]
    );
}

#[test]
fn split_layout_tab_preserves_tab_wrapper_title_and_focuses_its_first_active_item() {
    let group = DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([B]), DockNode::tabs([C])])
        .unwrap();
    let layout = DockLayout::single(DockNode::composed_tabs([
        A.into(),
        TabDecl::Layout {
            title: "Group".into(),
            node: Box::new(group),
        },
    ]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let tabs_node = ds.item_location(A).unwrap().node;
    let key = ds.tabs_members(tabs_node).unwrap()[1].key;
    assert!(ds.split_tab(tabs_node, key, DropZone::Right).unwrap());
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: B
        }]
    );
    assert!(ds.item_location(B).unwrap().active);
    assert!(ds.item_location(C).unwrap().active);
    let wrapper_tabs = ds
        .focusable_tabs_nodes(MAIN_SURFACE)
        .into_iter()
        .find(|&node| {
            ds.tabs_members(node).is_some_and(|members| {
                members.len() == 1
                    && members[0].key == key
                    && members[0].layout_title.as_deref() == Some("Group")
            })
        });
    assert!(
        wrapper_tabs.is_some(),
        "splitting a named layout tab must preserve its enclosing Tabs wrapper and title"
    );
}

fn named_tabs() -> TabDecl {
    DockNode::tabs([B, C]).with_selected(1).named_tab("Group")
}

fn named_tabs_workspace() -> (Dockspace, NodeId, TabKey) {
    let layout = DockLayout::single(DockNode::central_composed_tabs([A.into(), named_tabs()]));
    let ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let key = ds.tabs_members(tabs).unwrap()[1].key;
    (ds, tabs, key)
}

fn assert_named_tabs_selected(ds: &Dockspace, key: TabKey, surface: SurfaceId) {
    let first = ds.item_location(B).unwrap();
    let selected = ds.item_location(C).unwrap();
    assert_eq!(first.node, selected.node);
    assert_eq!(key.layout_node(), Some(selected.node));
    assert_eq!(selected.surface, surface);
    assert!(selected.active);
    assert!(!first.active);
}

#[test]
fn named_tabs_survive_split() {
    let (mut ds, tabs, key) = named_tabs_workspace();
    assert!(ds.split_tab(tabs, key, DropZone::Right).unwrap());
    let DockNode::Split { children, .. } = ds.to_layout().surfaces.remove(0).main.unwrap().node
    else {
        panic!("expected a split");
    };
    assert_eq!(children[1].0, DockNode::composed_tabs([named_tabs()]));
    assert_named_tabs_selected(&ds, key, MAIN_SURFACE);
}

#[test]
fn named_tabs_survive_pop_out_and_dock_back() {
    let (mut ds, tabs, key) = named_tabs_workspace();
    let pop_out = ds
        .pop_out(
            DragSource::Tab { tabs, key },
            None,
            Some("Window title".into()),
        )
        .unwrap();
    let layout = ds.to_layout();
    assert_eq!(
        layout.surfaces[1].main.as_ref().unwrap().node,
        DockNode::composed_tabs([named_tabs()])
    );
    assert_named_tabs_selected(&ds, key, pop_out);

    ds.dock_back_to_primary(pop_out).unwrap();
    assert_eq!(
        ds.to_layout().surfaces.remove(0).main.unwrap().node,
        DockNode::central_composed_tabs([A.into(), named_tabs()]).with_selected(1)
    );
    assert_named_tabs_selected(&ds, key, MAIN_SURFACE);
}

#[test]
fn named_tabs_survive_float_and_dock_back() {
    let (mut ds, tabs, key) = named_tabs_workspace();
    let floating = ds
        .float_source(
            DragSource::Tab { tabs, key },
            MAIN_SURFACE,
            rect(30.0, 40.0, 400.0, 280.0),
            None,
        )
        .unwrap();
    assert_eq!(
        ds.to_layout().surfaces[0].floating[0].root.node,
        DockNode::composed_tabs([named_tabs()])
    );
    assert_named_tabs_selected(&ds, key, MAIN_SURFACE);

    ds.dock_floating_back(MAIN_SURFACE, floating, None).unwrap();
    assert_eq!(
        ds.to_layout().surfaces.remove(0).main.unwrap().node,
        DockNode::central_composed_tabs([A.into(), named_tabs()]).with_selected(1)
    );
    assert_named_tabs_selected(&ds, key, MAIN_SURFACE);
}

#[test]
fn named_split_does_not_double_wrap() {
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(B), 0.5), (DockNode::pane(C), 0.5)],
    )
    .unwrap();
    let grid = DockNode::grid(GridShape::Auto, [DockNode::pane(B), DockNode::pane(C)]).unwrap();
    for group in [split, grid] {
        let named = group.named_tab("Group");
        let layout = DockLayout::single(DockNode::composed_tabs([A.into(), named.clone()]));
        for root_edge in [false, true] {
            let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::new()).unwrap();
            let tabs = ds.item_location(A).unwrap().node;
            let key = ds.tabs_members(tabs).unwrap()[1].key;
            if root_edge {
                ds.dock_source_at_root_edge(
                    DragSource::Tab { tabs, key },
                    MAIN_ROOT,
                    DockSide::Right,
                )
                .unwrap();
            } else {
                ds.split_tab(tabs, key, DropZone::Right).unwrap();
            }
            let DockNode::Split { children, .. } =
                ds.to_layout().surfaces.remove(0).main.unwrap().node
            else {
                panic!("expected a split");
            };
            assert_eq!(children[1].0, DockNode::composed_tabs([named.clone()]));
        }
    }
}

#[test]
fn alt_drag_preserves_both_named_tabs_and_ordinary_tab_groups() {
    for named in [false, true] {
        let source = if named {
            DockNode::composed_tabs([named_tabs()])
        } else {
            DockNode::tabs([B, C]).with_selected(1)
        };
        let layout = DockLayout::single(
            DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([A]), source]).unwrap(),
        );
        let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
        let bounds = rect(0.0, 0.0, 900.0, 600.0);
        let inner = ds.item_location(C).unwrap().node;
        let source = if named {
            let outer = ds.focusable_tabs_nodes(MAIN_SURFACE)[1];
            DragSource::Tab {
                tabs: outer,
                key: TabKey::Layout(inner),
            }
        } else {
            DragSource::Tabs(inner)
        };
        let target = ds.item_location(A).unwrap().node;
        ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
        let update = DragUpdate {
            over_own_chrome: false,
            surface: Some(MAIN_SURFACE),
            local_pos: Some(point(30.0, 15.0)),
            surface_bounds: Some(bounds),
            direction: LayoutDirection::Ltr,
            tab_slot: Some(TabDropSlot {
                surface: MAIN_SURFACE,
                tabs_node: target,
                index: 1,
                hovered_tab: None,
            }),
            modifiers: DragModifiers {
                preserve_group_as_layout_tab: true,
                ..DragModifiers::default()
            },
            now: Duration::ZERO,
            #[cfg(feature = "multiview")]
            desktop: None,
        };
        assert_eq!(
            ds.update_drag(&update, &DefaultMetrics).unwrap().target,
            Some(DragTarget::TabGap {
                surface: MAIN_SURFACE,
                tabs_node: target,
                index: 1,
            })
        );
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        let members = ds.tabs_members(target).unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(
            members[1].layout_title.as_deref(),
            Some(if named { "Group" } else { "Tabs" })
        );
        assert_named_tabs_selected(&ds, members[1].key, MAIN_SURFACE);
    }
}

#[test]
fn bare_root_split_respects_the_same_policy_as_dock_back() {
    let layout = DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::pane(A))),
        DockSurface::new(POP_OUT, DockRoot::new(POP_ROOT, DockNode::tabs([B]))),
    ])
    .unwrap();
    let policy =
        DockPolicy::new().with_item_rule(A, ItemPolicyRule::default().with_allow_split(false));
    let mut ds = Dockspace::from_layout(layout.clone(), policy).unwrap();
    let source = DragSource::Root(POP_ROOT);
    let rejected = DockError::PolicyRejected("policy forbids split drop");
    assert_eq!(
        ds.dock_source_at_root_edge(source, MAIN_ROOT, DockSide::Right),
        Err(rejected.clone())
    );
    assert_eq!(ds.dock_back_to_primary(POP_OUT), Err(rejected));
    assert_eq!(ds.to_layout(), layout);

    ds.set_policy(DockPolicy::new());
    ds.clone().dock_back_to_primary(POP_OUT).unwrap();
    ds.dock_source_at_root_edge(source, MAIN_ROOT, DockSide::Right)
        .unwrap();
    assert_eq!(ds.item_location(B).unwrap().surface, MAIN_SURFACE);
}

fn resizing_drawer() -> (Dockspace, LogicalPoint) {
    let dock = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(POP_ROOT, DockNode::pane(B)),
        200.0,
    )
    .with_limits(140.0, Some(320.0));
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::pane(A)),
    )
    .with_edge_dock(dock)])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    let frame = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let origin = frame.edge_docks[0].resize_handle.unwrap().center();
    ds.begin_edge_dock_resize(
        MAIN_SURFACE,
        DockSide::Left,
        origin,
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    ds.update_resize(point(origin.x() + 25.0, origin.y()), &DefaultMetrics)
        .unwrap();
    (ds, origin)
}

#[test]
fn explicit_drawer_width_survives_cancel() {
    let (mut ds, _) = resizing_drawer();
    assert!(
        ds.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, f64::NAN)
            .is_err()
    );
    assert!(ds.is_resizing());
    ds.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 360.0)
        .unwrap();
    assert!(!ds.cancel_resize());
    assert_eq!(ds.edge_dock_size(MAIN_SURFACE, DockSide::Left), Some(320.0));
}

#[test]
fn explicit_drawer_toggle_survives_cancel() {
    let (mut ds, _) = resizing_drawer();
    assert!(!ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left).unwrap());
    assert!(!ds.cancel_resize());
    assert!(!ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    assert_eq!(ds.edge_dock_size(MAIN_SURFACE, DockSide::Left), Some(200.0));
}

#[test]
fn explicit_drawer_state_can_commit_the_previewed_open_state() {
    let (mut ds, origin) = resizing_drawer();
    ds.update_resize(point(origin.x() - 300.0, origin.y()), &DefaultMetrics)
        .unwrap();
    assert!(!ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    assert!(ds.to_layout().surfaces[0].edge_docks[0].open);
    assert!(
        ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, false)
            .unwrap()
    );
    assert!(!ds.cancel_resize());
    assert!(!ds.to_layout().surfaces[0].edge_docks[0].open);
}

#[test]
fn invalid_tab_splits_leave_layout_gesture_and_queued_outputs_untouched() {
    let layout = DockLayout::single(DockNode::tabs([A, B, C])).with_hidden_items([C]);
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let tabs_node = ds.item_location(A).unwrap().node;
    ds.activate_item(A).unwrap();
    ds.begin_drag(
        DragSource::Tab {
            tabs: tabs_node,
            key: B.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let before = ds.to_layout();
    let version = ds.version();
    assert!(matches!(
        ds.split_tab(tabs_node, B.into(), DropZone::Center),
        Err(DockError::InvalidMove(_))
    ));
    assert!(ds.can_split_tab(tabs_node, C.into()).is_err());
    for policy in [
        DockPolicy::new().with_allow_split(false),
        DockPolicy::new().with_item_rule(A, ItemPolicyRule::default().with_allow_split(false)),
        DockPolicy::new().with_item_rule(B, ItemPolicyRule::default().with_draggable(false)),
        DockPolicy {
            locked: true,
            ..DockPolicy::new()
        },
        DockPolicy {
            allow_docking: false,
            ..DockPolicy::new()
        },
    ] {
        *ds.policy_mut() = policy;
        assert!(matches!(
            ds.split_tab(tabs_node, B.into(), DropZone::Top),
            Err(DockError::PolicyRejected(_))
        ));
        assert_eq!(ds.to_layout(), before);
        assert_eq!(ds.version(), version);
    }
    assert!(ds.cancel_drag());
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: A
        }]
    );
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    *ds.policy_mut() = DockPolicy::new();
    ds.set_item_visibility(B, false).unwrap();
    assert!(ds.can_split_tab(tabs_node, A.into()).is_err());
}

#[test]
fn focusable_tab_groups_follow_visible_branches_and_floating_z_order() {
    let edge = ItemId::const_new::<4>();
    let closed_edge = ItemId::const_new::<5>();
    let back = ItemId::const_new::<6>();
    let front = ItemId::const_new::<7>();
    let back_id = FloatingId::const_new::<1>();
    let front_id = FloatingId::const_new::<2>();
    let main = DockNode::composed_tabs([
        A.into(),
        TabDecl::Layout {
            title: "Nested".into(),
            node: Box::new(DockNode::tabs([B])),
        },
        TabDecl::Layout {
            title: "Inactive".into(),
            node: Box::new(DockNode::tabs([C])),
        },
    ])
    .with_selected(1);
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([edge])),
            160.0,
        ))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([closed_edge])),
                160.0,
            )
            .with_open(false),
        )
        .with_floating(FloatingSpec::new(
            back_id,
            DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([back])),
            rect(20.0, 20.0, 220.0, 160.0),
        ))
        .with_floating(FloatingSpec::new(
            front_id,
            DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([front])),
            rect(60.0, 60.0, 220.0, 160.0),
        ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
    let node = |item| ds.item_location(item).unwrap().node;
    let [edge, outer, nested, back, front] = [edge, A, B, back, front].map(node);
    assert_eq!(
        ds.focusable_tabs_nodes(MAIN_SURFACE),
        [edge, outer, nested, back, front]
    );
    assert_eq!(ds.focusable_tabs_nodes(POP_OUT), [] as [NodeId; 0]);
    ds.bring_floating_to_front(MAIN_SURFACE, back_id).unwrap();
    assert_eq!(
        ds.focusable_tabs_nodes(MAIN_SURFACE),
        [edge, outer, nested, front, back]
    );
    ds.zoom(MAIN_SURFACE, ZoomTarget::Node(nested)).unwrap();
    assert_eq!(ds.focusable_tabs_nodes(MAIN_SURFACE), [nested]);
}

#[test]
fn pending_close_coalesces_and_reports_only_outstanding_valid_tokens() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::new().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    let scope = CloseScope::Root(MAIN_ROOT);
    let CloseOutcome::Pending(plan) = ds.request_close(scope).unwrap() else {
        panic!("expected a pending close through the root");
    };
    assert_eq!(
        ds.request_close(scope).unwrap(),
        CloseOutcome::Pending(plan.clone())
    );
    assert!(
        matches!(ds.drain_events().as_slice(), [DockEvent::ClosePending { request, .. }] if *request == plan.request_id)
    );
    let first = plan.pending_items[0].token;
    let second = plan.pending_items[1].token;
    assert!(ds.is_close_token_valid(first));
    assert_eq!(
        ds.resolve_close(first, CloseDecision::Approve),
        CloseResolution::Waiting {
            request_id: plan.request_id,
            remaining: 1
        }
    );
    assert!(!ds.is_close_token_valid(first));
    assert!(ds.is_close_token_valid(second));
    let current = ClosePlan {
        pending_items: vec![plan.pending_items[1]],
        ..plan
    };
    assert_eq!(ds.pending_close_plans(), std::slice::from_ref(&current));
    assert_eq!(
        ds.request_close(scope).unwrap(),
        CloseOutcome::Pending(current)
    );

    ds.add_item(C, ds.item_location(B).unwrap().node, DropZone::Center, None)
        .unwrap();
    assert!(!ds.is_close_token_valid(second));
    assert_eq!(ds.pending_close_plans(), [] as [ClosePlan; 0]);
    let CloseOutcome::Pending(replacement) = ds.request_close(scope).unwrap() else {
        panic!("expected a new approval plan for the updated root");
    };
    assert_ne!(replacement.request_id, plan.request_id);
    assert_eq!(replacement.pending_items.len(), 3);
    assert_eq!(
        ds.resolve_close(second, CloseDecision::Approve),
        CloseResolution::Stale
    );
}

#[test]
fn failed_compound_edit_preserves_queued_outputs_and_preview() {
    let mut ds = Dockspace::from_layout(split_layout(), DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 500.0);
    ds.activate_item(A).unwrap();
    let initial = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let splitter = initial.all_splitters().next().unwrap();
    let origin = splitter.draw_bounds.center();
    ds.begin_splitter_resize(
        MAIN_SURFACE,
        splitter.id,
        origin,
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    ds.update_resize(point(origin.x() + 110.0, origin.y()), &DefaultMetrics)
        .unwrap();
    let mut before = ds.clone();
    let preview = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert_ne!(preview, initial);

    let error = DockError::InvalidMove("compound edit rejected");
    assert_eq!(
        ds.try_transaction(|staged| {
            staged.set_item_visibility(A, false)?;
            staged.drain_events();
            staged.drain_effects();
            Err::<(), _>(error.clone())
        }),
        Err(error)
    );

    let invalid = SplitterId::Split {
        node: NodeId::const_new::<999>(),
        index: 0,
    };
    assert!(
        ds.begin_splitter_resize(
            MAIN_SURFACE,
            invalid,
            origin,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics
        )
        .is_err()
    );
    assert!(
        ds.begin_junction_resize(
            MAIN_SURFACE,
            JunctionId::new(MAIN_ROOT, vec![]),
            origin,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics
        )
        .is_err()
    );
    ds.policy_mut().allow_resizing = false;
    assert!(
        ds.adjust_splitter(
            MAIN_SURFACE,
            splitter.id,
            SplitterAdjustment::Delta(20.0),
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics
        )
        .is_err()
    );
    ds.policy_mut().allow_resizing = true;

    assert_eq!(ds.active_resize_target(), before.active_resize_target());
    assert_eq!(
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap(),
        preview
    );
    assert_eq!(ds.to_layout(), before.to_layout());
    assert_eq!(ds.version(), before.version());
    assert_eq!(ds.drain_events(), before.drain_events());
    assert_eq!(ds.drain_effects(), before.drain_effects());
    before.cancel_resize();
    for workspace in [&mut ds, &mut before] {
        assert!(
            workspace
                .adjust_splitter(
                    MAIN_SURFACE,
                    splitter.id,
                    SplitterAdjustment::Delta(20.0),
                    bounds,
                    LayoutDirection::Ltr,
                    &DefaultMetrics
                )
                .unwrap()
        );
    }
    assert!(!ds.is_resizing());
    assert_eq!(ds.to_layout(), before.to_layout());
}

#[test]
fn zoom_validates_active_tab_and_composite_owners() {
    let policy =
        DockPolicy::new().with_item_rule(A, ItemPolicyRule::default().with_zoomable(false));
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), policy.clone()).unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    for target in [
        ZoomTarget::Item(A),
        ZoomTarget::Node(tabs),
        ZoomTarget::Root(MAIN_ROOT),
    ] {
        let precheck = ds.can_zoom(MAIN_SURFACE, target);
        assert!(matches!(precheck, Err(DockError::PolicyRejected(_))));
        assert_eq!(ds.zoom(MAIN_SURFACE, target), precheck);
    }
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert!(!solved.all_tabs().next().unwrap().can_zoom);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    ds.activate_item(B).unwrap();
    assert!(
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap()
            .all_tabs()
            .next()
            .unwrap()
            .can_zoom
    );

    let version = ds.version();
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(MAIN_ROOT)).unwrap();
    assert_eq!(ds.version(), version + 1);
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(MAIN_ROOT)).unwrap();
    assert_eq!(ds.version(), version + 1);
    assert!(ds.can_unzoom(MAIN_SURFACE));
    ds.policy_mut().allow_zoom = false;
    assert!(ds.unzoom(MAIN_SURFACE).unwrap());
    assert_eq!(ds.version(), version + 2);
    assert!(!ds.can_unzoom(MAIN_SURFACE));

    let ds = Dockspace::from_layout(split_layout(), policy).unwrap();
    for target in [
        ZoomTarget::Node(ds.item_location(A).unwrap().node),
        ZoomTarget::Root(MAIN_ROOT),
    ] {
        assert!(matches!(
            ds.can_zoom(MAIN_SURFACE, target),
            Err(DockError::PolicyRejected(_))
        ));
    }
}

#[test]
fn reveal_and_zoom_rolls_back_when_item_zoom_is_forbidden() {
    let mut layout = DockLayout::single(DockNode::pane(A));
    layout.surfaces[0].edge_docks.push(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(POP_ROOT, DockNode::tabs([B, C])),
            200.0,
        )
        .with_open(false),
    );
    layout.hidden_items.insert(C);
    let policy =
        DockPolicy::new().with_item_rule(C, ItemPolicyRule::default().with_zoomable(false));
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let before = ds.to_layout();
    let version = ds.version();
    assert!(matches!(
        ds.reveal_and_zoom_item(C),
        Err(DockError::PolicyRejected(_))
    ));
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);

    assert!(ds.reveal_and_activate_item(C).unwrap());
    assert!(ds.item_location(C).unwrap().active);
    assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: C
        }]
    );
    ds.set_item_visibility(C, false).unwrap();
    ds.policy_mut().item_rules.remove(&C);
    ds.reveal_and_zoom_item(C).unwrap();
    assert_eq!(ds.zoomed(MAIN_SURFACE), Some(ZoomTarget::Item(C)));
    assert!(ds.item_location(C).unwrap().active);
}

#[test]
fn programmatic_redocking_shares_source_target_and_class_validation() {
    let mut ds = Dockspace::from_layout(pop_out_layout(), DockPolicy::new()).unwrap();
    let target = ds.item_location(A).unwrap().node;
    let source = DragSource::Root(POP_ROOT);
    assert!(ds.can_drag(source).is_ok());
    assert!(ds.can_float(source).is_ok());
    assert!(ds.can_pop_out(source).is_ok());
    assert!(ds.can_dock_back(POP_OUT).is_ok());
    assert!(
        ds.can_dock_back_into(POP_OUT, target, DropZone::Center)
            .is_ok()
    );
    assert_eq!(
        ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Right, false),
        Err(DockError::InvalidLayout("edge dock not present"))
    );

    ds.policy_mut().allow_split = false;
    ds.policy_mut().allow_tab_merge = false;
    let before = ds.to_layout();
    let version = ds.version();
    let precheck = ds.can_dock_back(POP_OUT);
    assert!(precheck.is_err());
    assert_eq!(ds.dock_back_to_primary(POP_OUT), precheck);
    assert_eq!(
        ds.dock_back(POP_OUT, target, DropZone::Center),
        ds.can_dock_back_into(POP_OUT, target, DropZone::Center)
    );
    assert!(
        ds.dock_source_at_root_edge(source, MAIN_ROOT, DockSide::Right)
            .is_err()
    );

    ds.policy_mut().allow_split = true;
    ds.policy_mut().allow_tab_merge = true;
    ds.policy_mut()
        .item_rules
        .insert(C, ItemPolicyRule::default().with_draggable(false));
    assert!(ds.can_drag(source).is_err());
    assert!(ds.can_dock_back(POP_OUT).is_err());
    let moved = ds.item_location(C).unwrap().node;
    assert!(ds.swap_nodes(moved, target).is_err());
    ds.policy_mut()
        .item_rules
        .insert(B, ItemPolicyRule::default().with_draggable(false));
    assert!(ds.reorder_tab(target, TabKey::Item(B), 0).is_err());

    ds.policy_mut().item_rules.remove(&B);
    ds.policy_mut().enforce_class_affinity = true;
    for (item, class) in [(A, "editor"), (C, "tool")] {
        ds.policy_mut().item_rules.insert(
            item,
            ItemPolicyRule::default().with_class(DockClassId::new(class)),
        );
    }
    assert!(
        ds.dock_source_at_root_edge(source, MAIN_ROOT, DockSide::Right)
            .is_err()
    );
    assert!(ds.can_dock_back(POP_OUT).is_err());
    assert!(
        ds.can_dock_back_into(POP_OUT, target, DropZone::Right)
            .is_err()
    );
    assert!(ds.swap_nodes(moved, target).is_err());
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    ds.recover_surface_to_primary(POP_OUT).unwrap();
    assert_eq!(ds.item_location(C).unwrap().surface, MAIN_SURFACE);
}

#[test]
fn viewport_changes_and_new_titles_emit_only_when_changed() {
    let mut ds = Dockspace::from_layout(pop_out_layout(), DockPolicy::new()).unwrap();
    let bounds = PhysicalRect::new(10.0, 15.0, 720.0, 540.0).unwrap();
    let placement = ViewportPlacement::logical(bounds, 2.0)
        .unwrap()
        .with_state(ViewportWindowState::Maximized);
    ds.record_viewport_placement(POP_OUT, placement).unwrap();
    ds.record_viewport_bounds(POP_OUT, bounds).unwrap();
    assert_eq!(
        ds.drain_events(),
        [DockEvent::ViewportPlacementChanged {
            surface: POP_OUT,
            placement
        }]
    );
    let updated_bounds = PhysicalRect::new(15.0, 10.0, 720.0, 540.0).unwrap();
    ds.record_viewport_bounds(POP_OUT, updated_bounds).unwrap();
    let updated = ViewportPlacement {
        bounds: updated_bounds,
        ..placement
    };
    assert_eq!(
        ds.drain_events(),
        [DockEvent::ViewportPlacementChanged {
            surface: POP_OUT,
            placement: updated
        }]
    );
    for title in [Some("Editor".into()), None] {
        let mut layout = ds.to_layout();
        layout.surfaces[1]
            .main
            .as_mut()
            .unwrap()
            .title
            .clone_from(&title);
        ds.reset_layout(layout.clone()).unwrap();
        assert_eq!(
            ds.drain_effects(),
            [DockEffect::UpdateSurfaceTitle {
                surface: POP_OUT,
                title
            }]
        );
        ds.reset_layout(layout).unwrap();
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    }
}

#[test]
fn floating_geometry_uses_minima_and_keeps_top_resize_bottom_pinned() {
    let mut ds = Dockspace::from_layout(split_layout(), DockPolicy::new()).unwrap();
    ds.config_mut().minimum_floating_size = LogicalSize::new(260.0, 170.0).unwrap();
    let surface = rect(20.0, 40.0, 800.0, 600.0);
    ds.solve_frame(MAIN_SURFACE, surface, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let tiny = rect(220.0, -500.0, 30.0, 20.0);
    let expected = rect(220.0, 40.0, 260.0, 170.0);
    let floating = ds.add_floating_item(C, MAIN_SURFACE, tiny, None).unwrap();
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, floating), Some(expected));
    let other = ds
        .float_source(
            DragSource::Pane(ds.item_location(B).unwrap().node),
            MAIN_SURFACE,
            tiny,
            None,
        )
        .unwrap();
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, other), Some(expected));
    let version = ds.version();
    assert!(ds.bring_floating_to_front(MAIN_SURFACE, floating).unwrap());
    assert!(!ds.bring_floating_to_front(MAIN_SURFACE, floating).unwrap());
    assert_eq!(ds.version(), version + 1);

    ds.set_floating_bounds(MAIN_SURFACE, floating, rect(220.0, 130.0, 30.0, 20.0))
        .unwrap();
    let initial = rect(220.0, 130.0, 260.0, 170.0);
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, floating), Some(initial));
    ds.begin_floating_resize(MAIN_SURFACE, floating, ResizeEdge::Top, initial.min())
        .unwrap();
    ds.update_resize(point(220.0, -120.0), &DefaultMetrics)
        .unwrap();
    let preview = ds
        .solve(MAIN_SURFACE, surface, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert_eq!(
        preview.contained.last().unwrap().outer_bounds,
        rect(220.0, 40.0, 260.0, 260.0)
    );
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, floating), Some(initial));
    ds.commit_resize().unwrap();

    ds.begin_floating_move(MAIN_SURFACE, floating, point(230.0, 45.0))
        .unwrap();
    ds.update_resize(point(230.0, 1500.0), &DefaultMetrics)
        .unwrap();
    let moved = ds
        .solve(MAIN_SURFACE, surface, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let title_bar = moved.contained.last().unwrap().title_bounds;
    assert!(title_bar.max().y() <= surface.max().y());

    ds.set_floating_bounds(MAIN_SURFACE, floating, expected)
        .unwrap();
    assert!(!ds.is_resizing());
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, floating), Some(expected));
}

#[test]
fn floating_drag_preview_and_commit_use_the_same_surface_sample() {
    let mut ds = Dockspace::from_layout(split_layout(), DockPolicy::new()).unwrap();
    let previous_bounds = rect(0.0, 0.0, 800.0, 220.0);
    ds.solve_frame(
        MAIN_SURFACE,
        previous_bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    let floating = ds
        .add_floating_item(C, MAIN_SURFACE, rect(40.0, 40.0, 240.0, 160.0), None)
        .unwrap();
    ds.begin_drag(DragSource::Floating(floating), LogicalPoint::ZERO, None)
        .unwrap();
    let status = ds
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: Some(MAIN_SURFACE),
                local_pos: Some(point(400.0, 520.0)),
                surface_bounds: Some(rect(0.0, 0.0, 800.0, 600.0)),
                direction: LayoutDirection::Ltr,
                tab_slot: None,
                modifiers: DragModifiers {
                    suppress_docking: true,
                    ..DragModifiers::default()
                },
                #[cfg(feature = "multiview")]
                desktop: None,
                now: Duration::ZERO,
            },
            &DefaultMetrics,
        )
        .unwrap();
    let Some(DragTarget::ContainedFloat { bounds, .. }) = status.target else {
        panic!("expected contained floating preview");
    };
    assert!((bounds.y() - 520.0).abs() < f64::EPSILON);
    assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::Floated(floating)));
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, floating), Some(bounds));
}

#[test]
fn floating_move_transitions_only_after_a_valid_drag_request() {
    let mut ds = Dockspace::from_layout(pop_out_layout(), DockPolicy::new()).unwrap();
    let initial = rect(40.0, 40.0, 260.0, 180.0);
    let float_item = ItemId::const_new::<4>();
    let floating = ds
        .add_floating_item(float_item, POP_OUT, initial, None)
        .unwrap();
    let source = DragSource::Floating(floating);
    ds.policy_mut().allow_resizing = false;
    assert!(
        ds.begin_floating_move(POP_OUT, floating, initial.min())
            .is_err()
    );
    ds.policy_mut().allow_resizing = true;
    ds.begin_floating_move(POP_OUT, floating, initial.min())
        .unwrap();
    ds.update_resize(point(90.0, 71.0), &DefaultMetrics)
        .unwrap();
    let version = ds.version();
    ds.drain_events();
    ds.policy_mut()
        .item_rules
        .insert(float_item, ItemPolicyRule::default().with_draggable(false));
    assert!(
        ds.transition_floating_move_to_drag(LogicalPoint::ZERO, None)
            .is_err()
    );
    ds.policy_mut().item_rules.remove(&float_item);
    ds.policy_mut().allow_docking = false;
    assert!(
        ds.transition_floating_move_to_drag(LogicalPoint::ZERO, None)
            .is_err()
    );
    ds.policy_mut().allow_docking = true;
    for size in [
        (0.0, 80.0),
        (60.0, f64::NAN),
        (f64::INFINITY, 80.0),
        (60.0, -1.0),
    ] {
        assert!(
            ds.begin_drag(source, LogicalPoint::ZERO, Some(size))
                .is_err()
        );
        assert!(
            ds.transition_floating_move_to_drag(LogicalPoint::ZERO, Some(size))
                .is_err()
        );
    }
    assert!(ds.is_resizing());
    assert_eq!(ds.floating_bounds(POP_OUT, floating), Some(initial));
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(
        ds.transition_floating_move_to_drag(LogicalPoint::ZERO, None),
        Ok(POP_OUT)
    );
    assert_eq!(
        ds.floating_bounds(POP_OUT, floating),
        Some(rect(90.0, 71.0, 260.0, 180.0))
    );
    assert_eq!(ds.active_drag_source(), Some(source));
    assert_eq!(ds.version(), version + 1);
}

#[test]
fn floating_titlebar_occludes_a_vacant_main_area() {
    let mut layout = DockLayout::single(DockNode::pane(A));
    layout.surfaces[0].main = None;
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<8>(),
        DockRoot::new(POP_ROOT, DockNode::pane(A)),
        rect(100.0, 100.0, 280.0, 200.0),
    ));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let drag_at = |ds: &mut Dockspace, point| {
        ds.update_external_drag(
            MAIN_SURFACE,
            point,
            bounds,
            LayoutDirection::Ltr,
            None,
            &DefaultMetrics,
            Duration::ZERO,
        )
        .unwrap()
        .target
    };
    assert_eq!(drag_at(&mut ds, point(180.0, 115.0)), None);
    assert_eq!(
        drag_at(&mut ds, point(680.0, 400.0)),
        Some(ExternalDropTarget {
            surface: MAIN_SURFACE,
            node: None,
            root: None,
            zone: DropZone::Center,
            tab_index: None,
        })
    );
}

#[cfg(feature = "serde")]
#[test]
fn restoring_a_hidden_pane_skips_host_metrics_and_invalid_layouts_leave_keys_untouched() {
    struct LoadedOnly(ItemId);
    impl LayoutMetrics for LoadedOnly {
        fn pane_sizing(&self, item: ItemId) -> PaneSizing {
            assert_eq!(item, self.0, "pane sizing requires a loaded plugin");
            PaneSizing::default()
        }
    }

    let mut saved_keys = ItemKeyMap::new();
    saved_keys.bind(A, "loaded").unwrap();
    saved_keys.bind(B, "plugin").unwrap();
    let document = DockDocument::from_layout(&split_layout(), &saved_keys, None).unwrap();
    let mut keys = ItemKeyMap::new();
    let (restored, _) = document
        .into_layout_with_policy(&mut keys, UnknownKeyPolicy::HidePlaceholder, |key| {
            key.as_str() == "loaded"
        })
        .unwrap();
    let ds = Dockspace::from_layout(restored, DockPolicy::new()).unwrap();
    let sizing = LoadedOnly(keys.id_of(&ExternalKey::new("loaded")).unwrap());
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &sizing,
        )
        .unwrap();
    assert_eq!(
        solved.all_panes().map(|p| p.item).collect::<Vec<_>>(),
        [sizing.0]
    );

    saved_keys.bind(C, "pop-out").unwrap();
    let mut invalid = DockDocument::from_layout(&pop_out_layout(), &saved_keys, None).unwrap();
    invalid.surfaces[1].id = MAIN_SURFACE;
    let before = keys.clone();
    assert_eq!(
        invalid.into_layout(&mut keys, |_| true),
        Err(DockError::DuplicateSurface(MAIN_SURFACE))
    );
    assert_eq!(keys, before);
}
