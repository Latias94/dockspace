use super::*;

const FLOAT: FloatingId = FloatingId::const_new::<51>();

fn floating(node: DockNode, bounds: LogicalRect) -> FloatingSpec {
    FloatingSpec::new(FLOAT, DockRoot::new(root(50), node), bounds)
}

#[test]
fn layers_are_exact_for_strips_open_drawers_and_zoom() {
    for mode in [EdgeDockMode::Island, EdgeDockMode::Docked] {
        let mut ds = workspace(
            surface().with_edge_dock(
                drawer(DockSide::Left, 10, 180.0)
                    .with_mode(mode)
                    .with_collapsed_strip(24.0),
            ),
        );
        let layout = solve(&ds);
        let dock = &layout.edge_docks[0];
        let owner = dock.owner();
        let wrong = if dock.is_island() {
            SurfaceHitOwner::DockedEdge(dock.root)
        } else {
            SurfaceHitOwner::IslandEdge(dock.root)
        };
        assert_eq!(layout.owner_for_root(dock.root), Some(owner));
        assert_eq!(layout.owner_for_root(root(199)), None);
        assert_eq!(layout.owner_tree(owner), dock.tree.as_ref());
        assert_eq!(layout.owner_tree(wrong), None);
        assert_eq!(layout.owner_clip(wrong), None);
        assert_eq!(
            layout.drag_source_bounds(DragSource::Root(dock.root)),
            Some(dock.bounds)
        );
        let node = ds.item_location(item(10)).unwrap().node;
        for target in [
            ZoomTarget::Root(dock.root),
            ZoomTarget::Node(node),
            ZoomTarget::Item(item(10)),
        ] {
            ds.zoom(MAIN_SURFACE, target).unwrap();
            let zoom = solve(&ds);
            assert_eq!(zoom.owner_for_root(dock.root), Some(SurfaceHitOwner::Main));
            assert_eq!(zoom.owner_for_root(MAIN_ROOT), None);
            assert_eq!(zoom.owner_tree(SurfaceHitOwner::Main), zoom.main.as_ref());
            assert_eq!(
                zoom.owner_clip(SurfaceHitOwner::Main),
                Some(zoom.padded_bounds)
            );
            assert!(zoom.is_pane_content_visible(item(10)));
            ds.unzoom(MAIN_SURFACE).unwrap();
        }
        ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left).unwrap();
        let closed = solve(&ds);
        assert_eq!(
            closed.owner_clip(owner),
            closed.edge_docks[0].collapsed_strip_bounds
        );
        assert!(closed.owner_tree(owner).is_none());
        assert!(!closed.is_tabs_focusable(node) && !closed.is_pane_focusable(item(10)));
    }
}

#[test]
fn drawer_capabilities_follow_mutation_policy() {
    for locked in [true, false] {
        for allow in [true, false] {
            for open in [true, false] {
                for collapsible in [true, false] {
                    let mut ds = workspace(
                        surface().with_edge_dock(
                            drawer(DockSide::Left, 10, 180.0)
                                .with_open(open)
                                .with_collapsible(collapsible),
                        ),
                    );
                    ds.policy_mut().locked = locked;
                    ds.policy_mut().allow_edge_dock_toggle = allow;
                    let dock = &solve(&ds).edge_docks[0];
                    assert_eq!(dock.can_expand(), allow && !open);
                    assert_eq!(dock.can_collapse(), allow && open && collapsible);
                    let mut explicit = ds.clone();
                    let changed = explicit.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, !open);
                    let next = ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left);
                    assert_eq!(next.is_ok(), allow);
                    assert_eq!(dock.can_toggle(), changed == Ok(true));
                    assert_eq!(dock.can_toggle(), next == Ok(!open));
                }
            }
        }
    }
}

#[test]
fn frame_geometry_layer_exclusion_and_header_only_focus() {
    let mut ds = workspace(surface().with_floating(floating(pane(50), work())));
    let layout = solve(&ds);
    let tabs = slot(&ds).tabs_node;
    let frame = &layout.contained[0];
    let owner = layout.owner_for_root(frame.root).unwrap();
    assert_eq!(owner.floating(), Some(FLOAT));
    assert_eq!(layout.owner_tree(owner), Some(&frame.tree));
    assert_eq!(layout.owner_clip(owner), Some(frame.clip_bounds));
    let source = DragSource::Floating(FLOAT);
    assert_eq!(layout.topmost_hit_owner(work().center()), Some(owner));
    assert_eq!(
        layout.hit_owner_excluding(work().center(), source),
        Some(SurfaceHitOwner::Main)
    );
    assert_eq!(layout.drag_source_bounds(source), Some(frame.outer_bounds));
    let bare = layout.pane(item(50)).unwrap();
    assert_eq!(
        layout.drag_source_bounds(DragSource::Pane(bare.node)),
        Some(bare.layout_bounds)
    );
    assert!(layout.is_pane_focusable(item(50)));
    assert!(!layout.has_visible_tab_header(tabs));
    assert!(layout.has_visible_tab_header_excluding(tabs, source));
    assert!(!layout.is_pane_focusable(item(1)) && !layout.is_tabs_focusable(tabs));
    assert_eq!(frame.visible_title_bounds(), Some(frame.title_bounds));
    assert_eq!(
        frame.title_target(),
        Some(FloatingTitleTarget::Pane(item(50)))
    );
    let corner = frame.resize_edges[0];
    assert_eq!(
        frame.resize_edge_at(corner.hit_bounds.center()),
        Some(corner.edge)
    );
    ds.policy_mut().allow_resizing = false;
    assert_eq!(
        solve(&ds).contained[0].resize_edge_at(corner.hit_bounds.center()),
        None
    );
    let content = layout.tabs(tabs).unwrap().content_bounds;
    let header_only = solve(&workspace(
        surface().with_floating(floating(pane(50), content)),
    ));
    assert!(!header_only.is_pane_content_visible(item(1)));
    assert!(header_only.is_pane_focusable(item(1)) && header_only.is_tabs_focusable(tabs));
    assert_eq!(header_only.focusable_tabs_nodes(), [tabs]);
    assert!(header_only.pane(item(2)).is_none());
}

#[test]
fn title_representation_requires_the_floating_suppression_rule() {
    let mut ds =
        workspace(surface().with_floating(floating(DockNode::tabs([item(50), item(51)]), work())));
    ds.policy_mut().tab_bar_visibility = TabBarVisibility::Hidden;
    assert_eq!(solve(&ds).contained[0].title_target(), None);
    ds.set_item_visibility(item(51), false).unwrap();
    let tabs = ds.item_location(item(50)).unwrap().node;
    assert_eq!(
        solve(&ds).contained[0].title_target(),
        Some(FloatingTitleTarget::Tab {
            tabs,
            key: item(50).into()
        })
    );
    ds.policy_mut().auto_hide_single_floating_tab_bar = false;
    assert_eq!(solve(&ds).contained[0].title_target(), None);
}

#[test]
fn nested_navigation_only_walks_active_layout_tabs() {
    let inner = DockNode::composed_tabs([pane(1).named_tab("Leaf"), item(2).into()]);
    let outer = DockNode::composed_tabs([inner.named_tab("Group"), item(3).into()]);
    let mut ds = Dockspace::from_layout(DockLayout::single(outer), DockPolicy::default()).unwrap();
    let [leaf, group, parent] = [1, 2, 3].map(|id| ds.item_location(item(id)).unwrap().node);
    let frame = solve(&ds);
    assert_eq!(ds.enclosing_tabs(&frame, leaf), [group, parent]);
    assert_eq!(ds.cyclable_tabs_node(&frame, leaf), Some(group));
    assert_eq!(ds.cyclable_tabs_node(&frame, group), Some(group));
    let key = TabKey::Layout(group);
    assert_eq!(CloseScope::from(key), CloseScope::Node(group));
    assert!(
        ds.items_in_drag_source(DragSource::Tab { tabs: group, key })
            .is_err()
    );
    assert!(
        ds.items_in_drag_source(DragSource::Tab {
            tabs: parent,
            key: item(2).into()
        })
        .is_err()
    );
    assert!(
        ds.items_in_drag_source(DragSource::Tab {
            tabs: NodeId::const_new::<888>(),
            key
        })
        .is_err()
    );
    let source = DragSource::Tab { tabs: parent, key };
    assert_eq!(ds.items_in_drag_source(source).unwrap(), [item(1), item(2)]);
    assert_eq!(
        ds.close_scope_items(key.close_scope()).unwrap(),
        [item(1), item(2)]
    );
    ds.set_item_visibility(item(2), false).unwrap();
    assert_eq!(ds.cyclable_tabs_node(&solve(&ds), leaf), Some(parent));
    ds.select_tab(parent, item(3).into()).unwrap();
    assert_eq!(ds.enclosing_tabs(&solve(&ds), leaf), [] as [NodeId; 0]);
    assert_eq!(ds.cyclable_tabs_node(&solve(&ds), leaf), None);
}

#[test]
fn close_preflight_is_pure_and_source_membership_is_structural() {
    let mut ds = workspace(surface());
    assert!(
        ds.can_close_scope(CloseScope::Surface(MAIN_SURFACE))
            .is_err()
    );
    assert!(ds.can_close_scope(CloseScope::Root(MAIN_ROOT)).is_err());
    assert!(
        ds.can_close_scope(CloseScope::Node(slot(&ds).tabs_node))
            .is_ok()
    );
    ds.policy_mut().close = ClosePolicy::Confirm;
    let scope = TabKey::Item(item(1)).close_scope();
    assert_eq!(scope, CloseScope::Item(item(1)));
    assert!(ds.can_close_scope(scope).is_ok() && !ds.has_pending_closes());
    ds.request_close(scope).unwrap();
    let pending = ds.pending_close_plans();
    ds.policy_mut().item_rules.insert(
        item(2),
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    );
    let tabs = slot(&ds).tabs_node;
    assert!(ds.can_close_scope(scope).is_ok());
    assert!(ds.can_close_scope(CloseScope::Node(tabs)).is_err());
    assert!(ds.can_close_scope(CloseScope::Item(item(99))).is_err());
    assert_eq!(ds.pending_close_plans(), pending);
    ds.policy_mut().locked = true;
    assert!(ds.can_close_scope(scope).is_err());
    let source = tab(&ds, 1);
    assert!(ds.can_drag(source).is_err());
    assert_eq!(ds.items_in_drag_source(source).unwrap(), [item(1)]);
    assert!(
        ds.items_in_drag_source(DragSource::Tab {
            tabs,
            key: item(99).into()
        })
        .is_err()
    );
    assert!(ds.items_in_drag_source(DragSource::Pane(tabs)).is_err());
    let bounds = solve(&ds);
    for src in [source, DragSource::Tabs(tabs)] {
        assert_eq!(
            bounds.drag_source_bounds(src),
            Some(bounds.tabs(tabs).unwrap().bounds)
        );
    }
}

#[test]
fn popout_and_floating_scopes_remain_closable() {
    let popout = SurfaceId::const_new::<9>();
    let main = surface().with_floating(floating(pane(50), work()));
    let pop = DockSurface::new(popout, DockRoot::new(root(9), pane(9)));
    let ds = Dockspace::from_layout(DockLayout::new([main, pop]).unwrap(), DockPolicy::default())
        .unwrap();
    for scope in [
        CloseScope::Surface(popout),
        CloseScope::Root(root(9)),
        CloseScope::Root(root(50)),
    ] {
        ds.can_close_scope(scope).unwrap();
    }
    for source in [
        DragSource::Floating(FLOAT),
        DragSource::Root(root(50)),
        DragSource::Pane(ds.item_location(item(50)).unwrap().node),
    ] {
        assert_eq!(ds.items_in_drag_source(source).unwrap(), [item(50)]);
    }
}

#[test]
fn bare_content_must_exceed_half_a_logical_unit_on_both_axes() {
    let ds = Dockspace::from_layout(DockLayout::single(pane(1)), DockPolicy::default()).unwrap();
    for (width, height, visible) in [
        (0.5, 100.0, false),
        (100.0, 0.5, false),
        (0.51, 100.0, true),
    ] {
        let frame = solve_at(&ds, rect(0.0, 0.0, width, height));
        assert_eq!(frame.is_pane_content_visible(item(1)), visible);
        assert_eq!(frame.is_pane_focusable(item(1)), visible);
    }
}

#[test]
fn selection_and_cycling_skip_hidden_members_and_wrap() {
    let mut ds = workspace(surface());
    ds.set_item_visibility(item(2), false).unwrap();
    let layout = solve(&ds);
    let tabs = &layout.main.as_ref().unwrap().tabs[0];
    let [a, b, c] = [1, 2, 3].map(|id| TabKey::Item(item(id)));
    assert_eq!(tabs.adjacent_visible_key(a, -1), Some(c));
    assert_eq!(tabs.adjacent_visible_key(c, 1), Some(a));
    assert_eq!(tabs.adjacent_visible_key(a, isize::MIN), Some(a));
    assert_eq!(tabs.adjacent_visible_key(b, 1), None);
    assert_eq!(tabs.matching_keys(TabSelection::All, LTR), [a, c]);
    assert_eq!(tabs.matching_keys(TabSelection::Others(a), LTR), [c]);
    assert_eq!(
        tabs.matching_keys(TabSelection::RightOf(c), LayoutDirection::Rtl),
        [a]
    );
    assert_eq!(tabs.matching_keys(TabSelection::RightOf(a), LTR), [c]);
    let members = [TabMemberInfo::new(a)];
    assert!(members[0].visible && !members[0].selected && members[0].layout_title.is_none());
    assert_eq!(members[0].item, Some(item(1)));
    assert_eq!(
        select_tab_keys(&members, TabSelection::Others(c), LTR),
        [] as [TabKey; 0]
    );
}

#[test]
fn partial_strip_gaps_use_full_member_ordinals() {
    let visible = [1, 3, 5];
    let measured = [(1, 10.0), (3, 30.0), (5, 50.0)];
    assert_eq!(resolve_tab_gap_index(7, &visible, &measured[..2], 35.0), 5);
    assert_eq!(resolve_tab_gap_index(7, &visible, &measured[1..], 20.0), 3);
    assert_eq!(resolve_tab_gap_index(7, &visible, &measured[1..], 50.0), 7);
    assert_eq!(resolve_tab_gap_index(7, &[], &[], 0.0), 7);
    assert_eq!(resolve_tab_gap_index(7, &visible, &[], -1.0), 7);
}

#[test]
fn drag_bounds_require_structural_membership_and_keep_unclipped_float_geometry() {
    let mut ds = workspace(surface().with_floating(floating(
        DockNode::tabs([item(50), item(51)]),
        rect(-80.0, 100.0, 400.0, 300.0),
    )));
    let layout = solve(&ds);
    let frame = &layout.contained[0];
    assert_ne!(frame.outer_bounds, frame.clip_bounds);
    for source in [DragSource::Root(frame.root), DragSource::Floating(FLOAT)] {
        assert_eq!(layout.drag_source_bounds(source), Some(frame.outer_bounds));
    }
    let tabs = frame.tree.tabs[0].node;
    assert_eq!(
        layout.drag_source_bounds(DragSource::Tab {
            tabs,
            key: item(2).into()
        }),
        None
    );
    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(50))).unwrap();
    let zoom = solve(&ds);
    assert_eq!(zoom.pane(item(50)).unwrap().node, tabs);
    assert_eq!(zoom.drag_source_bounds(DragSource::Pane(tabs)), None);
}

#[test]
fn excluded_float_cannot_expose_its_own_covered_header() {
    let cover = FloatingId::const_new::<52>();
    let ds = workspace(
        surface()
            .with_floating(floating(DockNode::tabs([item(50), item(51)]), work()))
            .with_floating(FloatingSpec::new(
                cover,
                DockRoot::new(root(52), pane(52)),
                work(),
            )),
    );
    let layout = solve(&ds);
    let tabs = ds.item_location(item(50)).unwrap().node;
    assert!(!layout.has_visible_tab_header(tabs));
    assert!(layout.has_visible_tab_header_excluding(tabs, DragSource::Floating(cover)));
    for excluded in [DragSource::Floating(FLOAT), DragSource::Root(root(50))] {
        assert!(!layout.has_visible_tab_header_excluding(tabs, excluded));
    }
}

#[test]
fn empty_named_layout_has_no_interactive_close_action() {
    let tabs = DockNode::composed_tabs([
        item(1).into(),
        DockNode::central_tabs([]).named_tab("Empty canvas"),
    ])
    .with_selected(1);
    let ds = Dockspace::from_layout(DockLayout::single(tabs), DockPolicy::default()).unwrap();
    let layout = solve(&ds);
    let outer = layout
        .tabs(ds.item_location(item(1)).unwrap().node)
        .unwrap();
    let Some(TabKey::Layout(empty)) = outer.selected else {
        panic!("expected the empty canvas")
    };
    assert!(!outer.can_close_active);
    let scope = CloseScope::Node(empty);
    assert_eq!(ds.close_scope_items(scope).unwrap(), [] as [ItemId; 0]);
    assert!(matches!(
        ds.can_close_scope(scope),
        Err(DockError::PolicyRejected(_))
    ));
}
