use super::*;
use SurfaceHitKind as Hit;
use a11y::{A11yActionOwner, A11yIdentity as Id, A11yTree, StripControlKind};
use dockspace::{
    Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
    EdgeDockSpec, EdgeInsets, FloatingId, FloatingSpec, LayoutDirection, MAIN_ROOT, MAIN_SURFACE,
    RootId, SurfaceHitOwner, SurfaceLayout, ZoomTarget,
};

fn item(id: u64) -> ItemId {
    ItemId::try_new(id).unwrap()
}
fn model() -> Dockspace {
    Dockspace::from_layout(
        DockLayout::single(DockNode::tabs((1..=8).map(item))),
        DockPolicy::default(),
    )
    .unwrap()
}
fn solve(core: &Dockspace, dir: LayoutDirection) -> SurfaceLayout {
    core.solve(MAIN_SURFACE, rect(0., 0., 600., 400.), dir, &DefaultMetrics)
        .unwrap()
}
fn project(core: &Dockspace, layout: &SurfaceLayout, state: &ChromeSurfaceState) -> A11yTree {
    let mut tree = A11yTree::new();
    tree.project_into(core, layout, Some(state));
    tree
}

#[test]
fn corner_budget_preserves_restore_and_separates_its_hit_box() {
    let mut core = model();
    core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    for dir in [Ltr, Rtl] {
        let mut layout = solve(&core, dir);
        for (width, slot, both) in [
            (1., 1., false),
            (21., 21., false),
            (22., 22., false),
            (43.5, 22., false),
            (44., 22., true),
            (48., 24., true),
            (90., 26., true),
        ] {
            layout.main_bounds = rect(10., 8., width, 18.);
            let f = SolvedSurfaceFallback::solve(&layout, 24., 26., 22., true, true).unwrap();
            let trailing = |w| rect(if dir == Ltr { 10. + width - w } else { 10. }, 8., w, 18.);
            let zoom = trailing(slot);
            assert_eq!(f.unzoom_bounds, Some(zoom));
            assert_eq!(f.pill_bounds, trailing(if both { 2. * slot } else { slot }));
            assert_eq!(f.header.hit_test(zoom.center()), Some(HeaderActionId::Zoom));
            assert_eq!(f.dock_back_bounds.is_some(), both);
            layout.set_surface_unzoom_fallback_bounds(f.unzoom_bounds);
            let state = ChromeSurfaceState::default();
            assert!(state.hit_surface_unzoom_fallback(
                &layout,
                zoom.center(),
                SurfaceHitOptions::default()
            ));
            assert_eq!(
                A11yTree::surface_unzoom_fallback(&layout).unwrap().bounds,
                zoom
            );
            if let Some(back) = f.dock_back_bounds {
                assert_eq!(back.width(), slot);
                assert!(zoom.intersect(back).is_none());
                assert_eq!(
                    f.header.hit_test(back.center()),
                    Some(HeaderActionId::DockBack)
                );
                assert!(!state.hit_surface_unzoom_fallback(
                    &layout,
                    back.center(),
                    SurfaceHitOptions::default()
                ));
            } else {
                assert_eq!(f.header.hidden_actions, [HeaderActionId::DockBack]);
            }
        }
        for (back, zoom) in [(true, false), (false, true)] {
            let f = SolvedSurfaceFallback::solve(&layout, 14., 26., f64::NAN, back, zoom).unwrap();
            assert_eq!(f.unzoom_bounds, zoom.then_some(f.pill_bounds));
            assert_eq!(f.dock_back_bounds, back.then_some(f.pill_bounds));
            assert_eq!(f.pill_bounds.height(), 14.);
        }
        assert!(SolvedSurfaceFallback::solve(&layout, 24., 26., 22., false, false).is_none());
        for invalid in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(SolvedSurfaceFallback::solve(&layout, invalid, 26., 22., true, true).is_none());
            assert!(SolvedSurfaceFallback::solve(&layout, 24., invalid, 22., true, true).is_none());
        }
        for empty in [rect(0., 0., 0., 12.), rect(0., 0., 12., 0.)] {
            layout.main_bounds = empty;
            assert!(SolvedSurfaceFallback::solve(&layout, 24., 26., 22., true, true).is_none());
        }
    }
}

#[test]
fn popup_sliver_is_row_body_and_invalid_replacements_clear_navigation() {
    let core = model();
    for dir in [Ltr, Rtl] {
        let layout = solve(&core, dir);
        let tabs = layout.all_tabs().next().unwrap();
        let menu = PopupMenuRequest::new(tabs.header_bounds.unwrap(), layout.bounds, &tabs.members)
            .direction(dir)
            .config(PopupMenuConfig {
                row_height: 24.,
                max_height: 72.,
                ..Default::default()
            })
            .scroll_offset(23.)
            .solve_with(|_| PopupRowMeasurement {
                closable: true,
                trailing_extent: 18.,
                ..Default::default()
            });
        let row = &menu.rows[0];
        let sliver = row.close_slot().unwrap().visible_bounds.unwrap();
        assert_eq!(sliver.height(), 1.);
        assert_eq!(row.close_bounds(), None);
        assert_eq!(
            menu.hit_test(sliver.center()),
            Some(PopupMenuHit::RowBody(row.key))
        );
        let next = &menu.rows[1];
        assert_eq!(
            menu.hit_test(next.close_bounds().unwrap().center()),
            Some(PopupMenuHit::RowClose(next.key))
        );
        let valid = OverflowPopup {
            node: tabs.node,
            frame: menu.bounds,
            menu: menu.clone(),
        };
        let mut state = ChromeSurfaceState::default();
        state.open_popup(valid.clone());
        let tree = project(&core, &layout, &state);
        assert!(tree.find(Id::PopupRowClose(tabs.node, row.key)).is_none());
        assert!(
            tree.nodes[tree.find(Id::PopupRowClose(tabs.node, next.key)).unwrap()]
                .state
                .focusable
        );
        let mut bad = valid.clone();
        bad.menu.rows.clear();
        let mut invalid = vec![bad];
        for empty in [rect(1., 1., 0., 5.), rect(1., 1., 5., 0.)] {
            invalid.push(OverflowPopup {
                frame: empty,
                ..valid.clone()
            });
            let mut bad = valid.clone();
            bad.menu.viewport = empty;
            invalid.push(bad);
        }
        for bad in invalid {
            for update in [true, false] {
                state.open_popup(valid.clone());
                if update {
                    state.update_popup(bad.frame, bad.menu.clone());
                } else {
                    state.open_popup(bad.clone());
                }
                assert!(state.popup().is_none() && !state.navigation().is_open());
                assert!(
                    project(&core, &layout, &state)
                        .find(Id::PopupMenu(tabs.node))
                        .is_none()
                );
            }
        }
    }
}

#[test]
fn unpresented_popup_releases_content_and_padded_restore() {
    for dir in [Ltr, Rtl] {
        let mut core = model();
        core.config_mut().surface_padding = EdgeInsets::uniform(20.);
        let before = solve(&core, dir);
        let tabs = before.all_tabs().next().unwrap();
        let menu = PopupMenuRequest::new(tabs.header_bounds.unwrap(), before.bounds, &tabs.members)
            .solve();
        let mut state = ChromeSurfaceState::default();
        state.open_popup(OverflowPopup {
            node: tabs.node,
            frame: menu.bounds,
            menu,
        });
        assert!(state.popup_for(&before).is_some());
        core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(2))).unwrap();
        let mut layout = solve(&core, dir);
        let r = rect(if dir == Ltr { 580. } else { 0. }, 0., 18., 18.);
        layout.set_surface_unzoom_fallback_bounds(Some(r));
        assert!(!layout.main_bounds.contains(r.center()));
        assert!(state.popup_for(&layout).is_none());
        assert!(
            project(&core, &layout, &state)
                .find(Id::PopupMenu(tabs.node))
                .is_none()
        );
        assert!(
            A11yTree::surface_unzoom_fallback(&layout)
                .unwrap()
                .focusable
        );
        assert_eq!(
            state
                .hit_test(
                    &layout,
                    layout.bounds.center(),
                    SurfaceHitOptions::default()
                )
                .kind,
            Hit::Pane(item(2))
        );
        assert_eq!(
            state
                .hit_test(&layout, r.center(), SurfaceHitOptions::default())
                .kind,
            Hit::Blocked
        );
        assert!(state.hit_surface_unzoom_fallback(
            &layout,
            r.center(),
            SurfaceHitOptions::default()
        ));
    }
}

#[test]
fn scrolled_selection_keeps_model_order_and_panel_links() {
    let mut core = model();
    core.set_item_visibility(item(2), false).unwrap();
    for dir in [Ltr, Rtl] {
        let layout = solve(&core, dir);
        let tabs = layout.all_tabs().next().unwrap();
        let n = tabs.node;
        let strip = SolvedTabStrip::solve(
            tabs.header_bounds.unwrap(),
            &tabs.members,
            5000.,
            dir,
            TabStripConfig::default(),
            |_| true,
            |_| 180.,
        );
        let selected = tabs.selected.unwrap();
        assert!(strip.hidden_tabs.contains(&selected));
        let mut state = ChromeSurfaceState::default();
        state.set_strip(MAIN_SURFACE, n, strip.clone());
        let tree = project(&core, &layout, &state);
        let mut previous = 0;
        for (i, m) in tabs.visible_members().enumerate() {
            let index = tree.find(Id::Tab(n, m.key)).unwrap();
            assert!(index > previous);
            previous = index;
            let tab = &tree.nodes[index];
            assert_eq!(tab.position, Some((i + 1, 7)));
            assert_eq!(tab.state.occluded, strip.hidden_tabs.contains(&m.key));
            assert_eq!(tab.state.focusable, !tab.state.occluded);
        }
        assert!(tree.find(Id::Tab(n, TabKey::Item(item(2)))).is_none());
        let tab = tree.find(Id::Tab(n, selected)).unwrap();
        let list = tree.find(Id::TabList(n)).unwrap();
        let panel = tree.find(Id::TabPanel(n)).unwrap();
        assert!(tree.nodes[tab].state.selected);
        assert_eq!(tree.nodes[list].active_descendant, Some(tab));
        assert_eq!(tree.nodes[panel].labelled_by, Some(tab));
        assert_eq!(tree.nodes[tab].controls, Some(panel));
    }
}

#[test]
fn strip_controls_and_close_centers_follow_the_host_clip() {
    let core = model();
    for dir in [Ltr, Rtl] {
        let layout = solve(&core, dir);
        let tabs = layout.all_tabs().next().unwrap();
        let n = tabs.node;
        let clip = layout.visible_header_bounds(n).unwrap();
        let mut state = ChromeSurfaceState::default();
        for offset in [4., 16.] {
            let header = rect(clip.x(), clip.y() - offset, clip.width(), 24.);
            let mut strip = TabStripRequest::new(header, &tabs.members)
                .direction(dir)
                .leading_actions(&[HeaderActionSlot::new(HeaderActionId::Pin, 20., 1)])
                .trailing_actions(&[HeaderActionSlot::new(HeaderActionId::Zoom, 20., 1)])
                .solve(|_| TabMeasurement::new(160.).with_closable(true));
            let tab = &mut strip.tabs[0];
            let key = tab.key;
            let slot = tab.slots.trailing.as_mut().unwrap();
            // Keep the original center in the first clip. The second clip can lose it
            // even when the midpoint of the first visible fragment is still inside.
            let r = slot.layout_bounds;
            slot.visible_bounds = Some(rect(r.x(), r.y() + 10., r.width(), 14.));
            let visible = slot.clipped_to(clip).unwrap();
            assert!(clip.contains(slot.hit_bounds().unwrap().center()));
            let focusable = offset < 12.;
            assert_eq!(
                strip.hit_test_clipped(visible.center(), clip),
                Some(if focusable {
                    TabStripHit::TabClose(key)
                } else {
                    TabStripHit::TabBody(key)
                })
            );
            state.set_strip(MAIN_SURFACE, n, strip.clone());
            let tree = project(&core, &layout, &state);
            let close = &tree.nodes[tree.find(Id::TabCloseButton(n, key)).unwrap()];
            assert_eq!(close.bounds, visible);
            assert_eq!(close.state.focusable, focusable);
            assert_eq!(close.state.occluded, !focusable);
            for (id, bounds) in [
                (Id::Tab(n, key), strip.tabs[0].visible_bounds),
                (
                    Id::HeaderAction(A11yActionOwner::TabStrip(n), HeaderActionId::Pin),
                    strip.leading_actions[0].bounds,
                ),
                (
                    Id::HeaderAction(A11yActionOwner::TabStrip(n), HeaderActionId::Zoom),
                    strip.trailing_actions[0].bounds,
                ),
                (
                    Id::StripControl(n, StripControlKind::OverflowMenu),
                    strip.overflow_menu.unwrap(),
                ),
            ] {
                assert_eq!(
                    tree.nodes[tree.find(id).unwrap()].bounds,
                    bounds.intersect(clip).unwrap()
                );
            }
        }
    }
}

fn drawers(collapsible: bool) -> Dockspace {
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(3)), DockNode::pane(item(4))],
    )
    .unwrap();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1)])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(2)])),
            120.,
        )
        .with_open(false)
        .with_collapsible(collapsible)
        .with_collapsed_strip(2.),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<7>(),
        DockRoot::new(RootId::const_new::<3>(), split),
        rect(120., 80., 300., 240.),
    ));
    Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap()
}

#[test]
fn thin_drawer_and_title_use_last_registered_action_per_owner() {
    for dir in [Ltr, Rtl] {
        for collapsible in [true, false] {
            let mut core = drawers(collapsible);
            core.policy_mut().allow_edge_dock_toggle = !collapsible;
            let layout = solve(&core, dir);
            let dock = &layout.edge_docks[0];
            let frame = &layout.contained[0];
            let strip = dock.collapsed_strip_bounds.unwrap();
            let title = frame.visible_title_bounds().unwrap();
            let mut state = ChromeSurfaceState::default();
            assert!(dock.resize_handle.unwrap().contains(strip.center()));
            let hit = |s: &ChromeSurfaceState, p| {
                s.hit_test(&layout, p, SurfaceHitOptions::default()).kind
            };
            assert_eq!(
                hit(&state, strip.center()),
                Hit::EdgeDockCollapsedStrip(dock.side)
            );
            for (id, old) in [
                (HeaderActionId::Pin, true),
                (HeaderActionId::Zoom, false),
                (HeaderActionId::Pin, false),
            ] {
                let action = |bounds| SolvedHeaderAction { id, bounds };
                state.register_floating_action(frame.id, action(if old { strip } else { title }));
                state.register_edge_dock_action(dock.root, action(if old { title } else { strip }));
            }
            for (bucket, r) in [
                (state.floating_actions(frame.id), title),
                (state.edge_dock_actions(dock.root), strip),
            ] {
                assert_eq!(
                    bucket,
                    [(HeaderActionId::Zoom, r), (HeaderActionId::Pin, r)]
                );
            }
            assert_eq!(
                hit(&state, strip.center()),
                Hit::EdgeDockAction(dock.side, HeaderActionId::Pin)
            );
            assert_eq!(
                hit(&state, title.center()),
                Hit::FloatingHeaderAction(frame.id, HeaderActionId::Pin)
            );
            let tree = project(&core, &layout, &state);
            for owner in [
                A11yActionOwner::Floating(frame.id),
                A11yActionOwner::EdgeDock(dock.side),
            ] {
                assert_eq!(
                    tree.nodes
                        .iter()
                        .filter(|n| n.id == Id::HeaderAction(owner, HeaderActionId::Pin))
                        .count(),
                    1
                );
            }
        }
    }
}

#[test]
fn floating_splitters_are_clipped_to_content_and_empty_landmarks_are_occluded() {
    let core = drawers(true);
    for dir in [Ltr, Rtl] {
        let mut layout = solve(&core, dir);
        let state = ChromeSurfaceState::default();
        let frame = &layout.contained[0];
        let title = frame.visible_title_bounds().unwrap();
        let content = frame.content_bounds.clamp_to(frame.clip_bounds);
        let splitter = Id::Splitter(frame.tree.splitters[0].id);
        for r in [title, frame.outer_bounds] {
            layout.contained[0].tree.splitters[0].hit_bounds = r;
            let tree = project(&core, &layout, &state);
            let node = &tree.nodes[tree.find(splitter).unwrap()];
            assert_eq!(node.state.occluded, r == title);
            assert_eq!(node.state.focusable, r != title);
            if r != title {
                assert_eq!(node.bounds, content);
            }
        }
        let empty = rect(1., 1., 0., 16.);
        layout.main_bounds = empty;
        layout.contained[0].clip_bounds = empty;
        let dock = &mut layout.edge_docks[0];
        dock.bounds = empty;
        dock.collapsed_strip_bounds = Some(empty);
        let owner = dock.owner();
        let tree = project(&core, &layout, &state);
        for id in [
            Id::EdgeDockCollapsedStrip(DockSide::Left),
            Id::Region(owner),
            Id::Region(SurfaceHitOwner::Main),
            Id::Region(SurfaceHitOwner::Floating(layout.contained[0].id)),
        ] {
            let node = &tree.nodes[tree.find(id).unwrap()];
            assert!(node.state.occluded && !node.state.focusable);
        }
    }
}

#[test]
fn surface_fallback_keeps_dock_back_in_ltr_at_1ulp_fractional_width() {
    let core = model();
    let bounds = rect(0., 0., 1280., 720.);
    for dir in [Ltr, Rtl] {
        let layout = core
            .solve(MAIN_SURFACE, bounds, dir, &DefaultMetrics)
            .unwrap();
        let solved = SolvedSurfaceFallback::solve(&layout, 24., 20.4, 22.0, true, true).unwrap();
        assert!(solved.unzoom_bounds.is_some(), "unzoom missing for {dir:?}");
        assert!(
            solved.dock_back_bounds.is_some(),
            "dock_back dropped by 1-ULP rounding for {dir:?}"
        );
    }
}

#[test]
fn a11y_tree_survives_stale_strip_order_and_clips_floating_and_edge_actions() {
    let core = drawers(true);
    let mut ds = model();
    let tabs = ds.item_location(item(1)).unwrap().node;
    let layout = solve(&ds, Ltr);
    let solved_tabs = layout.tabs(tabs).unwrap();
    let mut state = ChromeSurfaceState::default();
    let strip = SolvedTabStrip::solve(
        solved_tabs.header_bounds.unwrap(),
        &solved_tabs.members,
        0.,
        Ltr,
        TabStripConfig::default(),
        |_| true,
        |_| 60.,
    );
    state.set_strip(MAIN_SURFACE, tabs, strip);
    // Remove the leading tab in the model/layout while chrome still holds the stale strip.
    ds.set_item_visibility(item(1), false).unwrap();
    let next_layout = solve(&ds, Ltr);
    let tree = project(&ds, &next_layout, &state);
    for id in [item(2), item(3)] {
        let node = &tree.nodes[tree.find(Id::Tab(tabs, TabKey::Item(id))).unwrap()];
        assert!(!node.state.occluded && node.state.focusable);
        assert!(
            tree.find(Id::TabCloseButton(tabs, TabKey::Item(id)))
                .is_some()
        );
    }

    // Floating & EdgeDock HeaderAction bounds are clipped to title_bounds / layout.bounds.
    let dlayout = solve(&core, Ltr);
    let mut dstate = ChromeSurfaceState::default();
    let frame = &dlayout.contained[0];
    let title = frame.visible_title_bounds().unwrap();
    let straddle_float = rect(title.max().x() - 10., title.y(), 24., title.height());
    dstate.register_floating_action(
        frame.id,
        SolvedHeaderAction {
            id: HeaderActionId::Close,
            bounds: straddle_float,
        },
    );
    let dock = &dlayout.edge_docks[0];
    let straddle_edge = rect(dlayout.bounds.max().x() - 8., 0., 24., 24.);
    dstate.register_edge_dock_action(
        dock.root,
        SolvedHeaderAction {
            id: HeaderActionId::Pin,
            bounds: straddle_edge,
        },
    );
    let dtree = project(&core, &dlayout, &dstate);
    let float_action = &dtree.nodes[dtree
        .find(Id::HeaderAction(
            A11yActionOwner::Floating(frame.id),
            HeaderActionId::Close,
        ))
        .unwrap()];
    assert_eq!(
        float_action.bounds,
        straddle_float.intersect(title).unwrap()
    );
    let edge_action = &dtree.nodes[dtree
        .find(Id::HeaderAction(
            A11yActionOwner::EdgeDock(dock.side),
            HeaderActionId::Pin,
        ))
        .unwrap()];
    assert_eq!(
        edge_action.bounds,
        straddle_edge.intersect(dlayout.bounds).unwrap()
    );
}
