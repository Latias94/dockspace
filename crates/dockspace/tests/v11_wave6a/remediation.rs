use super::*;

fn workspace(node: DockNode) -> Dockspace {
    Dockspace::from_layout(DockLayout::single(node), DockPolicy::default()).unwrap()
}
fn solved(ds: &Dockspace) -> SurfaceLayout {
    ds.solve(S, work(), LTR, &DefaultMetrics).unwrap()
}
fn node(ds: &Dockspace, item: ItemId) -> NodeId {
    ds.item_location(item).unwrap().node
}
fn sample(pt: LogicalPoint) -> DragUpdate {
    DragUpdate::local(S, pt, work(), LTR, Duration::ZERO)
}
fn drawer(content: DockNode) -> EdgeDockSpec {
    EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<50>(), content),
        200.,
    )
}
fn grid() -> DockNode {
    DockNode::grid(
        GridShape::Fixed {
            rows: 2.try_into().unwrap(),
            columns: 2.try_into().unwrap(),
        },
        [A, B, C, D].map(DockNode::pane),
    )
    .unwrap()
}

#[test]
fn generations_cover_every_takeover_and_successful_reset() {
    let mut ds = workspace(grid());
    assert_eq!(ds.gesture_generation(), 0);
    let first = ds.item_generation(A).unwrap();
    assert!(ds.renew_item_instance(A));
    assert_ne!(ds.item_generation(A), Some(first));
    assert_eq!(ds.item_generation(E), None);
    ds.set_edge_dock(S, drawer(DockNode::tabs([E]))).unwrap();
    let id = ds
        .add_floating_item(F, S, rect(50., 50., 160., 170.), None)
        .unwrap();
    let layout = solved(&ds);
    let tree = layout.main.unwrap();
    let p = work().center();
    let mut g = ds.gesture_generation();
    assert!(g > 0);
    let mut expect_bump = |ds: &Dockspace| -> u64 {
        let next = ds.gesture_generation();
        assert!(next > g, "expected gesture_generation > {g}, got {next}");
        g = next;
        next
    };
    ds.begin_drag(DragSource::Pane(node(&ds, A)), p, None)
        .unwrap();
    ds.cancel_drag();
    expect_bump(&ds);
    ds.begin_splitter_resize(S, tree.splitters[0].id, p, work(), LTR, &DefaultMetrics)
        .unwrap();
    expect_bump(&ds);
    ds.begin_junction_resize(
        S,
        tree.junctions[0].id.clone(),
        p,
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    expect_bump(&ds);
    ds.begin_edge_dock_resize(S, DockSide::Left, p, work(), LTR, &DefaultMetrics)
        .unwrap();
    expect_bump(&ds);
    ds.begin_floating_move(S, id, p).unwrap();
    expect_bump(&ds);
    ds.begin_floating_resize(S, id, ResizeEdge::Right, p)
        .unwrap();
    ds.cancel_resize();
    let before_reset = expect_bump(&ds);
    assert!(
        ds.reset_layout(DockLayout::single(DockNode::tabs([A, A])))
            .is_err()
    );
    assert_eq!(ds.gesture_generation(), before_reset);
    ds.reset_layout(ds.to_layout()).unwrap();
    expect_bump(&ds);
    ds.try_transaction(|stage| {
        *stage = workspace(DockNode::pane(A));
        Ok(())
    })
    .unwrap();
    expect_bump(&ds);
}

#[test]
fn drawer_extents_are_clamped_on_install_reset_resize_and_policy() {
    let mut d = drawer(DockNode::pane(B));
    d.max_size = Some(170.);
    d.size = 999.;
    assert_eq!(d.clamped_size(), 170.);
    let mut ds = workspace(DockNode::pane(A));
    ds.set_edge_dock(S, d.clone()).unwrap();
    assert_eq!(ds.edge_dock_size(S, d.side), Some(170.));
    ds.set_edge_dock_size(S, d.side, 1.).unwrap();
    assert_eq!(ds.edge_dock_size(S, d.side), Some(140.));
    ds.set_edge_dock_size(S, d.side, 888.).unwrap();
    assert_eq!(ds.edge_dock_size(S, d.side), Some(170.));
    let mut layout = ds.to_layout();
    layout.surfaces[0].edge_docks[0] = d.clone();
    ds.reset_layout(layout.clone()).unwrap();
    assert_eq!(ds.edge_dock_size(S, d.side), Some(170.));
    let mut p = EdgeDockPolicy::default_for(d.side);
    p.max_size = Some(150.);
    layout.apply_edge_dock_policy(S, d.side, p).unwrap();
    assert_eq!(layout.surfaces[0].edge_docks[0].size, 150.);
}

#[test]
fn header_visibility_excludes_floats_and_grips_follow_draw_center() {
    let mut ds = workspace(grid());
    ds.add_floating_item(E, S, rect(0., 0., 250., 200.), None)
        .unwrap();
    ds.policy_mut().auto_hide_single_floating_tab_bar = false;
    let layout = solved(&ds);
    assert!(layout.has_visible_tab_header(node(&ds, E)));
    assert!(!layout.has_visible_non_floating_tab_header());
    ds.set_edge_dock(S, drawer(DockNode::tabs([F]))).unwrap();
    assert!(!solved(&ds).has_visible_non_floating_tab_header());
    ds.remove_item(E).unwrap();
    assert!(solved(&ds).has_visible_non_floating_tab_header());
    for mut bar in layout.main.unwrap().splitters {
        bar.draw_bounds = rect(15., 15., 2., 2.);
        bar.hit_bounds = rect(10., 10., 20., 20.);
        let pill = bar.pill_bounds(10., 3.).unwrap();
        assert_eq!(pill.center(), bar.draw_bounds.center());
        assert_eq!(pill.axis_extent(bar.axis), 3.);
        assert_eq!(bar.pill_bounds(500., 500.), Some(bar.hit_bounds));
        for v in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(bar.pill_bounds(v, 1.).is_none());
            assert!(bar.pill_bounds(1., v).is_none());
        }
        bar.hit_bounds = rect(0., 0., 0., 2.);
        assert!(bar.pill_bounds(3., 1.).is_none());
    }
}

#[test]
fn history_rolls_back_evictions_redo_branches_and_nested_cursors() {
    let mut ds = workspace(DockNode::tabs([A, B, C]));
    let mut h = LayoutHistory::with_initial(2, &ds);
    let initial = ds.to_layout();
    let fail = |stage: &mut Dockspace, h: &mut LayoutHistory, item| {
        stage.activate_item(item).unwrap();
        assert!(h.record(stage));
        Err::<(), _>(DockError::InvalidMove("abort"))
    };
    assert!(ds.try_transaction(|s| fail(s, &mut h, B)).is_err());
    assert_eq!(h.len(), 1);
    assert_eq!(h.current(), Some(&initial));
    ds.activate_item(C).unwrap();
    assert!(h.record(&ds));
    let c = ds.to_layout();
    assert!(ds.try_transaction(|s| fail(s, &mut h, B)).is_err());
    assert_eq!(h.current(), Some(&c));
    assert!(h.apply_undo(&mut ds).unwrap());
    assert_eq!(ds.to_layout(), initial);
    assert!(ds.try_transaction(|s| fail(s, &mut h, B)).is_err());
    assert_eq!(h.redo_len(), 1);
    assert!(
        ds.try_transaction(|s| {
            s.try_transaction(|i| h.apply_redo(i))?;
            assert_eq!(h.current(), Some(&c));
            Err::<(), _>(DockError::InvalidMove("outer"))
        })
        .is_err()
    );
    assert_eq!(h.current(), Some(&initial));
    assert_eq!(h.redo_len(), 1);
    ds.try_transaction(|outer| {
        assert!(h.apply_redo(outer)?);
        assert!(
            outer
                .try_transaction(|i| {
                    h.apply_undo(i)?;
                    Err::<(), _>(DockError::InvalidMove("inner"))
                })
                .is_err()
        );
        assert_eq!(h.current(), Some(&c));
        Ok(())
    })
    .unwrap();
    assert_eq!(h.current(), Some(&c));
    assert_eq!(h.undo_len(), 1);
    ds.try_transaction(|outer| {
        outer.try_transaction(|i| {
            i.activate_item(B)?;
            assert!(h.record(i));
            Ok(())
        })
    })
    .unwrap();
    assert_eq!(h.current(), Some(&ds.to_layout()));
    assert!(h.apply_undo(&mut ds).unwrap());
    assert_eq!(ds.to_layout(), c);
}

#[test]
fn only_interactive_approvals_are_revoked_by_lock() {
    for interactive in [false, true] {
        let mut ds = workspace(DockNode::tabs([A, B]));
        ds.policy_mut().close = ClosePolicy::Confirm;
        let scope = CloseScope::Item(A);
        let outcome = if interactive {
            ds.request_interactive_close(scope).unwrap().outcome
        } else {
            ds.request_close(scope).unwrap()
        };
        let CloseOutcome::Pending(plan) = outcome else {
            panic!()
        };
        let token = plan.pending_items[0].token;
        ds.policy_mut().locked = true;
        assert_eq!(ds.is_close_token_valid(token), !interactive);
        let result = ds.resolve_close(token, CloseDecision::Approve);
        assert_eq!(result == CloseResolution::Stale, interactive);
        assert_eq!(ds.is_item_open(A), interactive);
        assert!(!ds.has_pending_closes());
    }
}

#[test]
fn zoom_tab_persists_effective_placeholder_fallback() {
    let mut layout = DockLayout::single(DockNode::tabs([A, B, C]));
    layout.placeholder_hidden_items.insert(A);
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let tabs = node(&ds, B);
    assert_eq!(ds.selected_tab(tabs), Some(B.into()));
    ds.zoom_tab(S, tabs, B.into()).unwrap();
    let rev = ds.revision();
    ds.zoom_tab(S, tabs, B.into()).unwrap();
    assert_eq!(rev, ds.revision());
    ds.set_item_visibility(A, true).unwrap();
    assert_eq!(ds.selected_tab(tabs), Some(B.into()));
}

#[test]
fn active_zoom_policy_rechecked_for_every_content_transition() {
    for i in 0..4 {
        let mut ds = workspace(DockNode::tabs([A, B]));
        ds.policy_mut()
            .item_rules
            .insert(B, ItemPolicyRule::default().with_zoomable(false));
        let tabs = node(&ds, A);
        ds.zoom(
            S,
            if i % 2 == 0 {
                ZoomTarget::Root(MAIN_ROOT)
            } else {
                ZoomTarget::Node(tabs)
            },
        )
        .unwrap();
        ds.drain_events();
        match i {
            0 => ds.select_tab(tabs, B.into()),
            1 => ds.activate_item(B),
            2 => ds.set_item_visibility(A, false),
            _ => ds.remove_item(A),
        }
        .unwrap();
        assert_eq!(ds.zoomed(S), None);
        assert_eq!(
            ds.drain_events()
                .iter()
                .filter(|e| matches!(
                    e,
                    DockEvent::ZoomChanged {
                        surface: S,
                        target: None
                    }
                ))
                .count(),
            1
        );
        assert!(!solved(&ds).tabs(tabs).unwrap().can_zoom);
    }
}

#[test]
fn composite_capability_memo_observes_only_active_items_and_policy_precedence() {
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([A, B]), DockNode::pane(C)],
    )
    .unwrap();
    let mut ds = workspace(DockNode::composed_tabs([
        split.named_tab("layout"),
        D.into(),
    ]));
    let tabs = node(&ds, D);
    let key = ds.selected_tab(tabs).unwrap();
    ds.policy_mut()
        .item_rules
        .insert(B, ItemPolicyRule::default().with_zoomable(false));
    assert!(solved(&ds).tabs(tabs).unwrap().can_zoom);
    ds.policy_mut()
        .item_rules
        .insert(C, ItemPolicyRule::default().with_zoomable(false));
    assert!(!solved(&ds).tabs(tabs).unwrap().can_zoom);
    assert!(matches!(
        ds.can_zoom_tab_with(S, tabs, key, |_| false),
        Err(DockError::PolicyRejected("item policy forbids zoom"))
    ));
    ds.set_item_visibility(C, false).unwrap();
    assert!(solved(&ds).tabs(tabs).unwrap().can_zoom);
}

#[test]
fn center_drop_reveals_replaced_bare_drawer_but_preserves_surviving_tabs() {
    for bare in [true, false] {
        let mut ds = workspace(DockNode::tabs([A, C]));
        ds.set_edge_dock(
            S,
            drawer(if bare {
                DockNode::pane(B)
            } else {
                DockNode::tabs([B])
            })
            .with_open(false)
            .with_collapsed_strip(0.),
        )
        .unwrap();
        let target = ZoomTarget::Node(node(&ds, B));
        ds.zoom(S, target).unwrap();
        ds.begin_drag(
            DragSource::Tab {
                tabs: node(&ds, A),
                key: A.into(),
            },
            LogicalPoint::ZERO,
            None,
        )
        .unwrap();
        let status = ds
            .update_drag(&sample(work().center()), &DefaultMetrics)
            .unwrap();
        assert!(matches!(
            status.target,
            Some(DragTarget::Node {
                zone: DropZone::Center,
                ..
            })
        ));
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        assert_eq!(ds.zoomed(S), (!bare).then_some(target));
        assert_eq!(ds.is_edge_dock_open(S, DockSide::Left), bare);
        assert!(solved(&ds).pane(A).is_some());
    }
}

#[test]
fn stale_slot_never_turns_into_a_split_when_bar_disappears() {
    let mut ds = workspace(DockNode::tabs([A, B]));
    let tabs = node(&ds, A);
    let mut update = sample(LogicalPoint::new(5., 10.).unwrap());
    update.tab_slot = Some(TabDropSlot {
        surface: S,
        tabs_node: tabs,
        index: 1,
        hovered_tab: None,
    });
    ds.policy_mut().allow_tab_merge = false;
    assert!(
        ds.resolve_external_drop(&update, &DefaultMetrics)
            .unwrap()
            .target
            .is_some()
    );
    ds.policy_mut().tab_bar_visibility = TabBarVisibility::Hidden;
    assert!(
        ds.resolve_external_drop(&update, &DefaultMetrics)
            .unwrap()
            .target
            .is_none()
    );
}

#[test]
fn item_zoom_target_matches_commit_including_central_anchor() {
    for (central, allow_center, allow_split) in [
        (true, false, true),
        (false, false, false),
        (false, true, true),
    ] {
        let mut ds = workspace(DockNode::central_tabs([A, B]));
        let target = node(&ds, A);
        let id = ds
            .add_floating_item(C, S, rect(0., 0., 240., 300.), None)
            .unwrap();
        ds.policy_mut().allow_central_center_drop = !central;
        for (item, center, split) in [
            (A, !allow_center, !allow_split),
            (B, central || allow_center, allow_split),
        ] {
            ds.policy_mut().item_rules.insert(
                item,
                ItemPolicyRule::default()
                    .with_allow_center_drop(center)
                    .with_allow_split(split),
            );
        }
        ds.zoom(S, ZoomTarget::Item(B)).unwrap();
        assert_eq!(ds.selected_tab(target), Some(A.into()));
        let update = sample(work().center());
        let preview = ds
            .update_external_drag_sample(&update, &DefaultMetrics)
            .unwrap();
        assert_eq!(preview.target.is_some(), allow_center);
        assert_eq!(ds.clear_external_drag(), preview.target);
        let edge = ds
            .resolve_external_drop(
                &sample(LogicalPoint::new(10., 110.).unwrap()),
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(edge.target.is_some(), allow_split);
        if allow_center {
            ds.begin_drag(DragSource::Floating(id), LogicalPoint::ZERO, None)
                .unwrap();
            assert!(matches!(
                ds.update_drag(&update, &DefaultMetrics).unwrap().target,
                Some(DragTarget::Node {
                    zone: DropZone::Center,
                    ..
                })
            ));
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
            assert!(solved(&ds).pane(C).is_some());
        }
    }
}

#[test]
fn pin_hidden_tab_elsewhere_keeps_drag_target() {
    let second = SurfaceId::const_new::<2>();
    let mut layout = DockLayout::single(DockNode::tabs([A, B])).with_hidden_items([D]);
    layout.surfaces.push(DockSurface::new(
        second,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([C, D])),
    ));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    ds.begin_drag(
        DragSource::Tab {
            tabs: node(&ds, A),
            key: A.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let update = sample(work().center());
    assert!(
        ds.update_drag(&update, &DefaultMetrics)
            .unwrap()
            .target
            .is_some()
    );
    ds.pin_tab(node(&ds, D), D.into()).unwrap();
    assert_eq!(ds.active_drag_hover_state(), Some(DragHoverState::Target));
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
}

struct Fixed;
impl LayoutMetrics for Fixed {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        match item {
            A => PaneSizing::builder().fixed_height(80.).build().unwrap(),
            B => PaneSizing::builder().min_width(620.).build().unwrap(),
            _ => PaneSizing::default(),
        }
    }
}

#[test]
fn clipped_drawer_compass_uses_visible_area_but_preview_keeps_full_extent() {
    let mut ds = workspace(DockNode::pane(A));
    ds.set_edge_dock(S, drawer(DockNode::pane(B)).with_limits(140., Some(200.)))
        .unwrap();
    let layout = ds.solve(S, work(), LTR, &Fixed).unwrap();
    let pane = layout.pane(B).unwrap();
    let owner = layout.edge_docks[0].owner();
    assert!(pane.layout_bounds.width() > pane.clip_bounds.width());
    let preview = ds
        .resolve_external_drop(&sample(pane.clip_bounds.center()), &Fixed)
        .unwrap();
    let cluster = preview
        .overlay
        .guide_clusters
        .iter()
        .find(|c| c.scope == GuideClusterScope::LocalNode(pane.node))
        .unwrap();
    assert!(cluster.buttons.iter().any(|b| b.zone == DropZone::Center));
    for button in &cluster.buttons {
        assert_eq!(
            layout.topmost_hit_owner(button.bounds.center()),
            Some(owner)
        );
        assert_eq!(
            button.bounds.intersect(pane.clip_bounds),
            Some(button.bounds)
        );
        if button.zone == DropZone::Center {
            assert_eq!(button.preview_bounds, pane.layout_bounds);
        }
    }
}

#[test]
fn zoom_item_uses_same_minimum_floor_and_explicit_maximum_as_bare_node() {
    let mut ds = workspace(DockNode::pane(A));
    ds.config_mut().minimum_pane_size = LogicalSize::new(1500., 500.).unwrap();
    for target in [ZoomTarget::Node(node(&ds, A)), ZoomTarget::Item(A)] {
        ds.zoom(S, target).unwrap();
        let l = ds.solve(S, work(), LTR, &Fixed).unwrap();
        assert_eq!(l.min_required_size, LogicalSize::new(1500., 80.).unwrap());
        assert!(l.overflowed);
    }
}

#[test]
fn inoperable_junction_cancels_and_rewinds_preview() {
    let mut ds = workspace(grid());
    let before = ds.to_layout();
    let j = solved(&ds).main.unwrap().junctions.remove(0);
    let origin = j.hit_bounds.center();
    ds.begin_junction_resize(S, j.id, origin, work(), LTR, &DefaultMetrics)
        .unwrap();
    assert!(
        ds.update_resize(LogicalPoint::new(550., 350.).unwrap(), &DefaultMetrics)
            .unwrap()
    );
    ds.config_mut().minimum_pane_size = LogicalSize::new(1200., 900.).unwrap();
    assert!(!ds.update_resize(origin, &DefaultMetrics).unwrap());
    assert!(!ds.is_resizing());
    assert_eq!(ds.to_layout(), before);
}

#[test]
fn stale_swapped_nodes_are_not_focus_regions_in_either_stack_order() {
    let mut ds = workspace(DockNode::tabs([A]));
    let first = ds
        .add_floating_item(B, S, rect(50., 40., 200., 200.), None)
        .unwrap();
    ds.add_floating_item(C, S, rect(400., 40., 200., 200.), None)
        .unwrap();
    let old = solved(&ds);
    assert_eq!(ds.focusable_regions(&old).len(), 3);
    ds.swap_nodes(node(&ds, B), node(&ds, C)).unwrap();
    assert_eq!(ds.focusable_regions(&old).len(), 1);
    ds.bring_floating_to_front(S, first).unwrap();
    assert_eq!(ds.focusable_regions(&old).len(), 1);
    assert_eq!(ds.focusable_regions(&solved(&ds)).len(), 3);
}

#[test]
fn occluded_fixed_pane_does_not_focus_through_unused_tail() {
    let mut ds = workspace(DockNode::tabs([A]));
    let tabs = node(&ds, A);
    ds.policy_mut().tab_bar_visibility = TabBarVisibility::Hidden;
    let id = ds
        .add_floating_item(C, S, rect(0., 0., 1000., 100.), None)
        .unwrap();
    ds.add_floating_item(D, S, rect(400., 300., 220., 120.), None)
        .unwrap();
    let l = ds.solve(S, work(), LTR, &Fixed).unwrap();
    assert!(!l.is_pane_content_visible(A));
    assert!(!l.is_tabs_focusable(tabs));
    for _ in 0..2 {
        assert!(
            ds.focusable_regions(&l)
                .iter()
                .all(|r| r.focus_node != tabs)
        );
        ds.bring_floating_to_front(S, id).unwrap();
    }
}

#[cfg(feature = "serde")]
mod persistence_cases {
    use super::*;
    use dockspace::persistence::SavedNode;
    fn keys() -> ItemKeyMap {
        let mut map = ItemKeyMap::new();
        for item in [A, B, C, D, E, F] {
            map.bind(item, ExternalKey::new(item.get().to_string()))
                .unwrap();
        }
        map
    }
    #[test]
    fn point_decoders_reject_non_finite_coordinates() {
        use serde::Deserialize;
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for pair in [[value, 0.], [0., value]] {
                let raw = || {
                    serde::de::value::SeqDeserializer::<_, serde::de::value::Error>::new(
                        pair.into_iter(),
                    )
                };
                assert!(LogicalPoint::deserialize(raw()).is_err());
                assert!(PhysicalPoint::deserialize(raw()).is_err());
            }
        }
    }
    #[test]
    fn stale_hidden_keys_and_oversize_drawers_restore_in_every_mode() {
        let mut layout = DockLayout::single(DockNode::tabs([A, B, C]));
        layout.surfaces[0]
            .edge_docks
            .push(drawer(DockNode::pane(D)));
        let mut doc = DockDocument::from_layout(&layout, &keys(), None).unwrap();
        doc.hidden_keys.insert(ExternalKey::new("6"));
        doc.surfaces[0].edge_docks[0].max_size = Some(160.);
        for policy in [
            UnknownKeyPolicy::KeepVisible,
            UnknownKeyPolicy::HidePlaceholder,
            UnknownKeyPolicy::Prune,
        ] {
            let (restored, _) = doc
                .clone()
                .into_layout_with_policy(&mut keys(), policy, |_| true)
                .unwrap();
            assert!(restored.hidden_items.is_empty());
            assert_eq!(restored.surfaces[0].edge_docks[0].size, 160.);
        }
    }
    #[test]
    fn selected_index_is_clamped_before_pruning() {
        let mut layout = DockLayout::single(DockNode::tabs([A, B, C]));
        if let DockNode::Tabs { selected, .. } = &mut layout.surfaces[0].main.as_mut().unwrap().node
        {
            *selected = usize::MAX;
        }
        let mut doc = DockDocument::from_layout(&layout, &keys(), None).unwrap();
        let SavedNode::Tabs { selected, .. } = &mut doc.nodes[0] else {
            panic!()
        };
        assert_eq!(*selected, 2);
        *selected = usize::MAX;
        for (skip, expected) in [("", C), ("2", C), ("3", A)] {
            let (restored, _) = doc
                .clone()
                .into_layout_with_policy(&mut keys(), UnknownKeyPolicy::Prune, |key| {
                    key.as_str() != skip
                })
                .unwrap();
            let ds = Dockspace::from_layout(restored, DockPolicy::default()).unwrap();
            assert_eq!(ds.selected_tab(node(&ds, A)), Some(expected.into()));
        }
    }
    #[test]
    fn reject_originally_empty_containers_but_allow_pruned_and_central() {
        for content in [
            DockNode::tabs([A]),
            grid(),
            DockNode::equal_split(Axis::Horizontal, [A, B].map(DockNode::pane)).unwrap(),
        ] {
            let mut doc =
                DockDocument::from_layout(&DockLayout::single(content), &keys(), None).unwrap();
            assert!(
                doc.clone()
                    .into_layout_with_policy(&mut keys(), UnknownKeyPolicy::Prune, |_| false)
                    .is_ok()
            );
            match &mut doc.nodes[0] {
                SavedNode::Tabs { tabs, .. } => tabs.clear(),
                SavedNode::Grid { children, .. } | SavedNode::Split { children, .. } => {
                    children.clear();
                }
                SavedNode::Pane { .. } => panic!(),
            }
            assert!(
                doc.into_layout_with_policy(&mut keys(), UnknownKeyPolicy::Prune, |_| false)
                    .is_err()
            );
        }
        assert!(
            DockDocument::from_layout(
                &DockLayout::single(DockNode::central_tabs([])),
                &keys(),
                None
            )
            .unwrap()
            .into_layout(&mut keys(), |_| false)
            .is_ok()
        );
    }
    #[test]
    fn mismatched_grid_axes_fall_back_before_compaction() {
        let shape = GridShape::Fixed {
            rows: 2.try_into().unwrap(),
            columns: 3.try_into().unwrap(),
        };
        let mut live = workspace(
            DockNode::grid_with_weights(
                shape,
                [3., 1., 2.],
                [4., 1.],
                [A, B, C, D, E, F].map(DockNode::pane),
            )
            .unwrap(),
        );
        let mut doc = live.save_document(&keys(), None).unwrap();
        let SavedNode::Grid {
            row_weights,
            col_weights,
            ..
        } = &mut doc.nodes[0]
        else {
            panic!()
        };
        assert!(row_weights.is_empty() && col_weights.is_empty());
        *row_weights = vec![3., 1., 2.];
        *col_weights = vec![4., 1.];
        live.remove_items([C, F]).unwrap();
        let (layout, _) = doc
            .into_layout_with_policy(&mut keys(), UnknownKeyPolicy::Prune, |k| {
                !matches!(k.as_str(), "3" | "6")
            })
            .unwrap();
        assert_eq!(layout, live.to_layout());
        let DockNode::Grid {
            row_weights,
            col_weights,
            ..
        } = &layout.surfaces[0].main.as_ref().unwrap().node
        else {
            panic!()
        };
        assert_eq!(row_weights, &[0.5, 0.5]);
        assert_eq!(col_weights, &[0.5, 0.5]);
    }
}

#[test]
fn item_policy_revocation_clears_item_zoom_and_closed_drawer_root_can_focus() {
    let mut ds = workspace(DockNode::tabs([A, B]));
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    ds.policy_mut()
        .item_rules
        .insert(A, ItemPolicyRule::default().with_zoomable(false));
    ds.select_tab(node(&ds, A), B.into()).unwrap();
    assert_eq!(ds.zoomed(S), None);
    let dock = drawer(DockNode::tabs([C]))
        .with_open(false)
        .with_collapsed_strip(0.);
    let root = dock.root.id;
    ds.set_edge_dock(S, dock).unwrap();
    ds.zoom(S, ZoomTarget::Root(root)).unwrap();
    let regions = ds.focusable_regions(&solved(&ds));
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].focus_node, node(&ds, C));
}

#[test]
fn bulk_prepend_keeps_floating_titles_and_geometry_with_their_ids() {
    let mut layout = DockLayout::single(DockNode::pane(A));
    let floating = |i| {
        FloatingSpec::new(
            FloatingId::try_new(i).unwrap(),
            DockRoot::new(
                RootId::try_new(i).unwrap(),
                DockNode::tabs([ItemId::try_new(i).unwrap()]),
            )
            .with_title(format!("window {i}")),
            rect((i % 700) as f64, 80., 220., 140.),
        )
    };
    layout.surfaces[0].floating.extend((100..140).map(floating));
    let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
    let mut buffers = SolveBuffers::default();
    ds.solve_into(S, work(), LTR, &DefaultMetrics, &mut buffers)
        .unwrap();
    layout.surfaces[0]
        .floating
        .splice(..0, (200..270).map(floating));
    ds.reset_layout(layout).unwrap();
    assert_eq!(
        ds.solve_into(S, work(), LTR, &DefaultMetrics, &mut buffers)
            .unwrap(),
        &solved(&ds)
    );
}

#[test]
fn edge_dock_clamped_size_does_not_panic_on_invalid_bounds() {
    let inverted = drawer(DockNode::pane(A)).with_limits(300.0, Some(100.0));
    assert_eq!(inverted.clamped_size(), 100.0);

    let mut nan_min = drawer(DockNode::pane(A));
    nan_min.min_size = f64::NAN;
    assert_eq!(nan_min.clamped_size(), nan_min.size);

    let mut nan_max = drawer(DockNode::pane(A));
    nan_max.max_size = Some(f64::NAN);
    assert_eq!(nan_max.clamped_size(), nan_max.size);

    let mut nan_size = drawer(DockNode::pane(A));
    nan_size.size = f64::NAN;
    assert!(nan_size.clamped_size().is_nan());
}

#[test]
fn layout_history_retains_committed_replacement_workspace_transaction() {
    let mut ds = workspace(DockNode::tabs([A, B]));
    let replacement = DockLayout::single(DockNode::tabs([C, D]));
    let mut history = LayoutHistory::with_initial(8, &ds);

    ds.try_transaction(|stage| {
        let _ = history.record(stage);
        *stage = Dockspace::from_layout(replacement.clone(), DockPolicy::default())?;
        assert!(history.record(stage));
        Ok(())
    })
    .unwrap();

    assert_eq!(ds.to_layout(), replacement);
    assert_eq!(history.current(), Some(&replacement));
    assert!(history.can_undo());
    assert!(history.apply_undo(&mut ds).unwrap());
    assert_eq!(ds.to_layout(), DockLayout::single(DockNode::tabs([A, B])));
}

#[test]
fn set_tab_pinned_revalidates_zoom_and_cancels_inactive_resize_on_placeholder_fallback() {
    let mut layout = DockLayout::single(DockNode::tabs([A, B, C]).with_selected(0));
    layout.placeholder_hidden_items.insert(A);
    let mut policy = DockPolicy::default();
    policy
        .item_rules
        .insert(C, ItemPolicyRule::default().with_zoomable(false));
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let tabs = node(&ds, B);
    assert_eq!(ds.selected_tab(tabs), Some(B.into()));
    ds.zoom(S, ZoomTarget::Node(tabs)).unwrap();

    ds.pin_tab(tabs, C.into()).unwrap();
    assert_eq!(ds.selected_tab(tabs), Some(C.into()));
    assert_eq!(ds.zoomed(S), None);

    // Also verify pinning over an active nested layout tab cancels its splitter resize.
    let split =
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(B), DockNode::pane(D)]).unwrap();
    let mut layout = DockLayout::single(
        DockNode::composed_tabs([A.into(), split.named_tab("nested"), C.into()]).with_selected(0),
    );
    layout.placeholder_hidden_items.insert(A);
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let tabs = node(&ds, C);
    let layout_solved = solved(&ds);
    let splitter = layout_solved.all_splitters().next().unwrap();
    ds.begin_splitter_resize(
        S,
        splitter.id,
        splitter.hit_bounds.center(),
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(ds.is_resizing());
    ds.pin_tab(tabs, C.into()).unwrap();
    assert!(!ds.is_resizing());
}

#[test]
fn dropping_non_zoomable_item_into_zoomed_closed_zero_strip_drawer_opens_drawer() {
    let mut policy = DockPolicy::default();
    policy
        .item_rules
        .insert(A, ItemPolicyRule::default().with_zoomable(false));
    let dock = drawer(DockNode::tabs([B]))
        .with_open(false)
        .with_collapsed_strip(0.0);
    let dock_root = dock.root.id;
    let layout =
        DockLayout::new([
            DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::tabs([A, C])))
                .with_edge_dock(dock),
        ])
        .unwrap();
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let main_tabs = node(&ds, A);
    let dock_tabs = node(&ds, B);
    ds.zoom(S, ZoomTarget::Node(dock_tabs)).unwrap();

    ds.begin_drag(
        DragSource::Tab {
            tabs: main_tabs,
            key: A.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let status = ds
        .update_drag(&sample(work().center()), &DefaultMetrics)
        .unwrap();
    assert!(matches!(
        status.target,
        Some(DragTarget::Node {
            zone: DropZone::Center,
            ..
        })
    ));
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(ds.zoomed(S), None);
    assert!(ds.is_edge_dock_open(S, DockSide::Left));
    assert!(solved(&ds).pane(A).is_some());

    // Symmetric check for dock_source_at_root_edge under ZoomTarget::Root(dock_root).
    let mut policy = DockPolicy::default();
    policy
        .item_rules
        .insert(A, ItemPolicyRule::default().with_zoomable(false));
    let dock = drawer(DockNode::tabs([B]))
        .with_open(false)
        .with_collapsed_strip(0.0);
    let layout =
        DockLayout::new([
            DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::tabs([A, C])))
                .with_edge_dock(dock),
        ])
        .unwrap();
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let main_tabs = node(&ds, A);
    ds.zoom(S, ZoomTarget::Root(dock_root)).unwrap();
    ds.dock_source_at_root_edge(
        DragSource::Tab {
            tabs: main_tabs,
            key: A.into(),
        },
        dock_root,
        DockSide::Right,
    )
    .unwrap();
    assert_eq!(ds.zoomed(S), None);
    assert!(ds.is_edge_dock_open(S, DockSide::Left));
    assert!(solved(&ds).pane(A).is_some());
}

#[test]
fn cancel_all_gestures_advances_gesture_generation() {
    let mut ds = workspace(DockNode::tabs([A, B]));
    let before = ds.gesture_generation();
    ds.cancel_all_gestures();
    assert!(ds.gesture_generation() > before);
}
